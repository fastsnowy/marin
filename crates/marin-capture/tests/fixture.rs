//! Capture against fixtures/sample.ts (scripts/make-fixture.sh), with the ffmpeg CLI as the
//! reference for which picture a field index is.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use marin_buffer::{RingBuffer, Writer};
use marin_capture::{
    Error, Format, Meta, NameTemplate, SaveOptions, Session, Target, decode_frame,
    decode_keyframe_preview, decode_keyframe_preview_reader, encode_with_caption, file_name, open_preview_session, open_preview_session_immediate,
    open_session, open_target_preview_with_caption, save, save_with,
};
use marin_core::{Pts90k, VideoFrame};
use marin_ts::PACKET_LEN;

const WINDOW: Duration = Duration::from_secs(1);

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts")
}

fn fixture() -> Vec<u8> {
    std::fs::read(fixture_path()).unwrap_or_else(|e| {
        panic!(
            "{}: {e}. Run scripts/make-fixture.sh first.",
            fixture_path().display()
        )
    })
}

/// A buffer holding `copies` back-to-back copies of the fixture, as the looping fake Mirakurun
/// sends it. The writer stays alive with the buffer.
fn buffer(name: &str, copies: usize) -> (Writer, RingBuffer, u64) {
    buffer_of(name, &fixture(), copies)
}

fn buffer_of(name: &str, ts: &[u8], copies: usize) -> (Writer, RingBuffer, u64) {
    let path = std::env::temp_dir().join(format!("marin-capture-{}-{name}", std::process::id()));
    let packets = (ts.len() * copies / PACKET_LEN + 1) as u64;
    let (mut w, buf) = marin_buffer::create(&path, NonZeroU64::new(packets).unwrap()).unwrap();
    for _ in 0..copies {
        ts.chunks(50_000).for_each(|c| w.append(c).unwrap());
    }
    (w, buf, ts.len() as u64)
}

/// PTS of the first picture, which ffmpeg numbers frame 0.
fn first_pts(buf: &RingBuffer) -> Pts90k {
    buf.with_index(|idx| idx.frames().next().unwrap().pts)
}

/// PTS of field `n` counted from the first picture: two fields per 3003-tick frame, the second
/// half a frame (1501.5 ticks, rounded up) after the first.
fn field_pts(pts0: Pts90k, n: i64) -> Pts90k {
    pts0.add_ticks(n / 2 * 3003 + n % 2 * 1502)
}

/// ffmpeg's bwdif output `n` with `then` appended to the filter chain, as raw bytes.
fn ffmpeg_field(n: i64, then: &str, pix_fmt: &str) -> Vec<u8> {
    let vf = format!("bwdif=mode=send_field:parity=auto:deint=all,select=eq(n\\,{n}){then}");
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(fixture_path())
        .args([
            "-vf",
            &vf,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            pix_fmt,
            "-",
        ])
        .output()
        .expect("ffmpeg must be on PATH");
    assert!(
        out.status.success(),
        "ffmpeg: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// The reference scale of scripts/check-image.sh, with the stream's left chroma siting.
const REFERENCE_1920: &str = ",scale=1920:1080:flags=lanczos+accurate_rnd+full_chroma_int:in_color_matrix=bt709:in_range=tv:out_range=pc:in_h_chr_pos=0:in_v_chr_pos=128,format=rgb24";

/// The frame's planes without stride padding, as ffmpeg writes yuv420p.
fn packed_yuv(f: &VideoFrame) -> Vec<u8> {
    let (w, h) = (f.width as usize, f.height as usize);
    let mut out = Vec::new();
    for (i, plane) in f.planes.iter().enumerate() {
        let (pw, ph) = if i == 0 { (w, h) } else { (w / 2, h / 2) };
        for row in 0..ph {
            out.extend_from_slice(&plane.data[row * plane.stride..][..pw]);
        }
    }
    out
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let se: f64 = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| (x as f64 - y as f64).powi(2))
        .sum();
    let mse = se / a.len() as f64;
    if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0f64 * 255.0 / mse).log10()
    }
}

