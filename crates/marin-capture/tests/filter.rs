//! A capture runs its frames through the player's frame filter, so what it shows and saves is
//! what playback showed. Uses fixtures/sample.ts (scripts/make-fixture.sh).

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use marin_capture::{FrameFilter, Target, decode_frame, decode_frame_with, open_preview_session_immediate_with_caption, open_preview_session_with_caption};
use marin_core::VideoFrame;
use marin_ts::PACKET_LEN;

const WINDOW: Duration = Duration::from_millis(500);

fn buffer(name: &str) -> (marin_buffer::Writer, marin_buffer::RingBuffer, u64) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
    let ts = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}. Run scripts/make-fixture.sh first.", path.display()));
    let file = std::env::temp_dir().join(format!("marin-capture-filter-{}-{name}", std::process::id()));
    let (mut w, buf) = marin_buffer::create(&file, NonZeroU64::new((ts.len() / PACKET_LEN + 1) as u64).unwrap()).unwrap();
    ts.chunks(50_000).for_each(|c| w.append(c).unwrap());
    (w, buf, ts.len() as u64)
}

/// Paints the whole luma plane grey: easy to see through the preview's downsampling.
fn grey() -> FrameFilter {
    Arc::new(|frame: &mut VideoFrame| frame.planes[0].data.fill(77))
}

fn target(buf: &marin_buffer::RingBuffer, len: u64) -> Target {
    let pts = buf.with_index(|idx| idx.frames().nth(60).unwrap().pts);
    Target { pts, read_before: len }
}

#[test]
fn every_frame_of_a_capture_session_goes_through_the_filter() {
    let (_w, buf, len) = buffer("session");
    let at = target(&buf, len);
    let plain = open_preview_session_with_caption(&buf, at, WINDOW, None, 0, None).unwrap();
    assert!(plain.frames.iter().all(|f| f.planes[0].data.iter().any(|&p| p != 77)));

    let filtered = open_preview_session_with_caption(&buf, at, WINDOW, None, 0, Some(&grey())).unwrap();
    assert_eq!(filtered.frames.len(), plain.frames.len());
    assert!(filtered.frames.iter().all(|f| f.planes[0].data.iter().all(|&p| p == 77)));
    assert_eq!(filtered.frames[0].planes[1], plain.frames[0].planes[1], "chroma as decoded");

    let stop = Arc::new(AtomicBool::new(false));
    let jumped = open_preview_session_immediate_with_caption(&buf, at, WINDOW, stop, None, 0, Some(&grey())).unwrap();
    assert!(jumped.frames.iter().all(|f| f.planes[0].data.iter().all(|&p| p == 77)));
}

#[test]
fn the_frame_a_save_decodes_goes_through_the_filter() {
    let (_w, buf, len) = buffer("save");
    let at = target(&buf, len);
    let mut expected = decode_frame(&buf, at).unwrap();
    grey()(&mut expected);
    assert!(decode_frame_with(&buf, at, Some(&grey())).unwrap() == expected);
}
