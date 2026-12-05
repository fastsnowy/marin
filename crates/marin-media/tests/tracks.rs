//! Integration tests for track discovery, mid-playback track switching, captions, and PMT updates
//! against `fixtures/tracks.ts` and `fixtures/tracks_late.ts` (`scripts/make-tracks-fixture.sh`).

use std::fs::File;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use marin_media::{Pid, Player, Selection, Startup};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(name)
}

fn open_muted(path: &std::path::Path, selection: Selection) -> Option<Player<(u32, u32)>> {
    let file = File::open(path).unwrap_or_else(|e| {
        panic!("{}: {e}. Run scripts/make-tracks-fixture.sh first.", path.display())
    });
    match Player::open(file, Startup::new(Instant::now()), selection, |frame| (frame.width, frame.height)) {
        Ok(player) => {
            player.set_volume(0.0);
            Some(player)
        }
        Err(marin_media::Error::Audio(msg)) => {
            eprintln!("skipping playback test (no audio device: {msg})");
            None
        }
        Err(e) => panic!("Player::open failed: {e}"),
    }
}

#[test]
fn discovers_tracks_switches_video_and_decodes_bilingual_captions() {
    let Some(player) = open_muted(&fixture("tracks.ts"), Selection::default()) else { return };

    // Initial PMT has 2 video tracks, 2 audio tracks, and 1 caption track.
    let tracks = player.tracks();
    assert_eq!(tracks.video.len(), 2);
    assert_eq!(tracks.video[0].pid, Pid::new(0x100));
    assert_eq!(tracks.video[0].component_tag, Some(0x00));
    assert_eq!(tracks.video[1].pid, Pid::new(0x101));
    assert_eq!(tracks.video[1].component_tag, Some(0x01));
    assert_eq!(tracks.audio.len(), 2);
    assert_eq!(tracks.audio[0].pid, Pid::new(0x102));
    assert_eq!(tracks.audio[0].component_tag, Some(0x10));
    assert_eq!(tracks.audio[1].pid, Pid::new(0x103));
    assert_eq!(tracks.audio[1].component_tag, Some(0x11));
    assert_eq!(tracks.captions.len(), 1);
    assert_eq!(tracks.captions[0].pid, Pid::new(0x130));
    assert_eq!(tracks.captions[0].component_tag, Some(0x30));

    // Wait for first frame (1440x1080) and first Japanese caption.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_main_video = false;
    let mut saw_jpn_caption = false;
    while Instant::now() < deadline && !(saw_main_video && saw_jpn_caption) {
        if let Some(due) = player.frame_for_display()
            && due.frame == (1440, 1080)
        {
            saw_main_video = true;
        }
        if let Some(cap) = player.caption()
            && cap.text().contains("字幕テスト")
        {
            saw_jpn_caption = true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(saw_main_video, "never saw initial 1440x1080 main video frame");
    assert!(saw_jpn_caption, "never saw Japanese caption");

    // Caption management data should now list jpn (0) and eng (1).
    let tracks = player.tracks();
    let lang_codes: Vec<[u8; 3]> = tracks.captions[0].languages.iter().map(|l| l.code).collect();
    assert_eq!(lang_codes, vec![*b"jpn", *b"eng"]);

    // Switch caption language to English (tag 1): takes effect immediately on the next read.
    let mut sel = player.selection();
    sel.caption_language = 1;
    // Also switch video to PID 0x101 (720x480) and audio to PID 0x103.
    sel.video = Some(Pid::new(0x101));
    sel.audio = Some(Pid::new(0x103));
    player.select(sel);

    let eng = player.caption().expect("English caption should appear immediately after switching");
    assert!(eng.text().contains("Caption test") || eng.text().contains("Line one"), "unexpected English caption: {:?}", eng.text());

    // Video should switch to 720x480 at the next keyframe without stopping playback.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut saw_sub_video = false;
    while Instant::now() < deadline && !saw_sub_video {
        if let Some(due) = player.frame_for_display()
            && due.frame == (720, 480)
        {
            saw_sub_video = true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(saw_sub_video, "video did not switch to 720x480");
}

#[test]
fn initial_selection_starts_directly_on_the_picked_video_track() {
    let sel = Selection { video: Some(Pid::new(0x101)), ..Selection::default() };
    let Some(player) = open_muted(&fixture("tracks.ts"), sel) else { return };
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut first_size = None;
    while Instant::now() < deadline && first_size.is_none() {
        if let Some(due) = player.frame_for_display() {
            first_size = Some(due.frame);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(first_size, Some((720, 480)));
}

#[test]
fn pmt_update_adds_a_late_audio_track_mid_playback() {
    let Some(player) = open_muted(&fixture("tracks_late.ts"), Selection::default()) else { return };
    // Initially only audio 1 (0x102) is in the PMT.
    let initial = player.tracks();
    assert_eq!(initial.audio.len(), 1);
    assert_eq!(initial.audio[0].pid, Pid::new(0x102));

    // Pump display frames so playback advances past 4 s, where audio 2 (0x103) joins the PMT.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut saw_two_audio = false;
    while Instant::now() < deadline && !saw_two_audio {
        let _ = player.frame_for_display();
        let tracks = player.tracks();
        if tracks.audio.len() == 2 && tracks.audio[1].pid == Pid::new(0x103) {
            saw_two_audio = true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(saw_two_audio, "late audio track 0x103 never appeared after PMT update");
}

/// Simulates a live Mirakurun stream right after tuner lock whose opening bytes contain only
/// null/padding TS packets before the first PAT/PMT arrives. `Player::open` must read ahead
/// instead of failing immediately with `StreamNotFound`.
#[test]
fn opens_stream_when_pat_and_pmt_arrive_after_leading_padding() {
    use std::io::Read;

    let mut null_packet = [0xFFu8; 188];
    null_packet[0] = 0x47;
    null_packet[1] = 0x1F;
    null_packet[2] = 0xFF;
    null_packet[3] = 0x10;
    let padding: Vec<u8> = null_packet.iter().copied().cycle().take(188 * 1000).collect();
    let file = File::open(fixture("tracks.ts")).unwrap();
    let chained = std::io::Cursor::new(padding).chain(file);

    let player = match Player::open(chained, Startup::new(Instant::now()), Selection::default(), |frame| (frame.width, frame.height)) {
        Ok(player) => {
            player.set_volume(0.0);
            player
        }
        Err(marin_media::Error::Audio(msg)) => {
            eprintln!("skipping playback test (no audio device: {msg})");
            return;
        }
        Err(e) => panic!("Player::open failed with leading padding: {e}"),
    };

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut first_size = None;
    while Instant::now() < deadline && first_size.is_none() {
        if let Some(due) = player.frame_for_display() {
            first_size = Some(due.frame);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(first_size, Some((1440, 1080)));
}

/// Simulates minimizing or hiding the player window for ~2 seconds while audio keeps playing, then
/// restoring the window. Playback must jump straight to the current audio clock instead of fast-
/// forwarding through the queued video backlog.
#[test]
fn resuming_display_after_hidden_window_skips_stale_backlog_without_fast_forward() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let present_calls = Arc::new(AtomicUsize::new(0));
    let counter = present_calls.clone();
    let file = File::open(fixture("sample.ts")).expect("fixtures/sample.ts missing; run scripts/make-fixture.sh");
    let player = match Player::open(file, Startup::new(Instant::now()), Selection::default(), move |frame| {
        counter.fetch_add(1, Ordering::Relaxed);
        frame.pts
    }) {
        Ok(player) => {
            player.set_volume(0.0);
            player
        }
        Err(marin_media::Error::Audio(msg)) => {
            eprintln!("skipping playback test (no audio device: {msg})");
            return;
        }
        Err(e) => panic!("Player::open failed: {e}"),
    };

    // Start playback and confirm the audio clock is ticking.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut started_due = 0;
    while Instant::now() < deadline && started_due < 3 {
        if let Some(due) = player.frame_for_display()
            && due.clock.is_some()
        {
            started_due += 1;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    assert!(started_due >= 3, "playback never started advancing");
    let clock_at_hide = player.clock().expect("clock running");
    let presents_at_hide = present_calls.load(Ordering::Relaxed);

    // Simulate a minimized/occluded window: UI stops calling frame_for_display() while audio runs.
    std::thread::sleep(Duration::from_secs(2));
    let clock_at_restore = player.clock().expect("clock still running");
    let presents_during_hide = present_calls.load(Ordering::Relaxed) - presents_at_hide;
    let advanced_ms = clock_at_restore.since(clock_at_hide) / 90;
    assert!(advanced_ms >= 1500, "audio clock should keep advancing while hidden, advanced only {advanced_ms} ms");
    assert!(
        presents_during_hide <= 16,
        "video thread should pause while frame queue is full during hide (presented {presents_during_hide} frames)"
    );

    // Simulate restoring the window: poll at ~60 Hz for 750 ms of wall-clock time and measure how
    // many stale frames appear before playback resynchronizes to the audio clock.
    let restore_start = Instant::now();
    let mut stale_frames = 0usize;
    let mut first_synced_tick = None;
    let mut lag_trace_ms = Vec::new();
    let mut tick = 0usize;
    while restore_start.elapsed() < Duration::from_millis(750) {
        if let Some(due) = player.frame_for_display()
            && let Some(clock) = due.clock
        {
            let lag_ms = clock.since(due.pts) / 90;
            lag_trace_ms.push((tick, lag_ms));
            if lag_ms > 350 {
                stale_frames += 1;
            } else if first_synced_tick.is_none() {
                first_synced_tick = Some(tick);
            }
        }
        tick += 1;
        std::thread::sleep(Duration::from_millis(16));
    }
    let clock_after_restore = player.clock().expect("clock still running after restore");
    let total_audio_frames = (clock_after_restore.since(clock_at_hide) as f64 / 90_000.0 * 59.94) as usize;
    let presents_during_hide_and_restore = present_calls.load(Ordering::Relaxed) - presents_at_hide;

    assert!(
        stale_frames <= 1,
        "expected at most 1 pre-hide frame on restore, got {stale_frames} stale frames (fast-forward backlog): {lag_trace_ms:?}"
    );
    assert!(
        first_synced_tick.is_some_and(|t| t <= 15),
        "expected video to resync within 15 display ticks (~240ms), first_synced_tick={first_synced_tick:?}, trace={lag_trace_ms:?}"
    );
    assert!(
        presents_during_hide_and_restore + 60 < total_audio_frames,
        "expected hidden frames to be skipped instead of presenting every frame (presented {presents_during_hide_and_restore} of ~{total_audio_frames} audio-timeline frames)"
    );
}
