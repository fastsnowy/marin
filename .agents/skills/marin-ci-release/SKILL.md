---
name: marin-ci-release
description: >-
  Modifies and verifies marin GitHub Actions workflows (.github/workflows/*.yml, actions.lock),
  prebuilt LGPL FFmpeg scripts, third-party license notices (about.toml, generate-notices.sh),
  and app or marin-plugin-sdk release pipelines. Use when editing CI/CD, packaging, or licensing.
metadata:
  internal: true
---

# Marin CI/CD and Release Workflow

## Workflow Map

- `.github/workflows/ci.yml`: Path-gated CI (`changes` job classifies diffs, verifies `actions.lock`, checks prebuilt Windows FFmpeg, and gates `rust-linux`, `sdk`, `rust-macos`, `ffmpeg-windows`, and `rust-windows`).
- `.github/workflows/release-please.yml`: On push to `main`, opens or updates the release PR (`chore(release): release x.y.z`) that bumps `[workspace.package] version` in `Cargo.toml`, the workspace crates in `Cargo.lock`, `CHANGELOG.md` and `.release-please-manifest.json` (config: `release-please-config.json`). Only `feat`/`fix`/`perf`/`revert` and breaking changes open it; on 0.x, `feat` and breaking changes bump the minor version, `fix` the patch (`bump-minor-pre-major`). Merging the release PR creates the `v*` tag and a draft Release, then calls `release.yml` via `workflow_call`, which uploads the assets and publishes the draft. GITHUB_TOKEN-created tags do not start `push: tags` workflows, so this call is the only run. For a pre-release, merge a commit with a `Release-As: 0.2.0-beta.1` footer.
- `.github/workflows/release.yml`: Tag (`v*`) / manual / `workflow_call` release build for macOS arm64 (`.dmg`) and Windows x86_64 (`.zip`) with LGPL FFmpeg, `THIRD-PARTY-NOTICES.txt`, SHA-256 checksums, and provenance attestation.
- `.github/workflows/publish-sdk.yml`: Tag (`sdk-v*`) / manual `--dry-run` build of `marin-plugin` CLI (`darwin-arm64`, `linux-x64` musl, `win32-x64`) and npm publish of `marin-plugin-sdk`.
- `.github/workflows/ffmpeg.yml` & `ffmpeg-windows.yml`: Builds minimal LGPL-2.1-or-later FFmpeg 9.1 tarballs (`scripts/build-ffmpeg.sh`) keyed by the first 12 hex chars of `scripts/build-ffmpeg.sh`'s SHA-256 (`scripts/fetch-ffmpeg.sh`).

## Invariants to Preserve

1. **Lockfile verification**: Every workflow action is pinned in `.github/workflows/actions.lock`. After changing any `uses:` entry or adding/removing a workflow:
   ```bash
   gh actions-lock
   gh actions-lock --verify
   actionlint   # if installed locally
   ```
2. **Avoid Cargo feature-unification cache invalidation**:
   - On macOS and Windows CI, keep `clippy` scoped to `-p marin-shell -p marin-buffer -p marin-capture` so `marin-plugins/tooling` (`nsh-core/declarations`, `rolldown`, `oxc`) is not activated ahead of `cargo test -p marin-shell`.
   - Build `marin-plugin` CLI in `publish-sdk.yml` with `--no-default-features --features tooling`.
   - Keep `save-if: ${{ !startsWith(github.ref, 'refs/tags/') }}` on `Swatinem/rust-cache` in tag-triggered workflows so builds do not spend time uploading unreadable tag-scoped caches.
3. **Third-party notices & LGPL compliance**:
   - Generate notices with `scripts/generate-notices.sh <output>` (uses SHA-256-verified prebuilt `cargo-about` `0.9.3` against `about.toml` and `scripts/third-party-notices.hbs`). If a new dependency introduces an unaccepted license, inspect and update `about.toml`.
   - Stage archive licenses with `scripts/stage-licenses.sh` and verify packaged `.app` / `.dmg` / `.zip` bundles with:
     ```bash
     scripts/check-release-licenses.sh app <path-to-dmg-or-zip-or-app>
     ```
   - Keep `scripts/build-ffmpeg-linux.sh` separate from `scripts/build-ffmpeg.sh` so Linux CI changes do not invalidate prebuilt macOS/Windows FFmpeg release keys.
