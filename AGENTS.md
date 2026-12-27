# AGENTS.md

## Project Overview

marin is a desktop DTV player for [Mirakurun](https://github.com/Chinachu/Mirakurun) (ISDB-T / BS / CS, EPGStation, KonomiTV) targeting **macOS (arm64)** and **Windows (x86_64)**.

- **Toolchain**: Rust `1.100.1` (`rust-toolchain.toml`, edition 2024), FFmpeg `9.1` (LGPL shared libraries in releases), Node.js 22 + `pnpm` 10 (`sdk/`).
- **UI & Plugin Runtime**: Native Shell (`nsh =0.9.0`, AppKit + Metal on macOS, Win32 + Direct2D on Windows) and QuickJS (`quickjs-jit`) for TSX plugins.

## Workspace Layout

- `crates/marin-shell` (`[[bin]] marin`): Native desktop app (macOS and Windows only; excluded on Linux).
- `crates/marin-player-core`: UI-independent player controller, keymap, settings, timeshift, recording, and library grouping.
- `crates/marin-media`: MPEG-TS demuxing, FFmpeg decoding, `bwdif` field deinterlacing (59.94p), and cpal audio master clock.
- `crates/marin-ts` / `crates/marin-buffer`: MPEG-TS packet/PSI/TOT parser, stream index, and positional-I/O disk ring buffer.
- `crates/marin-capture` / `crates/marin-caption` / `crates/marin-image`: Frame-exact capture, ARIB STD-B24 captions, and BT.709 YUV-to-RGB/PNG/JPEG encoding.
- `crates/marin-guide` / `crates/marin-source` / `crates/marin-core`: In-memory EPG, Mirakurun/EPGStation/KonomiTV HTTP clients, and shared types (`Pts90k`, `VideoFrame`).
- `crates/marin-plugins`: TSX plugin host (`runtime` feature) and `marin-plugin` CLI bundler/type generator (`tooling` feature).
- `crates/fake-mirakurun`: Local fake Mirakurun HTTP server for tests and check scripts.
- `plugins/`: Sample TSX plugin (`hello`), the bundled `capture-tone` plugin (built output committed in `crates/marin-shell/bundled/`), and `@ts-expect-error` contract tests (`type-checks.ts`).
- `sdk/`: `marin-plugin-sdk` npm package and platform CLI packages (`sdk/npm/{darwin-arm64,linux-x64,win32-x64}`).
- `scripts/`: FFmpeg builders, license staging/verification, fixture generators, macOS UI check scripts, and the README's feature video (`scripts/promo/make.sh`).

## Essential Commands

### Test Fixtures (Required Before Workspace Tests)

Integration tests in `marin-ts`, `marin-media`, and `marin-capture` read gitignored MPEG-TS fixtures:

```bash
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
[ -f fixtures/sample_tot.ts ] || scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
[ -f fixtures/tracks.ts ] || scripts/make-tracks-fixture.sh fixtures/tracks.ts
```

### Build, Lint, and Test

- **macOS / Windows app-scoped check** (keeps Cargo features consistent and skips `rolldown`/`oxc` in `marin-plugins/tooling`):
  ```bash
  cargo clippy -p marin-shell -p marin-buffer -p marin-capture --all-targets -- -D warnings
  cargo test -p marin-shell --bins --tests
  ```
- **Workspace check (excluding `marin-shell` on Linux)**:
  ```bash
  cargo clippy --workspace --exclude marin-shell --all-targets -- -D warnings
  cargo test --workspace --exclude marin-shell --lib --bins --tests -- --test-threads=2
  ```
- **Full workspace check on macOS / Windows**:
  ```bash
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace -- --test-threads=2
  ```
- **Plugin declarations & TypeScript check** (use `tooling`-only features to skip `nsh-engine` when building the CLI alone):
  ```bash
  cargo run -q -p marin-plugins --no-default-features --features tooling --bin marin-plugin -- types sdk/generated
  npx -y -p typescript@5.9.3 tsc -p plugins
  ```
- **Plugin SDK (`sdk/`)**:
  ```bash
  pnpm --dir sdk run lint
  pnpm --dir sdk run test
  node sdk/scripts/stage-cli.mjs --check
  ```

## Critical Guardrails

1. **Preserve `marin-plugins` feature split**:
   - `marin-shell` must depend on `marin-plugins` with `default-features = false, features = ["runtime"]`.
   - `marin-plugin` CLI release/tooling builds use `--no-default-features --features tooling`.
   - Avoid mixing `--workspace` (which enables `nsh-core/declarations` via `tooling`) and `-p marin-shell` in the same CI job; changing `nsh-core` features invalidates Cargo fingerprints across the entire `nsh` dependency tree.
2. **Comments & documentation style**:
   - Write practical, concise, factual text. Do not use poetic/promotional phrasing or trivial comments that merely restate an identifier or type signature.
   - Keep comments that record non-obvious *why* (concurrency ordering, AppKit/Win32 quirks, ISDB/ARIB/FFmpeg behavior, frame budgets).
   - **Never strip `///` doc comments in `crates/marin-plugins/src/{api,host_module}.rs`** on `#[module] Marin` or `#[derive(JsObject, PropEnum)]` types — `marin-plugin types` emits them directly into `@marin/host.d.ts`.
   - Keep `docs/` limited to `docs/assets/` and concise current-state reference docs (`docs/plugins.md`). Never commit check-script screenshots, logs, or milestone journals to `docs/`; write verification outputs under `target/`.
3. **Workflows & licensing**:
   - Whenever editing `.github/workflows/*.yml`, run `gh actions-lock` and verify with `gh actions-lock --verify` (and `actionlint` if installed).
   - Release builds must link only LGPL-2.1-or-later FFmpeg libraries (`scripts/check-release-licenses.sh`) and accepted crate licenses in `about.toml` (`scripts/generate-notices.sh`).
4. **Plugin parity (whatever the UI can do, a plugin can do)**:
   - Every user operation and every value a window shows must be reachable through `@marin/host`: `state`, `Marin.run` actions, events, data queries, or UI contribution points. Extend these generic surfaces instead of adding a per-feature hook, and update `docs/plugins.md`.
   - A new `player::Command`, `core::Msg` or `present::Pick` variant does not compile until the `reach_*` functions in `crates/marin-shell/src/plugins/control.rs` tests map it to the `Action` that does it or give the reason no plugin needs one. Keymap commands must match `api::BUILTIN_COMMANDS`, and settings pages must match `api::SETTINGS_PAGES`. The Windows CI job enforces both through `cargo test -p marin-shell`.
   - Window-local operations that skip the core (recorder calls in `guide/`, scans in `library/`, signals in `capture/view.rs`) escape that check: add their action or query by hand. **Do not modify locked `.ael/ael.pins` verifiers (`crates/marin-plugins/tests/fixtures/control/main.ts`, `plugins/type-checks.ts`)** — add new runtime checks as independent tests in `crates/marin-plugins/tests/headless.rs` and new TypeScript contract checks in a separate `plugins/<feature>-checks.ts` file.
5. **Behavior-first verification across real user paths**:
   - **Lifecycle parity**: Keep startup/shutdown behavior consistent across normal launch (`main.rs`), first-run setup (`setup.rs`), and secondary player processes (`start.rs`). On exit, unwind cleanly to `main()` on both macOS and Windows so `core::shutdown()` (finalizing active recordings and closing streams) runs before `state::flush()`.
   - **Failure & transition resilience**: Verify behavior under real-world faults—mid-playback stream drops or disk-full errors (surface retryable UI state instead of freezing), missing or unplugged audio devices (fallback/reconnect), mid-broadcast resolution/SAR/audio-channel changes, corrupt `settings.json` (atomic write + backup + lenient decode), and unresponsive servers (finite request timeouts).
   - **Non-blocking hot paths**: Never perform disk or network I/O while holding shared host/filter locks (`Host::inner`, `Filters::playing`) or inside UI, video-render, or real-time audio callbacks.
   - **macOS / Windows parity**: When changing window management, file pickers, captions, video rendering, or external process/URL launch (`windows/{mac,win}.rs`, `video.rs` / `win/video.rs`), keep behavior symmetric on both platforms.
   - **Security & release boundaries**: Keep plugin permission prompts consistent with enforced capabilities (diff structured `Capabilities`, avoid TOCTOU, gate local resources like `delogo` paths and `capabilities.ipc`). When changing `@marin/host` APIs or manifest fields, update `docs/plugins.md`, consider host/plugin version compatibility (`minMarinVersion`), and keep `sdk/` synced. When changing UI layout, keep `scripts/check-*.sh` click targets working.
6. **Git & PR conventions**:
   - Use Conventional Commits (`feat:`, `fix:`, `refactor:`, `docs:`, `ci:`, `chore:`), keeping unrelated concerns in separate atomic commits.