fn session_at(buf: &RingBuffer, pts: Pts90k, read_before: u64) -> Session {
    open_session(buf, Target { pts, read_before }, WINDOW).unwrap()
}

fn assert_field_steps(s: &Session) {
    for pair in s.frames.windows(2) {
        let step = pair[1].pts.since(pair[0].pts);
        assert!(
            step == 1501 || step == 1502,
            "step of {step} ticks between fields"
        );
    }
}

#[test]
fn a_session_holds_the_target_field_and_a_window_either_side() {
    let (_w, buf, len) = buffer("window", 1);
    let pts0 = first_pts(&buf);
    for n in [300, 301] {
        let target = field_pts(pts0, n);
        let s = session_at(&buf, target, len);
        assert_eq!(s.frames[s.selected].pts, target);
        assert_field_steps(&s);
        assert!(
            target.since(s.frames[0].pts) >= 90_000,
            "starts a window before the target"
        );
        assert!(
            s.frames.last().unwrap().pts.since(target) >= 90_000 - 1502,
            "ends a window after it"
        );
        assert_eq!(s.step_by_time(s.selected, 90_000), s.selected + 60);
        assert_eq!(s.step_by_time(s.selected, -90_000), s.selected - 60);
    }
}

#[test]
fn session_fields_are_ffmpegs_bwdif_fields_for_their_pts() {
    let (_w, buf, len) = buffer("ffmpeg", 1);
    let pts0 = first_pts(&buf);
    let n = 301;
    let s = session_at(&buf, field_pts(pts0, n), len);
    for (i, k) in [
        (s.selected, n),
        (s.selected + 1, n + 1),
        (s.selected - 1, n - 1),
    ] {
        let ours = packed_yuv(&s.frames[i]);
        let theirs = ffmpeg_field(k, "", "yuv420p");
        assert!(
            ours == theirs,
            "field {k}: PSNR {:.1} dB, not identical",
            psnr(&ours, &theirs)
        );
    }
}

