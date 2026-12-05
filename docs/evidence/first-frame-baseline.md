# Time to first frame

Timings only, no broadcast content. Every number is milliseconds, median of n tunes with the
range in brackets. Measured with `scripts/measure-startup.sh http://mirakurun:40772 <runs> <dir>
3273601024 400141` against the real Mirakurun 4.3.0, release build on an Apple M2 (8 cores;
load average 3-12 from other work during the runs, which ran one stream at a time). Each run launches marin on
the service (launch), waits for the first frame, presses Down once (switch), and waits for the
next first frame. GR is ＮＨＫ総合１ and its switch goes to ＮＨＫ総合２ on the same multiplex, so
the tuner is already running. BS is ＢＳ日テレ and its switch goes to ＢＳ朝日１ on another
transponder.

The marks are the `startup:` lines marin logs once per tune, in ms since that tune started.

## Baseline (31d1a8b plus the timing marks)

4 runs; the Down key was lost to another window in 2 of them, so 3 switches each.

| phase | GR launch (n=4) | BS launch (n=4) | GR switch (n=3) | BS switch (n=3) |
|---|---|---|---|---|
| tuner: tune start -> first bytes | 1589 (1528-1624) | 1869 (1753-1918) | 397 (384-693) | 1155 (1116-1161) |
| open: first bytes -> opened | 42 (38-69) | 39 (13-45) | 50 (41-52) | 44 (39-50) |
| probe: opened -> stream info | 3174 (3148-3458) | 3127 (3086-3291) | 3353 (3006-3476) | 2940 (2885-3017) |
| stream info -> first keyframe | 107 (102-115) | 104 (91-112) | 36 (35-39) | 38 (38-43) |
| first keyframe -> first deinterlaced | 9 (8-11) | 9 (7-10) | 16 (14-20) | 16 (15-18) |
| first deinterlaced -> clock started | 27 (20-40) | 21 (9-32) | 25 (14-27) | 17 (9-23) |
| clock started -> first shown | 625 (460-662) | 559 (524-767) | 598 (458-674) | 525 (274-663) |
| **first bytes -> first shown** | **4012 (3966-4112)** | **3949 (3779-4033)** | **4040 (3740-4154)** | **3652 (3334-3668)** |
| old player teardown before tune start | 0 | 0 | 23 (17-63) | 30 (8-45) |

### Where the 3.7-4.1 s goes

- **Probe, 2.9-3.5 s (about 80%).** `avformat_find_stream_info` runs with the default probesize
  (5 MB) and analyzeduration (5 s) and reads 6.0-7.5 MB before it returns. It never finishes
  early: each ISDB service carries 4-8 DSM-CC data streams (stream type 0x0D), and FFmpeg logs
  `Could not find codec parameters for stream N (Unknown: none ([13][0][0][0] / 0x000D)):
  unknown codec` for every one of them at the end. A stream with no codec counts as unprobed, so
  the probe reads until the size limit. The bytes arrive at the broadcast rate (6.5 MB in 3.1 s is
  about 17 Mbit/s), so the probe time is the time the tuner takes to deliver 5 MB of payload.
- **Clock start to first frame, 0.27-0.77 s.** The clock starts at the PTS of the first audio
  sample decoded, and the first picture is the first keyframe, whose PTS is 300-730 ms later
  (video is muxed 135-440 ms ahead of audio, and then the first keyframe is up to a GOP later).
  The frame waits for the clock to reach it. The per-tune PTS gap matches the wait: keyframe minus
  first audio PTS 303-728 ms against clock-to-shown 274-767 ms.
- **Ruled out.** Opening the container (13-69 ms, 130-180 KB, until the PMT), decoding and
  deinterlacing the first keyframe (7-20 ms), the audio preroll (9-40 ms from the first frame to
  the clock start), and the buffer reader's PAT/PMT prefix (a tune reads from offset 0, so there
  is no prefix). Stream info to first keyframe is 91-115 ms on launch and 35-43 ms on a switch:
  opening the audio device and decoders, plus the demux thread start. The old player's teardown
  on a switch is 8-63 ms.

## After (8f0c0eb)

3 runs. Two changes moved the number; each was measured 3 times on the real server before the
next one went in.

1. **81f9e42, no stream probe.** The player opens the container, reads the PMT, and starts:
   no `avformat_find_stream_info`, and `max_probe_packets = 0` so streams the PMT leaves without
   a codec (ARIB captions, data carousels) are not probed from their packets. The second part
   matters as much as the first: with only the first, the probe moved into `av_read_frame`, which
   holds every packet behind the first packet of an unprobed stream until 5 MB have queued. The
   reader kept pace with the socket the whole time (logged per 250 ms), so the 3 s stall was
   that hold and not the network. First bytes to first frame: GR launch 1590 (1277-2266), BS
   launch 1414 (911-1439), GR switch 1285 (1003-1400), BS switch 1009 (826-1014).
