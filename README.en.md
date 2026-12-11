<p align="center">
  <img src="docs/assets/banner.png" alt="marin" width="100%">
</p>

<p align="center">
  <a href="https://github.com/fastsnowy/marin/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/fastsnowy/marin/ci.yml?branch=main&style=flat-square&label=CI" alt="CI"></a>
  <a href="https://github.com/fastsnowy/marin/releases"><img src="https://img.shields.io/github/v/release/fastsnowy/marin?style=flat-square" alt="Release"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-555555?style=flat-square" alt="macOS | Windows">
  <img src="https://img.shields.io/badge/Rust-1.100-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.100">
  <img src="https://img.shields.io/badge/UI-Native%20Shell-084CCF?style=flat-square" alt="Native Shell">
  <img src="https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white" alt="FFmpeg 9.1">
  <img src="https://img.shields.io/badge/Plugins-TSX-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="Plugins: TSX">
</p>

<p align="center">
  <a href="README.md">日本語</a> | English
</p>

A desktop DTV app for watching terrestrial, BS and CS broadcasts from a [Mirakurun](https://github.com/Chinachu/Mirakurun) server. It is plugin-first: what its windows show and everything they let you do is open to plugins too.

![Player](docs/assets/screenshots/player.png)

## Plugin-first

Everything marin's windows show and everything the user can do in them is exposed through the plugin API (`@marin/host`). Features are added as plugins written with the SDK ([marin-plugin-sdk](https://www.npmjs.com/package/marin-plugin-sdk)) alone, without changing marin.

| What | Covers |
|---|---|
| Read the state | Playback, programme, service, tracks, timeshift, recording, volume, the frame selected in the capture window; changes arrive as events |
| Act | Every command a shortcut can run, seeking, tuning, volume, track selection, marin's settings |
| Add UI | Panels and buttons in the player and the capture window, overlays on the video, windows of their own, commands |
| Work with video | Native filters (logo removal, colour correction), reading the frames shown, the capture image |
| Connect | Programme metadata, handing captures and recordings on, HTTP, local IPC (Unix sockets, named pipes) |

A button that sends captures to an image manager, colour correction for captures, ニコニコ実況 comments over the video, a Discord "now watching" status, and building a logo's `.lgd` can all be plugins.

### Installing and writing plugins

Plugins are written in TSX and run on Native Shell's QuickJS. Enter a plugin's GitHub repository (`owner/repo` or its URL) in settings → **プラグイン** → プラグインを追加 (Add plugin) and turn it on with its switch. marin installs the latest release, and first shows the plugin's id and the capabilities it asks for (network, clipboard, files). Controlling the player, reading and changing marin's settings, and local IPC need no declaration. A newer release shows an Update button. Plugins are not signed and marin does not review them; install only from repositories you trust. Built folders load only in developer mode.

> [!NOTE]
> The earlier JavaScript plugins (`syobocal-enricher`, `lgd-delogo`, `eagle-sink`) will be rebuilt on the new API. The SDK is on npm as [marin-plugin-sdk](https://www.npmjs.com/package/marin-plugin-sdk).

```bash
pnpm add -D marin-plugin-sdk typescript   # tsconfig.json extends marin-plugin-sdk/tsconfig.base.json
pnpm tsc -p .                             # type check
pnpm marin-plugin build . dist            # bundle
```

You can also try them from the repository. The sample is in [plugins/hello](plugins/hello).

```bash
cargo run -p marin-plugins --bin marin-plugin -- types sdk/generated            # declarations
cargo run -p marin-plugins --bin marin-plugin -- build plugins/hello target/plugins/hello
cargo run --release -p marin-shell -- --install-plugin target/plugins/hello      # load in developer mode
```

The API and the manifest are in [docs/plugins.md](docs/plugins.md).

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
| Plugins | Add and change features in TSX ([plugin-first](#plugin-first)). Installed and updated from a GitHub repository |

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

## Build from source

Needs Rust 1.100.1 (pinned in `rust-toolchain.toml`) and FFmpeg 9.1.

```bash
brew install ffmpeg pkg-config        # macOS
cargo build --release -p marin-shell  # the app (target/release/marin)
scripts/make-fixture.sh fixtures/sample.ts
scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
cargo test --workspace                # tests read the fixtures above
```

> [!TIP]
> Homebrew's FFmpeg is fine for development. To build against the LGPL FFmpeg the release ships, run `scripts/build-ffmpeg.sh macos <prefix>` and set `PKG_CONFIG_PATH=<prefix>/lib/pkgconfig`.

## Acknowledgements

marin builds on these projects and services.

**Servers and services**

| Project | Used for |
|---|---|
| [Chinachu/Mirakurun](https://github.com/Chinachu/Mirakurun) | Tuner server: broadcasts and program data |
| [l3tnun/EPGStation](https://github.com/l3tnun/EPGStation) | Recording playback, reservations |
| [tsukumijima/KonomiTV](https://github.com/tsukumijima/KonomiTV) | Recording playback, CM-section chapters, reservations |
| [xtne6f/EDCB](https://github.com/xtne6f/EDCB) | Backend for reservations through KonomiTV |

**Libraries and assets**

| Project | Used for |
|---|---|
| [longbridge/nsh](https://github.com/longbridge/nsh) (Native Shell) | UI framework (AppKit on macOS, Win32 on Windows) and plugin runtime |
| [FFmpeg/FFmpeg](https://github.com/FFmpeg/FFmpeg) / [zmwangx/rust-ffmpeg](https://github.com/zmwangx/rust-ffmpeg) | Video and audio decoding (LGPL build shipped) |
| [bellard/quickjs](https://github.com/bellard/quickjs) / [longbridge/rquickjs](https://github.com/longbridge/rquickjs) (quickjs-jit) | JavaScript engine for plugins |
| [RustAudio/cpal](https://github.com/RustAudio/cpal) | Audio output |
| [linebender/resvg](https://github.com/linebender/resvg) | Rendering burned-in captions |
| [lucide-icons/lucide](https://github.com/lucide-icons/lucide) | Icons ([ISC License](crates/marin-shell/assets/icons/LICENSE)) |

Licenses of the other dependencies are in `THIRD-PARTY-NOTICES.txt` in the release archives.
