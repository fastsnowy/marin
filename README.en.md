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
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue?style=flat-square" alt="License: MIT"></a>
</p>

<p align="center">
  <a href="README.md">日本語</a> | English
</p>

A desktop DTV app for watching terrestrial, BS, and CS broadcasts from a [Mirakurun](https://github.com/Chinachu/Mirakurun) server.

![Player](docs/assets/screenshots/player.png)

## Features

<table>
  <tr>
    <td width="50%" align="center">
      <a href="#plugins"><img src="https://img.shields.io/badge/Plugin--first-TSX%20%2B%20QuickJS-3178C6?style=for-the-badge&logo=typescript&logoColor=white" alt="Plugin-first: TSX + QuickJS"></a><br><br>
      <strong>Extensible with TSX plugins</strong><br>
      Add panels, overlays, video filters, and chapter providers
    </td>
    <td width="50%" align="center">
      <img src="https://img.shields.io/badge/Capture-1--Frame%20Precision-0E8A16?style=for-the-badge" alt="Capture: 1-Frame Precision"><br><br>
      <strong>Seek back and pick frame by frame</strong><br>
      Scrub through timeshift history to save or copy any moment
    </td>
  </tr>
</table>

| Feature | What it does |
|---|---|
| Watch | Live TV, local `.ts` files, and recordings on EPGStation / KonomiTV |
| Timeshift | Pause and rewind during live playback |
| Captions | ARIB caption rendering, audio and caption track switching |
| Recording | Save the current channel to `.ts` from the frame on screen (no extra tuner, auto-stop at program end) |
| Capture | Seek back through past playback and pick frame by frame, save as PNG / JPEG or copy (burn-in captions supported) |
| Guide | Separate window for GR / BS / CS with presets, genre filters, search, and EPGStation / KonomiTV reservations |
| Library | Recordings (local / EPGStation / KonomiTV) and captures grouped by series |
| Chapters | Created from KonomiTV CM sections or sidecar chapter files (OGM, `.edl`, etc.) with CM skip |
| Plugins | Extend features with TSX, installed and updated from GitHub repositories |
| Native UI | AppKit + Metal on macOS, Win32 + Direct2D on Windows |

| Guide | Capture |
|---|---|
| ![Guide](docs/assets/screenshots/guide.png) | ![Capture](docs/assets/screenshots/capture.png) |
| **Library** | **Settings** |
| ![Library](docs/assets/screenshots/library.png) | ![Settings](docs/assets/screenshots/settings.png) |

> [!NOTE]
> Screenshots were taken against a live Mirakurun server with the broadcast video pixelated. The application UI is in Japanese.

## Requirements

- ![Required](https://img.shields.io/badge/Required-Mirakurun-084CCF?style=flat-square) A [Mirakurun](https://github.com/Chinachu/Mirakurun) server with tuners on your network
- ![OS](https://img.shields.io/badge/OS-macOS%20arm64%20%7C%20Windows%20x86__64-555555?style=flat-square) macOS (Apple Silicon) or Windows (x86_64)
- ![Optional](https://img.shields.io/badge/Optional-Recorder-6e7781?style=flat-square) [EPGStation](https://github.com/l3tnun/EPGStation) v2 or [KonomiTV](https://github.com/tsukumijima/KonomiTV) (for recording playback and reservations)

> [!IMPORTANT]
> marin has no scheduled recording of its own; it records only the channel you are watching. Reservations are created on EPGStation or KonomiTV (EDCB backend only).

## Quickstart

1. Download a package from [Releases](https://github.com/fastsnowy/marin/releases).
   - ![macOS](https://img.shields.io/badge/macOS-arm64-333333?style=flat-square) Open `marin-v<version>-macos-arm64.dmg` and drag `marin.app` into `Applications`
   - ![Windows](https://img.shields.io/badge/Windows-x86__64-0078D4?style=flat-square) Extract `marin-v<version>-windows-x86_64.zip` (unpacks to a `marin/` folder) and run `marin\marin.exe`
2. Open settings (gear icon) → **接続・録画サーバー** (Connection and recorders), enter your Mirakurun URL (e.g., `http://192.168.1.10:40772`), and click 接続テスト＆適用 (Test and apply). EPGStation / KonomiTV can be configured on the same page.

> [!WARNING]
> The macOS build is ad-hoc signed and not notarized. If Gatekeeper blocks it, run:
>
> ```bash
> xattr -dr com.apple.quarantine /Applications/marin.app
> ```
>
> The Windows build is also unsigned. If SmartScreen warns about an unrecognized app, choose **More info** → **Run anyway**.

> [!TIP]
> Downloaded archives can be verified against `SHA256SUMS.txt` attached to each release.

### Launch from CLI

On macOS DMG installs, the binary is located at `/Applications/marin.app/Contents/MacOS/marin`.

```bash
marin --mirakurun http://192.168.1.10:40772   # connect to Mirakurun
marin path/to/recording.ts                    # play a local MPEG-TS file
marin --no-plugins                            # start in safe mode without loading plugins
```

### Data locations

| Type | macOS | Windows |
|---|---|---|
| Recordings | `~/Movies/marin` | `~/Videos/marin` |
| Captures | `~/Pictures/marin` | `~/Pictures/marin` |
| Settings & logs | `~/Library/Application Support/marin` | `%APPDATA%\marin` |

### Keys

Everything can be controlled with the mouse; moving the pointer over the video reveals the control bar. Key bindings can be customized in settings → **ホットキー** (Hotkeys).

## Plugins

### Adding a plugin

Enter `owner/repo`, `owner/repo/<plugin-name>`, or a GitHub URL in settings → **プラグイン** → プラグインを追加 (Add plugin), then enable it with its switch. The bundled `capture-tone` plugin (キャプチャ色調補正, [plugins/capture-tone](plugins/capture-tone)) can also be enabled on the same page.

> [!WARNING]
> Plugins are not signed and marin does not inspect their contents. Install only plugins you trust.

### Development quickstart

Write plugins in TSX and load them with developer mode enabled.

```bash
pnpm add -D marin-plugin-sdk typescript   # tsconfig.json extends marin-plugin-sdk/tsconfig.base.json
pnpm tsc -p .                             # type check
pnpm marin-plugin build . dist            # bundle
pnpm marin-plugin dev .                   # rebuild on each save into marin in developer mode
```

See [docs/plugins.md](docs/plugins.md) for the API and manifest reference, and [plugins/hello](plugins/hello) for a sample.

## Build from source

### Prerequisites

- ![Rust](https://img.shields.io/badge/Rust-1.100.1-000000?style=flat-square&logo=rust&logoColor=white) Pinned via `rust-toolchain.toml`
- ![FFmpeg](https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white) + `pkg-config` (e.g., Homebrew `ffmpeg` and `pkg-config` on macOS)

```bash
brew install ffmpeg pkg-config        # macOS
cargo build --release -p marin-shell  # the app (target/release/marin)
scripts/make-fixture.sh fixtures/sample.ts
scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
scripts/make-tracks-fixture.sh fixtures/tracks.ts
cargo test --workspace -- --test-threads=2  # tests read the fixtures above
```

> [!NOTE]
> To build against the LGPL FFmpeg that ships with releases, run `scripts/build-ffmpeg.sh macos <prefix>` and set `PKG_CONFIG_PATH=<prefix>/lib/pkgconfig`.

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
