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

A desktop DTV app that lets you seek frame by frame and capture any frame. It plays terrestrial, BS, and CS broadcasts from a [Mirakurun](https://github.com/Chinachu/Mirakurun) or [EDCB](https://github.com/xtne6f/EDCB) server (not yet tested with a real EDCB).

![Live viewing, rewinding, frame-by-frame capture, the guide, the library and a plugin in use](docs/assets/demo.en.webp)

<details>
<summary>Watch the full video with music (35 s)</summary>

https://github.com/user-attachments/assets/c396ce41-4ae3-437e-ae9e-da70c761863c

</details>

## Features

| Highlight | Details |
|---|---|
| **Timeshift 1-Frame Capture** | Scrub through the timeshift buffer and pick frame by frame to save as PNG / JPEG or copy, with optional burned-in captions |
| **Plugin-first** | Extensible with TSX [plugins](#plugins) (panels, overlays, video filters, and chapter providers) |
| **Native UI** | AppKit + Metal on macOS, Win32 + Direct2D on Windows |

| Feature | What it does |
|---|---|
| Watch | Live TV, local `.ts` files, and recordings on EPGStation / KonomiTV |
| Timeshift | Pause and rewind during live playback |
| Captions | ARIB caption rendering, audio and caption track switching |
| Recording | Save the current channel to `.ts` from the frame on screen (no extra tuner, auto-stop at program end) |
| Capture | Seek through the timeshift buffer and pick frame by frame, save as PNG / JPEG or copy (burn-in captions supported) |
| Guide | Separate window for GR / BS / CS with presets, genre filters, search, and EPGStation / KonomiTV reservations |
| Library | Recordings (local / EPGStation / KonomiTV) and captures grouped by series |
| Chapters | Created from KonomiTV CM sections or sidecar chapter files (OGM, `.edl`, etc.) with CM skip |
| Plugins | Extend features with TSX, installed and updated from GitHub repositories |
| Updates | Check for and install new releases |

| Guide | Capture |
|---|---|
| ![Guide](docs/assets/screenshots/guide.png) | ![Capture](docs/assets/screenshots/capture.png) |
| **Library** | **Settings** |
| ![Library](docs/assets/screenshots/library.png) | ![Settings](docs/assets/screenshots/settings.png) |

> [!NOTE]
> The channels and programmes in the video at the top are fictional. Screenshots were taken against a live Mirakurun server (the addresses in the settings window are examples). The application UI is in Japanese.

## Requirements

- **Required:** A [Mirakurun](https://github.com/Chinachu/Mirakurun) server with tuners, or EpgTimerSrv of [EDCB](https://github.com/xtne6f/EDCB) (the xtne6f fork; not yet tested with a real EDCB), on your network
- **OS:** macOS (Apple Silicon) or Windows (x86_64)
- **Optional (Recording):** [EPGStation](https://github.com/l3tnun/EPGStation) v2 or [KonomiTV](https://github.com/tsukumijima/KonomiTV) (for recording playback and reservations)

> [!IMPORTANT]
> marin has no scheduled recording of its own; it records only the channel you are watching. Reservations are created on EPGStation or KonomiTV (EDCB backend only).

## Quickstart

### 1. Install

**macOS (Apple Silicon) — Homebrew**

```bash
brew install --cask fastsnowy/tap/marin
```

**Windows (x86_64) — Scoop**

```powershell
scoop bucket add marin https://github.com/fastsnowy/scoop-bucket
scoop install marin
```

Without a package manager, download a package from [Releases](https://github.com/fastsnowy/marin/releases):

- **macOS:** Open `marin-v<version>-macos-arm64.dmg` and drag `marin.app` into `Applications`
- **Windows:** Extract `marin-v<version>-windows-x86_64.zip` (unpacks to a `marin/` folder) and run `marin\marin.exe`

> [!WARNING]
> The macOS build is ad-hoc signed and not notarized. If Gatekeeper blocks a DMG install, run the following (the Homebrew cask clears the quarantine flag on install):
>
> ```bash
> xattr -dr com.apple.quarantine /Applications/marin.app
> ```
>
> The Windows build is also unsigned. If SmartScreen warns about an unrecognized app, choose **More info** → **Run anyway**.

> [!TIP]
> Downloaded archives can be verified against `SHA256SUMS.txt` attached to each release.

### 2. Connect to Mirakurun or EDCB

Open settings (gear icon) → **接続・録画サーバー** (Connection and recorders), pick Mirakurun or EDCB under 視聴サーバー (Live TV server), enter its URL (e.g., `http://192.168.1.10:40772` or `tcp://192.168.1.10:4510`), and click 接続テスト＆適用 (Test and apply). EPGStation / KonomiTV can be configured on the same page.

> [!WARNING]
> EDCB support has only been tested against a fake test server, **not a real EDCB**. Please report problems in [Issues](https://github.com/fastsnowy/marin/issues).

EDCB needs three settings of its own first:

- Allow network access in EpgTimerSrv, including from the PC that runs marin (the default port is 4510)
- Set the BonDriver to view with in 視聴に使用するBonDriver in EpgTimerSrv
- Add `SrvPipe` to the TCP destinations of EpgDataCap_Bon

With EDCB, marin shows no station logos and reloads the guide every 5 minutes.

### Launch from CLI

On macOS, the binary is located at `/Applications/marin.app/Contents/MacOS/marin`. Scoop installs put `marin` on `PATH`.

```bash
marin --mirakurun http://192.168.1.10:40772   # connect to Mirakurun
marin --mirakurun tcp://192.168.1.10:4510     # connect to EDCB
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

### Creating a plugin

Open an empty folder in an AI coding agent (Claude Code, Codex, Cursor, etc.) and paste the following prompt to automatically install the SDK, implement the plugin, and verify the build:

```text
Run `npx -y skills add fastsnowy/marin --skill marin-plugin-dev -y`, read `.agents/skills/marin-plugin-dev/SKILL.md`, and create a new marin plugin in this folder (including installing `marin-plugin-sdk`, type-checking, and verifying the build).

What to build: <describe your plugin here>
```

To try it in marin, enable **開発者モード** (Developer Mode) on the **設定 → プラグイン** page, run `npm run dev` (or `pnpm dev`) in the folder, and toggle the plugin on.

Or set up manually with the CLI:

```bash
pnpm add -D marin-plugin-sdk typescript   # tsconfig.json extends marin-plugin-sdk/tsconfig.base.json
pnpm tsc -p .                             # type check
pnpm marin-plugin build . dist            # bundle
pnpm marin-plugin dev .                   # rebuild on each save into marin in developer mode
```

For GitHub Releases publishing see [sdk/README.md](sdk/README.md), for the API and manifest reference see [docs/plugins.md](docs/plugins.md) (also bundled in `marin-plugin-sdk`), and for a sample see [plugins/hello](plugins/hello).

## Build from source

### Prerequisites

- Rust 1.100.1 (pinned via `rust-toolchain.toml`)
- FFmpeg 9.1 + `pkg-config` (e.g., Homebrew `ffmpeg` and `pkg-config` on macOS)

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
| [xtne6f/EDCB](https://github.com/xtne6f/EDCB) | Tuner server (broadcasts and program data), backend for reservations through KonomiTV |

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