#[test]
fn saving_writes_ffmpegs_1920_render_of_the_field_with_its_metadata() {
    let (_w, buf, len) = buffer("save", 1);
    let pts0 = first_pts(&buf);
    let n = 301;
    let target = field_pts(pts0, n);
    let s = session_at(&buf, target, len);
    let dir = std::env::temp_dir().join(format!("marin-capture-out-{}", std::process::id()));
    let meta = Meta {
        service: Some("マリンテレビ".into()),
        source: "fixtures/sample.ts".into(),
        ..Meta::default()
    };
    let saved = save(&s.frames[s.selected], &meta, &dir).unwrap();
    assert!(saved.path.starts_with(dir.join("マリンテレビ")));
    assert!(
        saved
            .path
            .to_string_lossy()
            .ends_with(&format!("_{}.png", target.ticks() / 90))
    );

    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(&saved.path).unwrap(),
    ));
    let mut reader = decoder.read_info().unwrap();
    let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut rgb).unwrap();
    let info = reader.info();
    assert_eq!((info.width, info.height), (1920, 1080));
    let json = info
        .utf8_text
        .iter()
        .find(|t| t.keyword == "marin")
        .unwrap()
        .get_text()
        .unwrap();
    let meta: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(meta["pts90k"], target.ticks());
    assert_eq!(meta["service"], "マリンテレビ");

    let expected = psnr(&rgb, &ffmpeg_field(n, REFERENCE_1920, "rgb24"));
    let previous = psnr(&rgb, &ffmpeg_field(n - 1, REFERENCE_1920, "rgb24"));
    let next = psnr(&rgb, &ffmpeg_field(n + 1, REFERENCE_1920, "rgb24"));
    eprintln!(
        "PSNR vs field {n}: {expected:.1} dB, vs {}: {previous:.1} dB, vs {}: {next:.1} dB",
        n - 1,
        n + 1
    );
    assert!(expected >= 45.0);
    assert!(previous < expected - 3.0 && next < expected - 3.0);

    let jpeg = save_with(
        &s.frames[s.selected],
        &saved.meta,
        &dir,
        &SaveOptions {
            format: Format::Jpeg,
            ..SaveOptions::default()
        },
    )
    .unwrap();
    assert_eq!(jpeg.path.extension().unwrap(), "jpg");
    let bytes = std::fs::read(&jpeg.path).unwrap();
    assert_eq!(bytes[..3], [0xFF, 0xD8, 0xFF]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The fake Mirakurun loops the file, so every PTS is in the buffer once per lap. The frame on
/// screen was read before the player's read position; the occurrence nearest before it is meant,
/// even when that position has already crossed into the next lap.
#[test]
fn a_looping_source_resolves_the_occurrence_before_the_read_position() {
    let (_w, buf, len) = buffer("loop", 2);
    let pts0 = first_pts(&buf);
    let last = buf.with_index(|idx| {
        idx.frames()
            .filter(|f| f.offset < len)
            .map(|f| f.pts)
            .max_by_key(|p| p.since(pts0))
            .unwrap()
    });

    // The last field of lap one, while the player reads lap two.
    let target = last.add_ticks(1502);
    let s = session_at(&buf, target, len + 200_000);
    assert_eq!(s.frames[s.selected].pts, target);
    assert_eq!(
        s.selected,
        s.frames.len() - 1,
        "lap two is not part of the session"
    );
    assert_field_steps(&s);

    // A field early in lap two: the session does not reach back into lap one.
    let target = field_pts(pts0, 20);
    let s = session_at(&buf, target, 2 * len);
    assert_eq!(s.frames[s.selected].pts, target);
    assert_eq!(s.frames[0].pts, pts0);
    assert_field_steps(&s);
}

#[test]
fn a_pts_that_is_not_in_the_buffer_is_an_error() {
    let (_w, buf, len) = buffer("missing", 1);
    let target = first_pts(&buf).add_ticks(-90_000);
    assert!(matches!(
        open_session(
            &buf,
            Target {
                pts: target,
                read_before: len
            },
            WINDOW
        ),
        Err(Error::NotInBuffer(_))
    ));
}

#[test]
fn a_stream_with_a_tot_dates_the_field_and_names_the_file_by_it() {
    let raw = fixture();
    let pts0 = first_pts(&buffer("tot-plain", 1).1);
    let start: jiff::Timestamp = "2026-12-05T21:00:00+09:00".parse().unwrap();
    let ts = marin_ts::fixture::inject_tot(&raw, pts0, start).unwrap();
    let (_w, buf, len) = buffer_of("tot", &ts, 1);

    let target = field_pts(pts0, 301);
    let s = session_at(&buf, target, len);
    let time = s.broadcast_time(s.selected).unwrap();
    let expected = start + jiff::SignedDuration::from_nanos(target.since(pts0) * 100_000 / 9);
    let error_ms = time.duration_since(expected).as_secs_f64() * 1000.0;
    assert!(
        error_ms.abs() < 3.0,
        "broadcast time {time} is {error_ms:.2} ms off"
    );

    let meta = Meta {
        service: Some("マリンテレビ".into()),
        broadcast_time: Some(time),
        ..Meta::default()
    };
    let name = file_name(
        &meta,
        target,
        jiff::Timestamp::UNIX_EPOCH,
        marin_capture::Format::Png,
        &NameTemplate::default(),
    );
    let want = format!("マリンテレビ_20261205_210005_{}.png", target.ticks() / 90);
    assert_eq!(name.file_name().unwrap().to_str().unwrap(), want);
}

#[test]
fn encoding_in_memory_gives_the_bytes_and_name_a_save_writes() {
    let (_w, buf, len) = buffer("encode", 1);
    let target = field_pts(first_pts(&buf), 301);
    let frame = session_at(&buf, target, len).frames.into_iter().find(|f| f.pts == target).unwrap();
    let meta = Meta {
        service: Some("マリンテレビ".into()),
        broadcast_time: Some("2026-12-05T21:00:00+09:00".parse().unwrap()),
        ..Meta::default()
    };
    let options = SaveOptions { format: Format::Jpeg, ..SaveOptions::default() };
    let dir = std::env::temp_dir().join(format!("marin-capture-encode-{}", std::process::id()));
    let saved = save_with(&frame, &meta, &dir, &options).unwrap();
    let encoded = encode_with_caption(&frame, &meta, &options, None, None).unwrap();
    let (pixels, json) = split_jpeg_comment(&encoded.data);
    let (saved_pixels, saved_json) = split_jpeg_comment(&std::fs::read(&saved.path).unwrap());
    assert!(pixels == saved_pixels, "the same JPEG as the saved file, apart from its capture time");
    for json in [json, saved_json] {
        assert_eq!(json["broadcast_time"], "2026-12-05T21:00:00.000+09:00");
        assert_eq!(json["service"], "マリンテレビ");
    }
    assert_eq!(encoded.name, saved.path.file_name().unwrap().to_string_lossy());
    assert_eq!((encoded.width, encoded.height), (1920, 1080));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A JPEG without its COM segment, and the segment parsed as JSON.
fn split_jpeg_comment(bytes: &[u8]) -> (Vec<u8>, serde_json::Value) {
    let mut at = 2;
    while bytes[at + 1] != 0xFE {
        at += 2 + u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
    }
    let end = at + 2 + u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
    let json = serde_json::from_slice(&bytes[at + 4..end]).unwrap();
    ([&bytes[..at], &bytes[end..]].concat(), json)
}

fn plane_bytes(f: &VideoFrame) -> usize {
    f.planes.iter().map(|p| p.data.len()).sum()
}

#[test]
fn preview_session_matches_full_session_metadata_at_quarter_byte_size() {
    let raw = fixture();
    let pts0 = first_pts(&buffer("preview-plain", 1).1);
    let start: jiff::Timestamp = "2026-12-05T21:00:00+09:00".parse().unwrap();
    let ts = marin_ts::fixture::inject_tot(&raw, pts0, start).unwrap();
    let (_w, buf, len) = buffer_of("preview", &ts, 1);

    let target = Target {
        pts: field_pts(pts0, 301),
        read_before: len,
    };
    let full = open_session(&buf, target, WINDOW).unwrap();
    let preview = open_preview_session(&buf, target, WINDOW).unwrap();

    assert_eq!(preview.frames.len(), full.frames.len());
    assert_eq!(preview.selected, full.selected);
    assert_eq!(
        preview.broadcast_time(preview.selected),
        full.broadcast_time(full.selected)
    );
    assert_eq!(preview.broadcast_time(0), full.broadcast_time(0));
    assert_eq!(
        preview.broadcast_time(preview.frames.len() - 1),
        full.broadcast_time(full.frames.len() - 1)
    );

    let mut full_bytes = 0usize;
    let mut preview_bytes = 0usize;
    for (p, f) in preview.frames.iter().zip(&full.frames) {
        assert_eq!(p.pts, f.pts);
        assert_eq!(p.sar, f.sar);
        assert_eq!(p.color, f.color);
        assert_eq!(p.width, (f.width / 2) & !1);
        assert_eq!(p.height, (f.height / 2) & !1);
        assert_eq!(p.width % 2, 0);
        assert_eq!(p.height % 2, 0);
        full_bytes += packed_yuv(f).len();
        preview_bytes += plane_bytes(p);
    }
    assert_eq!(preview_bytes * 4, full_bytes);
}

#[test]
fn decode_frame_is_byte_for_byte_identical_to_open_session() {
    let (_w, buf, len) = buffer("decode-frame", 1);
    let pts0 = first_pts(&buf);
    let target = Target {
        pts: field_pts(pts0, 301),
        read_before: len,
    };
    let full = open_session(&buf, target, WINDOW).unwrap();
    let preview = open_preview_session(&buf, target, WINDOW).unwrap();

    // Check selected, neighbours, and frames across the session (including after the original
    // target PTS). Index 0 sits on open_session's own start keyframe (no prior bwdif frame),
    // whereas decode_frame steps back one GOP when on a keyframe boundary for full bwdif context.
    for idx in [
        2,
        full.selected - 1,
        full.selected,
        full.selected + 1,
        full.frames.len() - 1,
    ] {
        let expected = &full.frames[idx];
        let decoded = decode_frame(
            &buf,
            Target {
                pts: expected.pts,
                read_before: preview.read_before(),
            },
        )
        .unwrap();
        assert!(
            decoded == *expected,
            "frame index {idx} must be byte-for-byte identical"
        );
    }
}

#[test]
fn open_preview_session_immediate_does_not_sleep_at_live_edge_and_supports_cancel() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    let (_w, buf, len) = buffer("immediate-seek", 1);
    let last_frame = buf.with_index(|idx| *idx.frames().next_back().unwrap());
    let target = Target {
        pts: last_frame.pts,
        read_before: len,
    };

    // With a 3 s window, `open_preview_session` would sleep up to 6 s in `wait_for_window`
    // before decoding even starts. `open_preview_session_immediate` must decode what is already
    // buffered right away (debug bwdif decode under parallel CI load can take ~2-3 s, still
    // well below the 6 s sleep floor).
    let started = Instant::now();
    let session = open_preview_session_immediate(
        &buf,
        target,
        Duration::from_secs(3),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("immediate session near live edge should succeed");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "immediate session waited too long at live edge: {:?}",
        started.elapsed()
    );
    assert!(!session.frames.is_empty());
    assert!(
        session.frames[session.selected]
            .pts
            .since(target.pts)
            .abs()
            <= 9000,
        "selected frame should be at or immediately adjacent to target PTS"
    );

    // Pre-cancelled token aborts immediately with Error::Cancelled.
    let cancelled = open_preview_session_immediate(
        &buf,
        target,
        Duration::from_secs(1),
        Arc::new(AtomicBool::new(true)),
    );
    assert!(matches!(cancelled, Err(Error::Cancelled)));
}

#[test]
fn decode_keyframe_preview_returns_half_res_frame_for_keyframe_offset() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let (_w, buf, _) = buffer("keyframe-preview", 1);
    let kf = buf.with_index(|idx| *idx.frames().filter(|f| f.keyframe).nth(5).unwrap());
    let frame = decode_keyframe_preview(&buf, kf.offset, Arc::new(AtomicBool::new(false)))
        .expect("keyframe preview should decode");
    assert_eq!(frame.pts, kf.pts);
    assert_eq!((frame.width, frame.height), (720, 540));
    assert_eq!(frame.planes[0].data.len(), 720 * 540);
    assert_eq!(frame.planes[1].data.len(), 360 * 270);
    assert_eq!(frame.planes[2].data.len(), 360 * 270);

    let cancelled = decode_keyframe_preview(&buf, kf.offset, Arc::new(AtomicBool::new(true)));
    assert!(matches!(cancelled, Err(Error::Cancelled)));
}

