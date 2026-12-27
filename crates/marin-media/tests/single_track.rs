//! Playing streams whose PMT lists only video or only audio, made from `fixtures/tracks.ts`
//! (`scripts/make-tracks-fixture.sh`) by leaving streams out of its PMT and packets.

use std::io::Cursor;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use marin_media::{Error, Pid, Player, Pts90k, Selection, Startup};
use marin_ts::{PACKET_LEN, Packet, fixture};

const VIDEO: Pid = Pid::new(0x100);
const VIDEO_2: Pid = Pid::new(0x101);
const AUDIO: Pid = Pid::new(0x102);
const AUDIO_2: Pid = Pid::new(0x103);
const CAPTION: Pid = Pid::new(0x130);

type Sizes = Player<(u32, u32)>;

fn tracks() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tracks.ts");
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}. Run scripts/make-tracks-fixture.sh first.", path.display()))
}

fn pcr(packet: &[u8; PACKET_LEN]) -> Option<Pts90k> {
    Packet::parse(packet)?.pcr
}

/// `ts` with the streams on `without` gone. The PMT leaves out `without` until `until` after the
/// first PCR, if given, and then lists everything; their packets go only for as long.
fn strip(ts: &[u8], without: &[Pid], until: Option<Duration>) -> Vec<u8> {
    let (pmt_pid, section) = fixture::first_pmt(ts).unwrap();
    let packets = ts.as_chunks::<PACKET_LEN>().0;
    let first = packets.iter().find_map(pcr).unwrap();
    let mut versions = vec![(first, fixture::arib_pmt(&section, CAPTION, without, 1).unwrap())];
    let back = until.map(|d| first.add_ticks((d.as_secs_f64() * 90_000.0) as i64));
    if let Some(back) = back {
        versions.push((back, fixture::arib_pmt(&section, CAPTION, &[], 2).unwrap()));
    }
    let ts = fixture::replace_pmt(ts, pmt_pid, &versions).unwrap();
    let mut clock = first;
    ts.as_chunks::<PACKET_LEN>()
        .0
        .iter()
        .filter(|p| {
            clock = pcr(p).unwrap_or(clock);
            let gone = back.is_none_or(|back| clock.since(back) < 0);
            // The PCR comes with the main video, so the packets that carry it stay.
            !(gone && without.contains(&Packet::parse(p).unwrap().pid) && pcr(p).is_none())
        })
        .flatten()
        .copied()
        .collect()
}

fn video_only(ts: &[u8]) -> Vec<u8> {
    strip(ts, &[VIDEO_2, AUDIO, AUDIO_2], None)
}

fn open(ts: Vec<u8>) -> Result<Sizes, Error> {
    let player = Player::open(Cursor::new(ts), Startup::new(Instant::now()), Selection::default(), |f| (f.width, f.height))?;
    player.set_volume(0.0);
    Ok(player)
}

/// Pulls frames as a display would until `done`, or fails after `limit`.
fn pump(player: &Sizes, limit: Duration, what: &str, mut done: impl FnMut(Option<u32>) -> bool) {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        let epoch = player.frame_for_display().map(|due| {
            assert_eq!(due.frame, (1440, 1080));
            due.epoch
        });
        if done(epoch) {
            return;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    panic!("timed out: {what}");
}

/// The clock's speed over about a second, as a multiple of real time.
fn clock_rate(player: &Sizes) -> f64 {
    let (from, start) = (player.clock().unwrap(), Instant::now());
    pump(player, Duration::from_secs(5), "a second", |_| start.elapsed() >= Duration::from_secs(1));
    let ticks = player.clock().unwrap().since(from);
    ticks as f64 / 90_000.0 / start.elapsed().as_secs_f64()
}

#[test]
fn a_stream_without_audio_plays_its_video_and_captions_in_real_time() {
    let player = open(video_only(&tracks())).expect("opens without audio");
    let tracks = player.tracks();
    assert_eq!((tracks.video.len(), tracks.audio.len(), tracks.captions.len()), (1, 0, 1));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(player.clock(), None, "waits for the window to show a frame");

    let mut frames = 0;
    pump(&player, Duration::from_secs(5), "30 frames", |epoch| {
        frames += usize::from(epoch.is_some());
        frames >= 30
    });
    let rate = clock_rate(&player);
    assert!((0.9..1.1).contains(&rate), "clock ran at {rate:.2}x");
    pump(&player, Duration::from_secs(5), "a caption", |_| player.caption().is_some_and(|c| c.text().contains("字幕テスト")));

    player.set_paused(true);
    let paused = player.clock().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(player.clock(), Some(paused));
    player.set_paused(false);
    let mut last = paused;
    pump(&player, Duration::from_secs(5), "playback after the pause", |_| {
        let now = player.clock().unwrap();
        assert!(now.since(last) >= 0, "the clock went back");
        last = now;
        now.since(paused) > 45_000
    });
}

#[test]
fn a_stream_without_audio_plays_on_when_it_loops() {
    let mut ts = video_only(&tracks());
    ts.truncate(ts.len() / PACKET_LEN / 5 * PACKET_LEN);
    let looped = [&ts[..], &ts].concat();
    let player = open(looped).expect("opens without audio");
    let mut in_second_lap = 0;
    pump(&player, Duration::from_secs(10), "the second lap", |epoch| {
        in_second_lap += usize::from(epoch == Some(1));
        in_second_lap >= 30
    });
}

#[test]
fn audio_that_joins_a_stream_later_takes_over_the_clock() {
    let ts = strip(&tracks(), &[AUDIO, AUDIO_2], Some(Duration::from_secs(2)));
    let player = open(ts).expect("opens without audio");
    assert!(player.tracks().audio.is_empty());
    pump(&player, Duration::from_secs(8), "the audio tracks", |_| player.tracks().audio.len() == 2);
    pump(&player, Duration::from_secs(5), "queued audio", |_| player.stats().queued_audio_ms > 0);
    let joined = player.clock().unwrap();
    pump(&player, Duration::from_secs(5), "the clock going on", |_| player.clock().unwrap().since(joined) > 90_000);
    let rate = clock_rate(&player);
    assert!((0.8..1.2).contains(&rate), "clock ran at {rate:.2}x");
}

#[test]
fn a_stream_without_video_plays_its_audio_and_captions() {
    let player = open(strip(&tracks(), &[VIDEO, VIDEO_2], None)).expect("opens without video");
    let tracks = player.tracks();
    assert_eq!((tracks.video.len(), tracks.audio.len(), tracks.captions.len()), (0, 2, 1));
    // Nothing pulls frames, so the clock has to start on its own.
    let deadline = Instant::now() + Duration::from_secs(5);
    while player.clock().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(player.clock().is_some(), "the clock never started");
    let rate = clock_rate(&player);
    assert!((0.8..1.2).contains(&rate), "clock ran at {rate:.2}x");
    let deadline = Instant::now() + Duration::from_secs(5);
    let shown = || player.caption().is_some_and(|c| c.text().contains("字幕テスト"));
    while !shown() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(shown(), "never saw the caption");
    assert!(player.frame_for_display().is_none());
    // Read-ahead stays bounded with no video queue to fill.
    assert!(player.stats().queued_audio_ms < 1_000, "{:?}", player.stats());
}

#[test]
fn a_stream_with_neither_is_not_found() {
    let ts = strip(&tracks(), &[VIDEO, VIDEO_2, AUDIO, AUDIO_2], None);
    match open(ts) {
        Err(e) => assert_eq!(e.to_string(), "ffmpeg: Stream not found"),
        Ok(_) => panic!("opened a stream with nothing to play"),
    }
}