2. **8f0c0eb, first frame shown at once.** The first decoded frame goes up as soon as the UI asks
   for it and holds until the clock reaches the next one. Pictures start to move at the same time
   as before (`first_due`).

| phase | GR launch | BS launch | GR switch | BS switch |
|---|---|---|---|---|
| tuner: tune start -> first bytes | 1589 (1528-1624) → 1642 (519-2658), +53 | 1869 (1753-1918) → 1811 (1741-2747), -58 | 397 (384-693) → 401 (361-403), +4 | 1155 (1116-1161) → 1094 (1093-1156), -61 |
| open: first bytes -> opened | 42 (38-69) → 58 (40-61), +16 | 39 (13-45) → 42 (39-44), +3 | 50 (41-52) → 48 (43-62), -2 | 44 (39-50) → 42 (42-53), -2 |
| probe: opened -> stream info | 3174 (3148-3458) → 0, -3174 | 3127 (3086-3291) → 0, -3127 | 3353 (3006-3476) → 0, -3353 | 2940 (2885-3017) → 0, -2940 |
| stream info (after: opened) -> first keyframe | 107 (102-115) → 352 (249-360), +245 | 104 (91-112) → 266 (89-362), +162 | 36 (35-39) → 138 (21-500), +102 | 38 (38-43) → 255 (239-408), +217 |
| first keyframe -> first deinterlaced | 9 (8-11) → 74 (71-86), +65 | 9 (7-10) → 83 (10-86), +74 | 16 (14-20) → 61 (17-72), +45 | 16 (15-18) → 103 (54-124), +87 |
| first deinterlaced -> first shown | 655 (493-684) → 6 (4-14), -649 | 580 (543-790) → 11 (10-12), -569 | 625 (472-699) → 5 (5-10), -620 | 542 (297-672) → 13 (6-18), -529 |
| **first bytes -> first shown** | **4012 (3966-4112) → 490 (387-498), -3522** | **3949 (3779-4033) → 407 (223-424), -3542** | **4040 (3740-4154) → 282 (135-565), -3758** | **3652 (3334-3668) → 450 (390-517), -3202** |
| first bytes -> pictures move (`first_due`) | 4012 → 1273 (1108-1331), -2739 | 3949 → 1107 (556-1141), -2842 | 4040 → 916 (619-1482), -3124 | 3652 → 1063 (1040-1267), -2589 |
| old player teardown before tune start | 0 → 0 | 0 → 0 | 23 (17-63) → 34 (23-103), +11 | 30 (8-45) → 59 (42-60), +29 |

Before 8f0c0eb the first frame shown was also the first one due, so the baseline's
`first_due` is its `first_shown`.

### What bounds the new number

- **Waiting for a keyframe, 89-500 ms.** Decoding can start only at an I-picture. The baseline
  found one already inside its 5 MB probe buffer; now the player waits for the next one to
  arrive, up to a GOP (0.5 s) later. The phases that grew (+102 to +245 ms) are this wait.
- **Decoder and deinterlacer lookahead, 54-124 ms.** The MPEG-2 decoder releases an I-picture when
  the next picture arrives, and bwdif needs the next field, so two or three pictures have to come
  off the wire at 33 ms each.
- **Container open, 39-62 ms**, until the first PMT (sent every 100 ms).
- **Pictures move 0.3-0.9 s after the first frame.** The clock starts at the first audio sample,
  whose PTS is that far before the keyframe. Starting the clock at the keyframe instead would
  drop that audio, and that audio is what keeps playback from running dry: in steady state the
  audio queue never fell below 522 ms on GR (2 runs of 30 s), against a worst delivery deficit
  of 398 ms of stream measured on the same service over 60 s (`longest gap` 125 ms). So it
  stays.
- **Not changed: the tuner** (tune start to first bytes, 0.36-2.75 s), and the channel switch
  teardown (23-103 ms). Opening the new stream before closing the old one would save at most the
  teardown and needs a second free tuner, so it was not done.

### Tradeoff: less data buffered ahead

The baseline played about 3 s behind the newest data, because the probe's 5 MB sat in the buffer
ahead of the player. Now the margin is the audio queue, which in 30 s runs never fell below 522-704 ms on GR on the
real server (baseline 821-832 ms) and 64-213 ms on the fake, whose fixture muxes audio and video
closely. Dropped frames were the same on GR (1-2 per 30 s after the first 3 s, baseline 0-3).
On the fake, with load average about 30 from other builds, they rose from 4-11 to 8-39 per 30 s
(3 alternating runs per side); check-live.sh and check-player.sh still pass.
Live capture used that slack to decode the second after the frame on screen, so a8afeb7 makes a
live capture session wait for that second to arrive (at most 2 s).
