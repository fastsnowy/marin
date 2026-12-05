# marin: first slice

Goal: a Mirakurun viewer for macOS and Windows that can also capture anime frames straight from the TS. The full design is in the design artifact (roadmap P0 to P6). This slice proves the riskiest parts on macOS: GPUI video playback, audio sync, frame-exact capture, and the colour pipeline. Everything is checked against a generated TS (`scripts/make-fixture.sh`) and a fake Mirakurun, so it runs without a tuner.

## Done when

1. `marin` plays `fixtures/sample.ts`, or a stream from the fake Mirakurun, in a GPUI window with deinterlaced 59.94p video and audio. A/V offset stays within ±40 ms over 60 s, measured from the player's own log.
2. Pressing C opens a frame picker around the shown frame. Stepping left and right moves one frame. Saving writes a 1920x1080 PNG whose burned-in testsrc counter matches the selected frame.
3. The BT.709 limited-range conversion and the 1440 to 1920 resize match an FFmpeg reference at PSNR ≥ 45 dB.
4. A TS packet index maps PTS to byte offset and broadcast time (TOT), and seeking back inside the disk buffer works.

Windows is out of reach on this machine. The image path that Windows will use is built and measured on macOS as a proxy, and the gap is stated.

## Units

| id | crate(s) | builds | check |
| --- | --- | --- | --- |
| W-player | marin-media, marin-app | decode thread, bwdif, cpal audio, audio-clock sync, GPUI player view | screenshot of frames advancing; A/V offset log |
| W-ts | marin-ts, marin-buffer | TS packets, PAT/PMT, PES PTS, TOT, disk ring buffer with index | unit tests on the fixture with injected TOT |
| W-image | marin-image | BT.709 YUV to RGB, crop, Lanczos, PNG with iTXt metadata | PSNR against FFmpeg's own conversion |
| W-source | marin-source, tools/fake-mirakurun | Mirakurun client (services, programs, stream) and a fake server | client tests against the fake server |
| integrate | marin-capture, marin-app | capture picker joining player + image + index, channel list from source | done-when 1 to 4 on the real binary |

W-player, W-ts, W-image and W-source touch disjoint crates and run in parallel. Each worker adds dependencies only in its own crate's `Cargo.toml`. `Cargo.lock` is regenerated at merge.

## Slice 2: programme guide

`marin-guide` holds the TV services and their programmes in memory, from one `GET /api/programs` and then `/api/events/stream`. Playback starts as soon as the services arrive. The player shows now/next for the tuned service, and the channel list shows what is on air. G opens the guide: one band (GR/BS/CS) at a time, services as columns, 3 px per minute, a now line, genre colours, アニメのみ強調, search with /. Clicking a programme on air tunes it.

Checks: `cargo test -p marin-guide` on generated schedules, and `scripts/check-guide.sh` driving the release binary against the fake. Real-server numbers are in `docs/decisions.tsv`; real data and screenshots stay out of the repo.

Later slices: しょぼいカレンダー metadata, Eagle sink, WASM plugin host (wasmtime component model), lgd delogo, Windows.
