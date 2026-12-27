//! Capturing a chosen video track of fixtures/tracks.ts (scripts/make-tracks-fixture.sh): PID 0x100
//! is testsrc at 1440x1080, PID 0x101 smptebars at 720x480.

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use marin_buffer::{RingBuffer, Writer};
use marin_capture::{
    Screen, Target, decode_frame, decode_frame_with_video, decode_keyframe_preview,
    decode_keyframe_preview_reader_with_video, decode_keyframe_preview_with_video, extract_caption_at_with_video,
    open_preview_session_cancelable_with_tracks, open_preview_session_immediate_with_tracks,
    open_target_preview_with_tracks,
};
use marin_core::{Pts90k, VideoFrame};
use marin_ts::{PACKET_LEN, Pid};

const MAIN: Pid = Pid::new(0x100);
const SUB: Pid = Pid::new(0x101);

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tracks.ts")
}

fn buffer(name: &str) -> (Writer, RingBuffer, u64) {
    let ts = std::fs::read(fixture()).expect("fixtures/tracks.ts missing; run scripts/make-tracks-fixture.sh");
    let path = std::env::temp_dir().join(format!("marin-capture-video-{}-{name}", std::process::id()));
    let packets = NonZeroU64::new((ts.len() / PACKET_LEN + 1) as u64).unwrap();
    let (mut w, buf) = marin_buffer::create(&path, packets).unwrap();
    ts.chunks(50_000).for_each(|c| w.append(c).unwrap());
    (w, buf, ts.len() as u64)
}

/// Field `n` of the video on `pid`, counted from its first picture.
fn target(buf: &RingBuffer, pid: Pid, read_before: u64, n: i64) -> Target {
    let first: Pts90k = buf.with_index(|i| i.frames_for_pid(Some(pid)).next().unwrap().pts);
    Target { pts: first.add_ticks(n / 2 * 3003 + n % 2 * 1502), read_before }
}

/// The frame's planes without stride padding, as ffmpeg writes yuv420p.
fn packed(f: &VideoFrame) -> Vec<u8> {
    let (w, h) = (f.width as usize, f.height as usize);
    [(w, h), (w / 2, h / 2), (w / 2, h / 2)]
        .into_iter()
        .zip(&f.planes)
        .flat_map(|((w, h), plane)| (0..h).flat_map(move |y| &plane.data[y * plane.stride..][..w]))
        .copied()
        .collect()
}

/// ffmpeg's bwdif output `n` of video stream `stream`.
fn reference(stream: usize, n: i64) -> Vec<u8> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(fixture())
        .args(["-map", &format!("0:v:{stream}"), "-vf"])
        .arg(format!("bwdif=mode=send_field:parity=auto:deint=all,select=eq(n\\,{n})"))
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
        .output()
        .expect("ffmpeg must be on PATH");
    assert!(out.status.success(), "ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

#[test]
fn each_video_pid_decodes_its_own_pictures_exactly() {
    let (_w, buf, len) = buffer("frame");
    for (stream, pid, size) in [(0, MAIN, (1440, 1080)), (1, SUB, (720, 480))] {
        for n in [60, 61] {
            let frame = decode_frame_with_video(&buf, target(&buf, pid, len, n), Some(pid), None).unwrap();
            assert_eq!((frame.width, frame.height), size);
            assert!(packed(&frame) == reference(stream, n), "PID {pid:?} field {n} differs from ffmpeg");
        }
    }
    let main = decode_frame(&buf, target(&buf, MAIN, len, 60)).unwrap();
    assert_eq!((main.width, main.height), (1440, 1080), "the first video is the default");
}

#[test]
fn previews_of_the_second_video_hold_its_pictures_and_the_captions() {
    let (_w, buf, len) = buffer("preview");
    let at = target(&buf, SUB, len, 60);
    let window = Duration::from_millis(500);
    let session = open_preview_session_cancelable_with_tracks(&buf, at, window, Arc::default(), Some(SUB), None, 0, None).unwrap();
    assert_eq!(session.frames[session.selected].pts, at.pts);
    assert!(session.frames.len() >= 58, "{} frames", session.frames.len());
    assert!(session.frames.iter().all(|f| (f.width, f.height) == (360, 240)));
    let text = |s: Option<&Screen>| s.map(Screen::text).unwrap_or_default();
    assert!(text(session.caption_at(session.selected)).contains("字幕テスト"));
    // The session's own bound finds the frame again at full size.
    let again = Target { read_before: session.read_before(), ..at };
    let full = decode_frame_with_video(&buf, again, Some(SUB), None).unwrap();
    assert_eq!((full.pts, full.width, full.height), (at.pts, 720, 480));

    let one = open_target_preview_with_tracks(&buf, at, Arc::default(), Some(SUB), None, 0, None).unwrap();
    assert_eq!((one.frames[0].width, one.frames[0].height), (360, 240));
    assert!(text(one.caption_at(0)).contains("字幕テスト"));
}

#[test]
fn immediate_previews_and_keyframes_are_of_the_picked_video() {
    let (_w, buf, len) = buffer("immediate");
    let at = target(&buf, SUB, len, 60);
    let window = Duration::from_millis(500);
    let session = open_preview_session_immediate_with_tracks(&buf, at, window, Arc::default(), Some(SUB), None, 0, None).unwrap();
    assert_eq!(session.frames[session.selected].pts, at.pts);
    assert!(session.frames.iter().all(|f| (f.width, f.height) == (360, 240)));

    let key = buf.with_index(|i| *i.frames_for_pid(Some(SUB)).filter(|f| f.keyframe).nth(3).unwrap());
    let sub = decode_keyframe_preview_with_video(&buf, key.offset, Some(SUB), Arc::default()).unwrap();
    assert_eq!((sub.pts, sub.width, sub.height), (key.pts, 360, 240));
    let read = decode_keyframe_preview_reader_with_video(std::fs::File::open(fixture()).unwrap(), Some(SUB), Arc::default()).unwrap();
    assert_eq!((read.width, read.height), (360, 240));
    let main = decode_keyframe_preview(&buf, 0, Arc::default()).unwrap();
    assert_eq!((main.width, main.height), (720, 540), "the first video is the default");
}

#[test]
fn a_caption_is_found_from_every_frame_of_the_picked_video() {
    let (_w, buf, _) = buffer("caption");
    let frames: Vec<_> = buf.with_index(|i| i.frames_for_pid(Some(SUB)).copied().collect());
    for f in &frames[60..75] {
        // Only this picture and what came before it, as a jump in the capture window aims.
        let at = Target { pts: f.pts, read_before: f.offset + 1 };
        let caption = extract_caption_at_with_video(&buf, at, Some(SUB), None, 0);
        assert!(caption.is_some_and(|s| s.text().contains("字幕テスト")), "{f:?}");
    }
}

#[test]
fn a_video_pid_the_stream_does_not_have_captures_the_first_video() {
    let (_w, buf, len) = buffer("missing");
    let at = target(&buf, MAIN, len, 60);
    let frame = decode_frame_with_video(&buf, at, Some(Pid::new(0x1AA)), None).unwrap();
    assert_eq!((frame.width, frame.height), (1440, 1080));
}
