//! Pulling frames through a `FrameTap` on another thread, against `fixtures/sample.ts`
//! (`scripts/make-fixture.sh`).

use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use marin_media::{FrameTap, Player, Selection, Startup};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FrameTap<(u32, u32)>>();
};

#[test]
fn frame_tap_pulls_frames_on_another_thread() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
    let file = File::open(&path).expect("fixtures/sample.ts missing; run scripts/make-fixture.sh");
    let player = match Player::open(file, Startup::new(Instant::now()), Selection::default(), |f| (f.width, f.height)) {
        Ok(player) => player,
        Err(marin_media::Error::Audio(msg)) => {
            eprintln!("skipping playback test (no audio device: {msg})");
            return;
        }
        Err(e) => panic!("Player::open failed: {e}"),
    };
    player.set_volume(0.0);

    let tap = player.tap();
    let (frames, sizes, clock_seen) = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut frames = 0;
        let mut sizes = Vec::new();
        let mut clock_seen = false;
        while Instant::now() < deadline && frames < 5 {
            if let Some(due) = tap.frame_for_display() {
                frames += 1;
                sizes.push(due.frame);
            }
            clock_seen |= tap.clock().is_some();
            let _ = tap.caption();
            std::thread::sleep(Duration::from_millis(2));
        }
        (frames, sizes, clock_seen)
    })
    .join()
    .unwrap();

    assert!(frames >= 5, "pulled only {frames} frames through the tap");
    assert!(sizes.iter().all(|&(w, h)| w > 0 && h > 0), "{sizes:?}");
    assert!(clock_seen, "audio clock never started");
    assert!(player.stats().frames >= 5);
    assert!(player.tap().stats().frames >= player.stats().frames);
}
