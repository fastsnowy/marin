# marin

English | [日本語](README.ja.md)

![Rust 1.100](https://img.shields.io/badge/Rust-1.100-000000?style=flat-square&logo=rust&logoColor=white)
![GPUI](https://img.shields.io/badge/UI-GPUI-084CCF?style=flat-square)
![FFmpeg 9.1](https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white)
![Plugins: JS / TS](https://img.shields.io/badge/Plugins-JS%20%2F%20TS-3178C6?style=flat-square&logo=typescript&logoColor=white)
![macOS | Windows](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-555555?style=flat-square)
[![CI](https://img.shields.io/github/actions/workflow/status/howamun-day/marin/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/howamun-day/marin/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/howamun-day/marin?style=flat-square)](https://github.com/howamun-day/marin/releases)

A desktop app for watching TV from a Mirakurun server and capturing anime frames straight from the broadcast stream, frame-exact and without stopping playback.

> [!NOTE]
> marin is a viewer. It needs a Mirakurun server with a tuner on your network. It records only the channel you are watching, while you watch; there is no scheduled recording. The macOS build is ad-hoc signed, not notarized.

| Area | Implementation |
|---|---|
| Playback | FFmpeg decode, `bwdif` deinterlacing to 59.94p, audio-clock A/V sync via `cpal`, first frame about 0.2–0.6 s after the stream starts |
| Source | Mirakurun REST, TS stream and SSE events (`reqwest`, rustls with ring) |
| Timeshift | Disk ring buffer of 512 MB–4 GB with a PTS / TOT index; seek back while live |
| Capture | Separate window over the buffer, one-field steps on a filmstrip, BT.709 limited-range to RGB, Lanczos to 1920×1080, PNG with iTXt metadata or JPEG, copy to clipboard |
| Recording | The record button (or `R`) saves the channel's MPEG-TS to a `.ts` file, from the frame on screen until you stop or change channel. It copies the timeshift buffer, so it uses no second tuner stream. Files go to `~/Movies/marin` (macOS) or `~/Videos/marin`, named `YYYY-MM-DD HHMM <station> <program>.ts`. Optionally stops when the program on air at the start ends (settings → キャプチャ → 番組終了で録画を停止) |
| Guide | GR / BS / CS, live updates over SSE, presets (on air, anime, new series), genre filter, IME-aware search |
| UI | GPUI, frameless full-bleed video, hover controls, mouse first with keyboard shortcuts |
| Plugins | One `.js` or `.ts` file run in embedded QuickJS; frame processors, metadata enrichers, sinks, overlays, panels; permission manifest; install from a URL, zip or drag and drop |
| Platforms | macOS (Apple Silicon) and Windows (x86_64); FFmpeg libraries bundled |

## Quickstart

1. Download the package for your platform from [Releases](https://github.com/howamun-day/marin/releases).
   - **macOS:** open `marin-v<version>-macos-arm64.dmg` and drag `marin.app` into `Applications`. If Gatekeeper blocks it, right-click → Open, or run `xattr -dr com.apple.quarantine /Applications/marin.app`.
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

The release archives also contain FFmpeg 9.1 as shared libraries, built by [`scripts/build-ffmpeg.sh`](scripts/build-ffmpeg.sh) with `--disable-gpl --disable-nonfree` and no external libraries, so FFmpeg in them is under the LGPL-2.1-or-later and you may replace the libraries with your own build. Each archive carries the license texts in `licenses/` (`marin.app/Contents/Resources/licenses` on macOS): marin's license, FFmpeg's license with the URL and SHA-256 of its source tarball, and the notices for the Rust crates and other third-party code compiled into marin.

The Lucide icons in `crates/marin-app/assets/icons` are under the [ISC License](crates/marin-app/assets/icons/LICENSE), and the vendored sucrase bundle is described in [`crates/marin-plugin-host/vendor/README.md`](crates/marin-plugin-host/vendor/README.md).
