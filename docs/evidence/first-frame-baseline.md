# Time to first frame

Timings only, no broadcast content. Every number is milliseconds, median of n tunes with the
range in brackets. Measured with `scripts/measure-startup.sh http://whatmoon:40772 <runs> <dir>
3273601024 400141` against the real Mirakurun 4.3.0, release build on the Apple M2 the user
watches on (8 cores, load average 4-7 from other work during the runs). Each run launches marin on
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