#[test]
fn decode_keyframe_preview_reader_decodes_a_stream_from_a_reader() {
    use std::io::Cursor;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let (_w, buf, _) = buffer("keyframe-preview-reader", 1);
    let first = first_pts(&buf);
    let frame = decode_keyframe_preview_reader(Cursor::new(fixture()), Arc::new(AtomicBool::new(false))).expect("keyframe preview from a reader should decode");
    assert_eq!(frame.pts, first);
    assert_eq!((frame.width, frame.height), (720, 540));

    let cancelled = decode_keyframe_preview_reader(Cursor::new(fixture()), Arc::new(AtomicBool::new(true)));
    assert!(matches!(cancelled, Err(Error::Cancelled)));
}

#[test]
fn open_target_preview_returns_single_filtered_frame_fast_without_sleeping() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let (_w, buf, len) = buffer("target-preview", 1);
    let pts0 = first_pts(&buf);
    let target = Target {
        pts: field_pts(pts0, 301),
        read_before: len,
    };
    let full = open_preview_session(&buf, target, WINDOW).unwrap();
    let expected = &full.frames[full.selected];

    let one = open_target_preview_with_caption(
        &buf,
        target,
        Arc::new(AtomicBool::new(false)),
        None,
        0,
        None,
    )
    .unwrap();
    assert_eq!(one.frames.len(), 1);
    assert_eq!(one.selected, 0);
    assert_eq!(one.frames[0].pts, expected.pts);
    assert!(one.frames[0] == *expected, "single target preview matches preview session frame byte-for-byte");

    // Verify FrameFilter is invoked before downsampling.
    let filter_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = filter_calls.clone();
    let filter: marin_capture::FrameFilter = Arc::new(move |frame: &mut VideoFrame| {
        calls_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        frame.planes[0].data.fill(200);
    });
    let filtered_one = open_target_preview_with_caption(
        &buf,
        target,
        Arc::new(AtomicBool::new(false)),
        None,
        0,
        Some(&filter),
    )
    .unwrap();
    assert_eq!(filter_calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(
        filtered_one.frames[0].planes[0].data.iter().all(|&y| y == 200),
        "FrameFilter output must propagate into the downsampled target preview"
    );

    // Near live edge: never sleeps in wait_for_window.
    let last_frame = buf.with_index(|idx| *idx.frames().next_back().unwrap());
    let live_target = Target {
        pts: last_frame.pts,
        read_before: len,
    };
    let live_one = open_target_preview_with_caption(
        &buf,
        live_target,
        Arc::new(AtomicBool::new(false)),
        None,
        0,
        None,
    )
    .unwrap();
    assert_eq!(live_one.frames.len(), 1);
    assert!((live_one.frames[0].pts.since(live_target.pts)).abs() <= 9000);

    // Pre-cancelled token aborts immediately.
    let cancelled = open_target_preview_with_caption(
        &buf,
        target,
        Arc::new(AtomicBool::new(true)),
        None,
        0,
        None,
    );
    assert!(matches!(cancelled, Err(Error::Cancelled)));

    // Truncated slice where `StreamIndex` lists a PES header 0.5 s past the last decodable picture
    // (no picture payload, so FFmpeg decodes only up to `half_last.pts`, 45_000 ticks >
    // MAX_FRAME_TICKS earlier): must fail with Error::FrameMissing rather than returning a frame
    // 0.5 s away.
    let raw = fixture();
    let half_bytes = (raw.len() / 2 / 188) * 188;
    let (mut trunc_w, trunc_buf) = marin_buffer::create(
        &std::env::temp_dir().join(format!("marin-capture-trunc-{}", std::process::id())),
        std::num::NonZeroU64::new((raw.len() / 188 + 4) as u64).unwrap(),
    )
    .unwrap();
    trunc_w.append(&raw[..half_bytes]).unwrap();
    let (video_pid, half_last) = trunc_buf.with_index(|idx| {
        let last = *idx.frames().next_back().unwrap();
        // Copy PID bytes from the indexed packet in `raw`.
        let off = last.offset as usize;
        let pid = ((u16::from(raw[off + 1]) & 0x1F) << 8) | u16::from(raw[off + 2]);
        (pid, last)
    });
    let ghost_pts = half_last.pts.add_ticks(45_000);
    let p = ghost_pts.ticks();
    let mut ghost_pkt = [0u8; 188];
    ghost_pkt[0] = 0x47;
    ghost_pkt[1] = 0x40 | ((video_pid >> 8) as u8 & 0x1F);
    ghost_pkt[2] = (video_pid & 0xFF) as u8;
    ghost_pkt[3] = 0x10;
    ghost_pkt[4..18].copy_from_slice(&[
        0x00,
        0x00,
        0x01,
        0xE0,
        0x00,
        0x00,
        0x80,
        0x80,
        0x05,
        0x21 | (((p >> 30) as u8 & 0x07) << 1),
        ((p >> 22) & 0xFF) as u8,
        0x01 | (((p >> 15) as u8 & 0x7F) << 1),
        ((p >> 7) & 0xFF) as u8,
        0x01 | ((p as u8 & 0x7F) << 1),
    ]);
    trunc_w.append(&ghost_pkt).unwrap();
    let far_target = Target {
        pts: ghost_pts,
        read_before: trunc_buf.retained().end,
    };
    let far_res = open_target_preview_with_caption(
        &trunc_buf,
        far_target,
        Arc::new(AtomicBool::new(false)),
        None,
        0,
        None,
    );
    assert!(
        matches!(far_res, Err(Error::FrameMissing(_))),
        "expected FrameMissing when nearest decoded frame exceeds MAX_FRAME_TICKS, got {:?}",
        far_res.map(|s| s.frames[0].pts)
    );
}
