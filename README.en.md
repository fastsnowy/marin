<p align="center">
  <img src="docs/assets/banner.png" alt="marin" width="100%">
</p>

<p align="center">
  <a href="https://github.com/fastsnowy/marin/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/fastsnowy/marin/ci.yml?branch=main&style=flat-square&label=CI" alt="CI"></a>
  <a href="https://github.com/fastsnowy/marin/releases"><img src="https://img.shields.io/github/v/release/fastsnowy/marin?style=flat-square" alt="Release"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-555555?style=flat-square" alt="macOS | Windows">
  <img src="https://img.shields.io/badge/Rust-1.100-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.100">
  <img src="https://img.shields.io/badge/UI-GPUI-084CCF?style=flat-square" alt="GPUI">
  <img src="https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white" alt="FFmpeg 9.1">
  <img src="https://img.shields.io/badge/Plugins-JS%20%2F%20TS-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="Plugins: JS / TS">
</p>

<p align="center">
  <a href="README.md">日本語</a> | English
</p>

A desktop DTV app for watching terrestrial, BS and CS broadcasts from a [Mirakurun](https://github.com/Chinachu/Mirakurun) server.

![Player](docs/assets/screenshots/player.png)

## Features

| Feature | What it does |
|---|---|
| Watch | Live TV, local `.ts` files, and recordings on EPGStation / KonomiTV |
| Timeshift | Pause and rewind while live |
| Captions | ARIB captions. Audio and caption track switching |
| Recording | Saves the channel you are watching to `.ts`, starting from the frame on screen. Uses no extra tuner. Can stop when the program ends |
| Capture | Pick a frame one field at a time without stopping playback; save as PNG / JPEG and copy. Captions can be burned in |
| Guide | GR / BS / CS in its own window. Presets, genre filter, search. Recording reservations on EPGStation / KonomiTV |
| Library | Recordings (local / EPGStation / KonomiTV) and captures, grouped by series |
| Chapters | From KonomiTV's CM sections or a chapter file next to a local `.ts` (OGM, `.edl`, and others). CM skip |
| Plugins | Add features in TypeScript or JavaScript, npm packages included. Install from a URL, zip or drag and drop |

| Guide | Capture |
|---|---|
| ![Guide](docs/assets/screenshots/guide.png) | ![Capture](docs/assets/screenshots/capture.png) |
| **Library** | **Settings** |
| ![Library](docs/assets/screenshots/library.png) | ![Settings](docs/assets/screenshots/settings.png) |

> [!NOTE]
> The screenshots are taken against a real Mirakurun, with the broadcast picture pixelated. The UI is in Japanese.

## Requirements

- A [Mirakurun](https://github.com/Chinachu/Mirakurun) server with a tuner on your network
- macOS (Apple Silicon) or Windows (x86_64)
- For recordings and reservations: [EPGStation](https://github.com/l3tnun/EPGStation) v2 or [KonomiTV](https://github.com/tsukumijima/KonomiTV)

> [!IMPORTANT]
> marin has no scheduled recording of its own; it records only the channel you are watching. Reservations go to EPGStation or KonomiTV (EDCB backend only).

## Quickstart

1. Download a package from [Releases](https://github.com/fastsnowy/marin/releases).
   - **macOS:** open `marin-v<version>-macos-arm64.dmg` and drag `marin.app` into `Applications`
   - **Windows:** unpack `marin-v<version>-windows-x86_64.zip` and run `marin.exe`
2. Open settings (gear icon) → **接続・録画サーバー** (Connection and recorders), enter your Mirakurun URL such as `http://192.168.1.10:40772`, and press 接続テスト＆適用 (Test and apply). EPGStation / KonomiTV are set on the same page.
3. Optional: **プラグイン** (Plugins) → paste `https://github.com/fastsnowy/marin/releases` into the URL field and press GitHub から追加 (Add from GitHub) to get the bundled plugins.

> [!WARNING]
> The macOS build is ad-hoc signed and not notarized. If Gatekeeper blocks it, right-click → Open, or run:
>
> ```bash
> xattr -dr com.apple.quarantine /Applications/marin.app
> ```

> [!TIP]
> Downloads can be checked against `SHA256SUMS.txt`.

From the command line:

```bash
marin --mirakurun http://192.168.1.10:40772   # connect to Mirakurun
marin path/to/recording.ts                    # play a local MPEG-TS file
```

| Saved to | macOS | Windows |
|---|---|---|
| Recordings | `~/Movies/marin` | `~/Videos/marin` |

### Keys

Everything works with the mouse; moving it over the video shows the controls. Keys can be changed in settings → **ホットキー** (Hotkeys).

| Key | Action |
|---|---|
| `Space` | Play / pause |
| `↑` / `↓` | Previous / next channel |
| `G` | Guide (`/` search, `Tab` band, `Home` now) |
| `L` | Library |
| `C` | Capture (`←` / `→` one field, `PgUp` / `PgDn` ±1 s, `Enter` save) |
| `R` | Start / stop recording |
| `I` | Program info |
| `[` / `]` | Previous / next chapter |
| `T` | Always on top |
| `Cmd+O` / `Ctrl+O` | Open a TS file |
| `Esc` | Close panels and windows |

## Plugins

Add plugins from settings → **プラグイン**: a GitHub link (`owner/repo`, `tree`, `/releases`), a direct link to a `.zip`, a file picker, or drag and drop, then turn them on with their switch.

> [!NOTE]
> marin lists every plugin it found with the permissions it asks for before installing. A plugin with an id that is already installed replaces it and keeps its settings.

| Plugin | Kind | What it does |
|---|---|---|
| `syobocal-enricher` | Enricher | Work title, episode and tags from しょぼいカレンダー |
| `lgd-delogo` | Processor | Removes a translucent station logo with an AviUtl `.lgd` / `.lgd2` file |
| `eagle-sink` | Sink | Sends each capture to Eagle |

To write one against a prebuilt marin install (no marin source checkout or Rust toolchain needed), run `npx marin-plugin-sdk init <id>`, then `npm install && npm run install-dev` (or `--template minimal` with no build step); see [docs/plugins.md](docs/plugins.md).

## Build from source

Needs Rust 1.100.1 (pinned in `rust-toolchain.toml`) and FFmpeg 9.1.

```bash
brew install ffmpeg pkg-config        # macOS
cargo build --release -p marin-app    # the app
scripts/build-plugins.sh              # bundled plugins into plugins/dist/
scripts/make-fixture.sh fixtures/sample.ts
scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
cargo test --workspace                # tests read the fixtures above
```

> [!TIP]
> Homebrew's FFmpeg is fine for development. To build against the LGPL FFmpeg the release ships, run `scripts/build-ffmpeg.sh macos <prefix>` and set `PKG_CONFIG_PATH=<prefix>/lib/pkgconfig`.

## Documentation

| Guide | Covers |
|---|---|
| [Plugins](docs/plugins.md) | Extension points, host API, manifest and permissions, TypeScript, install and sharing |
| [Plan](docs/plan.md) | What each slice set out to prove and how it is checked |
| [Decisions](docs/decisions.tsv) | Dated log of design decisions with their evidence |
| [Evidence](docs/evidence/) | Measurements and screenshots behind the decisions |

## Acknowledgements

marin builds on these projects and services.

**Servers and services**

| Project | Used for |
|---|---|
| [Chinachu/Mirakurun](https://github.com/Chinachu/Mirakurun) | Tuner server: broadcasts and program data |
| [l3tnun/EPGStation](https://github.com/l3tnun/EPGStation) | Recording playback, reservations |
| [tsukumijima/KonomiTV](https://github.com/tsukumijima/KonomiTV) | Recording playback, CM-section chapters, reservations |
| [xtne6f/EDCB](https://github.com/xtne6f/EDCB) | Backend for reservations through KonomiTV |
| [しょぼいカレンダー](https://cal.syoboi.jp/) | Program data for `syobocal-enricher` |
| [Eagle](https://eagle.cool/) | Destination for `eagle-sink` |

**Libraries and assets**

| Project | Used for |
|---|---|
| [zed-industries/zed](https://github.com/zed-industries/zed/tree/main/crates/gpui) (GPUI) | UI framework |
| [FFmpeg/FFmpeg](https://github.com/FFmpeg/FFmpeg) / [zmwangx/rust-ffmpeg](https://github.com/zmwangx/rust-ffmpeg) | Video and audio decoding (LGPL build shipped) |
| [bellard/quickjs](https://github.com/bellard/quickjs) / [DelSkayn/rquickjs](https://github.com/DelSkayn/rquickjs) | Plugin runtime |
| [alangpierce/sucrase](https://github.com/alangpierce/sucrase) | TypeScript plugin transform ([vendored](crates/marin-plugin-host/vendor/README.md)) |
| [RustAudio/cpal](https://github.com/RustAudio/cpal) | Audio output |
| [linebender/resvg](https://github.com/linebender/resvg) | Rendering burned-in captions |
| [lucide-icons/lucide](https://github.com/lucide-icons/lucide) | Icons ([ISC License](crates/marin-app/assets/icons/LICENSE)) |

Licenses of the other dependencies are in `THIRD-PARTY-NOTICES.txt` in the release archives.
