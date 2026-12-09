# marin: plan

Goal: a Mirakurun viewer for macOS and Windows that can also capture anime frames straight from the TS. Everything is checked against generated TS files (`scripts/make-fixture.sh` and friends) and a fake Mirakurun, so it runs without a tuner. Windows is checked in CI only. Dated decisions and their evidence are in `docs/decisions.tsv`.

## Architecture

| Layer | Crates | Does |
| --- | --- | --- |
| App | `marin-shell` (binary `marin`) | The windows (player, guide, capture, library, settings, setup), drawn by Native Shell's native backends (`nsh-platform-macos`: AppKit, `nsh-platform-windows`: Win32). The host UI is Rust `#[component]`s. The video is a native component: Metal on macOS, Direct2D on Windows. Builds on macOS and Windows only. |
| Plugins | `marin-plugins` | TSX plugins on nsh's QuickJS: manifest, settings, capabilities, the `@marin/host` module, native whole-frame filters (delogo), packaging and trust. Its `marin-plugin` bin bundles plugins and writes their declarations. See `docs/plugins.md`. |
| Player | `marin-player-core` | Settings, playback state, tuning, timeshift, recording, the programme feed and the keymap, free of UI code. |
| Media | `marin-media`, `marin-image`, `marin-caption`, `marin-capture` | FFmpeg decode with bwdif and the audio clock, YUV to RGB and resize, ARIB captions, frame-exact capture and saving. |
| Stream | `marin-ts`, `marin-buffer`, `marin-source`, `marin-guide`, `marin-core` | TS parsing and index, the timeshift ring buffer, Mirakurun / EPGStation / KonomiTV clients, the in-memory guide, shared types. |
| Test support | `fake-mirakurun` | A fake Mirakurun that loops a TS file. |

Samples of plugins are in `plugins/`, and the generated declarations go to `sdk/generated/`.

## Checks

- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` (fixtures from `scripts/make-fixture.sh`, `make-tot-fixture.sh`, `make-tracks-fixture.sh`). On Linux, CI excludes `marin-shell`.
- `scripts/check-{player,live,guide,settings,library,capture,image,filters,plugins,record}.sh` drive the release binary on macOS through System Events and write their evidence to `target/`.
- `npx -p typescript@5.9.3 tsc -p plugins` after `marin-plugin types sdk/generated`.

## How it got here

1. **First slice (GPUI).** Video playback, A/V sync, frame-exact capture and the colour pipeline, first proved in a GPUI app (`marin-app`). Gates: A/V within ±40 ms over 60 s, capture PSNR ≥ 45 dB against FFmpeg's bwdif field.
2. **Guide, live, recording, library, plugins.** Built on that app, with plugins on an embedded rquickjs host.
3. **Native Shell migration (2026-12-09 to 12-10).** The B1 spike showed nsh's native backends matching GPUI on the same files. The shared player core moved out of the GPUI app (A3, A4), the six screens moved to `marin-shell` (D0–D5), and G1 and G2 closed the gaps on Windows and in the UI. TSX plugins on nsh's QuickJS replaced the rquickjs host (P1, P2a–P2c), and the release moved to `marin-shell` (F1). F2 removed `marin-app`, the rquickjs host, its CLI, SDK and plugins, and renamed the binary to `marin`.

## Open

- P2d: the rest of the `marin-plugin` CLI (`new`, `check`, `dev`, `package`, `verify`). The npm SDK (`marin-plugin-sdk`) and its publish workflow ship `build` and `types` today.
- Rebuilding the earlier plugins (syobocal-enricher, lgd-delogo, eagle-sink) on the TSX API.
- Windows checks on hardware; today Windows compiles and runs its unit tests in CI only.
