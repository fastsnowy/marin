---
name: marin-ui-checks
description: >-
  Runs scripted macOS UI and playback verification for marin-shell using scripts/check-*.sh,
  scripts/drive.sh, fake-mirakurun, and Swift Accessibility tools. Use when verifying UI changes,
  A/V sync, capture accuracy, guide rendering, recording, settings, library, or plugins on macOS.
metadata:
  internal: true
---

# Marin macOS Scripted UI Checks

The `scripts/check-*.sh` scripts launch a release build of `marin` (`marin-shell`) against generated MPEG-TS fixtures, `fake-mirakurun`, or `scripts/tools/fake-epgstation.py`, driving the window via macOS Accessibility (`System Events`) and Swift helpers (`scripts/tools/{winid,mouse,wheel,ime}.swift`).

## Prerequisites

- macOS with `ffmpeg`, `swiftc`, `python3`, and Accessibility permission granted to the terminal running the script.
- Each script sources `scripts/drive.sh`, which creates a fresh temporary `MARIN_STATE_DIR` so saved servers, last channel, and plugins never leak across runs.

## Available Check Scripts

| Script | Verifies |
| :--- | :--- |
| `scripts/check-player.sh` | File playback screenshots, 60 s A/V sync (`+-40 ms`), RSS growth, pause/resume |
| `scripts/check-live.sh` | Live stream via `fake-mirakurun`, loop PTS epoch jumps, channel switching |
| `scripts/check-guide.sh` | Programme guide window, band tabs, genre filter, IME search, tuning, frame time |
| `scripts/check-capture.sh` | Field-exact capture picker on file and live streams (PSNR check), save/copy |
| `scripts/check-image.sh` | BT.709 / SAR 4:3 colour and scaling PSNR against FFmpeg reference |
| `scripts/check-record.sh` | Live timeshift-buffer recording, stop, channel-change split, program-end auto-stop |
| `scripts/check-settings.sh` | Initial setup flow, connection probes, live UI font switching, shortcut conflict UI |
| `scripts/check-library.sh` | Local/EPGStation/KonomiTV series grouping, filters, virtualized thumbnails |
| `scripts/check-filters.sh` | Native `delogo` filter PSNR on playback/captures and per-frame budget meter |
| `scripts/check-plugins.sh` | Dev mode, folder install, schema settings form, panel/overlay, shortcuts, GitHub release install/update |
| `scripts/check-plugin-dev.sh` | `marin-plugin dev` hot-reload loop into `plugins-dev/` |

## Output Rule

- Always leave output directories under `target/` (the default `target/shell-evidence*` or a custom `target/...` / `/tmp/...` path).
- **Never commit logs or screenshots produced by check scripts into `docs/`.**
