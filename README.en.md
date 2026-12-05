# marin

[日本語](README.md) | English

![Rust 1.100](https://img.shields.io/badge/Rust-1.100-000000?style=flat-square&logo=rust&logoColor=white)
![GPUI](https://img.shields.io/badge/UI-GPUI-084CCF?style=flat-square)
![FFmpeg 9.1](https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white)
![Plugins: JS / TS](https://img.shields.io/badge/Plugins-JS%20%2F%20TS-3178C6?style=flat-square&logo=typescript&logoColor=white)
![macOS | Windows](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-555555?style=flat-square)
[![CI](https://img.shields.io/github/actions/workflow/status/howamun-day/marin/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/howamun-day/marin/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/howamun-day/marin?style=flat-square)](https://github.com/howamun-day/marin/releases)

A desktop DTV app for watching terrestrial, BS and CS broadcasts from a Mirakurun server.

| Feature | What it does |
|---|---|
| Watch | Live TV. Also plays local `.ts` files |
| Timeshift | Pause and rewind while live |
| Recording | The record button (or `R`) saves the channel you are watching to a `.ts` file, starting from the frame on screen. Uses no extra tuner. Can stop automatically when the program ends. Files go to `~/Movies/marin` (macOS) or `~/Videos/marin` (Windows) |
| Capture | Pick a frame from the rewound video one frame at a time, without stopping playback, and save it as PNG / JPEG and copy it to the clipboard |
| Guide | GR / BS / CS. Presets (on air, anime, new series), genre filter, search |
| Controls | Video-only window; controls appear when you hover. Everything works with the mouse, with keyboard shortcuts too |
| Plugins | Add features with a single `.js` or `.ts` file (capture filters, program metadata, sending to other apps, video overlays, and more). Install from a URL, zip or drag and drop |

## Requirements

- A [Mirakurun](https://github.com/Chinachu/Mirakurun) server with a tuner on your network
- macOS (Apple Silicon) or Windows (x86_64)

marin records only the channel you are watching; there is no scheduled recording.

## Quickstart

1. Download the package for your platform from [Releases](https://github.com/howamun-day/marin/releases).
   - **macOS:** open `marin-v<version>-macos-arm64.dmg` and drag `marin.app` into `Applications`. The build is ad-hoc signed, not notarized, so if Gatekeeper blocks it, right-click → Open, or run `xattr -dr com.apple.quarantine /Applications/marin.app`.
   - **Windows:** unpack `marin-v<version>-windows-x86_64.zip` and run `marin.exe`.
2. Open the settings window (gear icon in the bottom bar) → **接続** (Connection), enter your Mirakurun URL such as `http://192.168.1.10:40772`, and press 接続を適用 (Apply).
3. Optional: **プラグイン** (Plugins) → paste `https://github.com/howamun-day/marin/releases` into the URL field and press URL から追加 (Add from URL) to get the bundled plugins.

Downloads can be checked against `SHA256SUMS.txt`.

From the command line:

```bash
marin --mirakurun http://192.168.1.10:40772   # connect to Mirakurun
marin path/to/recording.ts                    # play a local MPEG-TS file
```

### Keys

Everything works with the mouse. Moving it over the video shows the controls.

| Key | Action |
|---|---|
| `Space` | Play / pause |
| `↑` / `↓` | Previous / next channel |
| `C` | Open the capture window (playback continues) |
| `R` | Start / stop recording |
| `G` | Open / close the guide (`/` search, `Tab` band, `Home` now) |
| `←` / `→` | Capture: one field back / forward (`PgUp` / `PgDn` ±1 s, `Enter` save and copy) |
| `Esc` | Close panels, settings, capture window |

## Plugins

Add plugins from settings → **プラグイン**: paste a GitHub link (`owner/repo`, a `tree` or `blob` link, or `/releases`) or a direct link to a `.zip`, `.js` or `.ts`, pick a file, or drop one on the player or settings window. marin lists every plugin it found with the permissions it asks for, and installs nothing until you confirm. A plugin with an id that is already installed replaces it and keeps its settings.

| Plugin | Kind | What it does |
|---|---|---|
| `syobocal-enricher` | Enricher | Work title, episode and tags from しょぼいカレンダー |
| `episode-enricher` | Enricher | Episode number from the program name, offline |
| `lgd-delogo` | Processor | Removes a translucent station logo with an AviUtl `.lgd` / `.lgd2` file |
| `frame-filters` | Processor | Sample filters: invert, black rectangle |
| `eagle-sink` | Sink | Sends each capture to Eagle |
| `program-hud` | Overlay | Program, station and elapsed time in a corner of the video |

Writing one takes a single file and no toolchain; see [docs/plugins.md](docs/plugins.md).

## Build from source

Needs Rust 1.100.1 (pinned in `rust-toolchain.toml`) and FFmpeg 9.1. On macOS: `brew install ffmpeg pkg-config`. Homebrew's FFmpeg is fine for development; to build against the LGPL FFmpeg the release ships, run `scripts/build-ffmpeg.sh macos <prefix>` and set `PKG_CONFIG_PATH=<prefix>/lib/pkgconfig`.

```bash
cargo build --release -p marin-app   # the app
scripts/build-plugins.sh             # bundled plugins into plugins/dist/
scripts/make-fixture.sh fixtures/sample.ts
scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
cargo test --workspace               # tests read the fixtures above
```

## Documentation

| Guide | Covers |
|---|---|
| [Plugins](docs/plugins.md) | Extension points, host API, manifest and permissions, TypeScript, install and sharing |
| [Plan](docs/plan.md) | What each slice set out to prove and how it is checked |
| [Decisions](docs/decisions.tsv) | Dated log of design decisions with their evidence |
| [Evidence](docs/evidence/) | Measurements and screenshots behind the decisions |

## License

marin's source code is licensed under the [MIT License](LICENSE).

The Lucide icons in `crates/marin-app/assets/icons` are under the [ISC License](crates/marin-app/assets/icons/LICENSE), and the vendored sucrase bundle is described in [`crates/marin-plugin-host/vendor/README.md`](crates/marin-plugin-host/vendor/README.md).
