//! Captions in captures against fixtures/tracks.ts (scripts/make-tracks-fixture.sh), whose
//! caption stream (PID 0x130) sends jpn and eng statements every 2 s from 0.5 s after the first
//! picture: kanji/kana/alphanumerics, two coloured rows, a DRCS note, then a clear.

use std::io::BufReader;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use marin_buffer::{RingBuffer, Writer};
use marin_caption::{Drcs, Glyph, Rgba, Run, Screen, Size};
use marin_capture::{
    CAPTION_TAG, CaptionBurnMode, CaptionBurnOptions, CaptionSpan, Meta, SaveOptions, Session, Target,
    burn_caption, extract_caption_at, extract_caption_timeline, extract_caption_timeline_cancelable,
    extract_caption_timeline_reader, open_preview_session_immediate,
    open_preview_session_immediate_with_caption, open_preview_session_with_caption, open_session,
    open_target_preview_with_caption, render_with, render_with_caption, save_with_caption,
};
use marin_core::Pts90k;
use marin_image::RgbImage;
use marin_ts::{PACKET_LEN, Pid};

const WINDOW: Duration = Duration::from_secs(1);
const JAPANESE: &str = "字幕テスト\u{3000}漢字とカナ ABC 123";
const ENGLISH: &str = "Caption test ABC 123";

fn tracks() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tracks.ts");
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}. Run scripts/make-tracks-fixture.sh first.",
            path.display()
        )
    })
}

fn buffer(name: &str) -> (Writer, RingBuffer, u64) {
    let ts = tracks();
    let path = std::env::temp_dir().join(format!(
        "marin-capture-captions-{}-{name}",
        std::process::id()
    ));
    let packets = (ts.len() / PACKET_LEN + 1) as u64;
    let (mut w, buf) = marin_buffer::create(&path, NonZeroU64::new(packets).unwrap()).unwrap();
    ts.chunks(50_000).for_each(|c| w.append(c).unwrap());
    (w, buf, ts.len() as u64)
}

fn first_pts(buf: &RingBuffer) -> Pts90k {
    buf.with_index(|idx| idx.frames().next().unwrap().pts)
}

/// Field `n` counted from the first picture (two fields per 3003-tick frame).
fn field_pts(pts0: Pts90k, n: i64) -> Pts90k {
    pts0.add_ticks(n / 2 * 3003 + n % 2 * 1502)
}

fn target(buf: &RingBuffer, len: u64, n: i64) -> Target {
    Target {
        pts: field_pts(first_pts(buf), n),
        read_before: len,
    }
}

fn caption_text(s: &Session, i: usize) -> Option<String> {
    s.caption_at(i).map(Screen::text)
}

#[test]
fn sessions_carry_the_caption_on_screen_in_each_language_until_the_clear() {
    let (_w, buf, len) = buffer("session");
    // 1 s in: the first statement (0.5 s) is up.
    let at_1s = target(&buf, len, 60);
    let s = open_session(&buf, at_1s, WINDOW).unwrap();
    assert!(s.has_any_captions());
    assert_eq!(caption_text(&s, s.selected).as_deref(), Some(JAPANESE));
    // The session's first frames are from before the first statement.
    assert_eq!(caption_text(&s, 0), None);
    assert!(s.caption_at(s.frames.len()).is_none(), "out of range");

    let eng = open_preview_session_with_caption(&buf, at_1s, WINDOW, None, 1, None).unwrap();
    assert_eq!(caption_text(&eng, eng.selected).as_deref(), Some(ENGLISH));
    let eng = open_preview_session_immediate_with_caption(
        &buf,
        at_1s,
        WINDOW,
        Arc::new(AtomicBool::new(false)),
        Some(Pid::new(0x130)),
        1,
        None,
    )
    .unwrap();
    assert_eq!(caption_text(&eng, eng.selected).as_deref(), Some(ENGLISH));

    // 3 s in: the second statement replaced the first.
    let s = open_preview_session_immediate(
        &buf,
        target(&buf, len, 180),
        WINDOW,
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    assert_eq!(
        caption_text(&s, s.selected).as_deref(),
        Some("一行目は白\n二行目は黄色")
    );

    // 7 s in: the 6.5 s statement cleared the screen; the next one is at 8.5 s.
    let s = open_session(&buf, target(&buf, len, 420), WINDOW).unwrap();
    assert_eq!(caption_text(&s, s.selected), None);
    let after = s.step_by_time(s.selected, 90_000);
    assert_eq!(caption_text(&s, after), None);
    assert!(
        s.has_any_captions(),
        "the earlier DRCS statement is in the lookback"
    );
}

#[test]
fn standalone_extraction_matches_the_statements() {
    let (_w, buf, len) = buffer("standalone");
    let pts0 = first_pts(&buf);
    let at = |n| target(&buf, len, n);
    let text = |t, pid, lang| extract_caption_at(&buf, t, pid, lang).map(|s| s.text());
    assert_eq!(text(at(60), None, 0).as_deref(), Some(JAPANESE));
    assert_eq!(
        text(at(60), Some(Pid::new(0x130)), 1).as_deref(),
        Some(ENGLISH)
    );
    // A language the stream does not have falls back to the first listed one.
    assert_eq!(text(at(60), None, 5).as_deref(), Some(JAPANESE));
    // A PID with no captions.
    assert_eq!(text(at(60), Some(Pid::new(0x102)), 0), None);
    assert_eq!(text(at(300), None, 0).as_deref(), Some("〓音楽ちいさなじ"));
    assert_eq!(text(at(420), None, 0), None);
    // Before the first statement.
    assert_eq!(text(at(10), None, 0), None);

    let timeline = extract_caption_timeline(&buf, at(300), Duration::from_secs(10), None, 0);
    let starts: Vec<i64> = timeline
        .entries()
        .iter()
        .map(|(p, _)| p.since(pts0))
        .collect();
    assert_eq!(starts, [45_000, 225_000, 405_000, 585_000, 765_000]);
    assert!(timeline.entries()[3].1.runs.is_empty(), "the clear");

    let spans = timeline.spans();
    assert_eq!(
        spans,
        vec![
            CaptionSpan {
                start_pts: pts0.add_ticks(45_000),
                end_pts: pts0.add_ticks(225_000),
                text: "字幕テスト 漢字とカナ ABC 123".into(),
                resolved_end: true,
            },
            CaptionSpan {
                start_pts: pts0.add_ticks(225_000),
                end_pts: pts0.add_ticks(405_000),
                text: "一行目は白 二行目は黄色".into(),
                resolved_end: true,
            },
            CaptionSpan {
                start_pts: pts0.add_ticks(405_000),
                end_pts: pts0.add_ticks(585_000),
                text: "〓音楽ちいさなじ".into(),
                resolved_end: true,
            },
            CaptionSpan {
                start_pts: pts0.add_ticks(765_000),
                end_pts: pts0.add_ticks(765_000 + 5 * 90_000),
                text: "字幕テスト 漢字とカナ ABC 123".into(),
                resolved_end: false,
            },
        ]
    );

    let from_reader = extract_caption_timeline_reader(
        std::io::Cursor::new(tracks()),
        None,
        0,
        &AtomicBool::new(false),
    );
    assert_eq!(from_reader.spans(), spans);

    let cancelled_buf = extract_caption_timeline_cancelable(
        &buf,
        at(300),
        Duration::from_secs(10),
        None,
        0,
        &AtomicBool::new(true),
    );
    assert!(cancelled_buf.entries().is_empty());

    let cancelled_reader = extract_caption_timeline_reader(
        std::io::Cursor::new(tracks()),
        None,
        0,
        &AtomicBool::new(true),
    );
    assert!(cancelled_reader.entries().is_empty());

    // Mid-scan cancellation: stop flips after the first caption statements have already been read.
    struct CancelMidway {
        data: Vec<u8>,
        pos: usize,
        stop: Arc<AtomicBool>,
        triggered: bool,
    }
    impl std::io::Read for CancelMidway {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let chunk = (self.data.len() - self.pos).min(buf.len()).min(PACKET_LEN * 512);
            buf[..chunk].copy_from_slice(&self.data[self.pos..self.pos + chunk]);
            self.pos += chunk;
            if !self.triggered && self.pos >= self.data.len() / 2 {
                self.triggered = true;
                self.stop.store(true, std::sync::atomic::Ordering::Release);
            }
            Ok(chunk)
        }
    }
    let mid_stop = Arc::new(AtomicBool::new(false));
    let mid_cancelled = extract_caption_timeline_reader(
        CancelMidway { data: tracks(), pos: 0, stop: mid_stop.clone(), triggered: false },
        None,
        0,
        &mid_stop,
    );
    assert!(mid_stop.load(std::sync::atomic::Ordering::Acquire));
    assert!(mid_cancelled.entries().is_empty());

    let one = open_target_preview_with_caption(
        &buf,
        at(60),
        Arc::new(AtomicBool::new(false)),
        None,
        0,
        None,
    )
    .unwrap();
    assert_eq!(one.frames.len(), 1);
    assert_eq!(caption_text(&one, 0).as_deref(), Some(JAPANESE));
}

fn white() -> Rgba {
    Rgba {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    }
}

/// A row of `text` at the bottom of a 960x540 plane, and a DRCS note before it.
fn sample_screen(bg: Rgba) -> Screen {
    let size = Size {
        width: 36,
        height: 36,
    };
    let cell = Size {
        width: 40,
        height: 60,
    };
    let mut alpha = vec![0u8; 16 * 16];
    for y in 2..14 {
        for x in 4..12 {
            alpha[y * 16 + x] = 255;
        }
    }
    let note = Arc::new(Drcs {
        width: 16,
        height: 16,
        alpha,
    });
    Screen {
        plane: Size {
            width: 960,
            height: 540,
        },
        runs: vec![
            Run {
                x: 80,
                y: 440,
                cell,
                glyph: size,
                fg: Rgba {
                    r: 255,
                    g: 255,
                    b: 0,
                    a: 255,
                },
                bg,
                glyphs: vec![Glyph::Drcs(note)],
            },
            Run {
                x: 120,
                y: 440,
                cell,
                glyph: size,
                fg: white(),
                bg,
                glyphs: "字幕 & <ABC> 123".chars().map(Glyph::Char).collect(),
            },
        ],
    }
}

fn gray(w: u32, h: u32) -> RgbImage {
    RgbImage {
        width: w,
        height: h,
        data: vec![60; (w * h * 3) as usize],
    }
}

fn changed(a: &RgbImage, b: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * a.width + x) * 3) as usize;
            n += usize::from(a.data[i..i + 3] != b.data[i..i + 3]);
        }
    }
    n
}

#[test]
fn burning_draws_text_drcs_and_boxes_and_an_empty_screen_draws_nothing() {
    let (w, h) = (1920, 1080);
    let clean = gray(w, h);

    let mut burned = clean.clone();
    burn_caption(&mut burned, &Screen::default(), None);
    assert!(burned == clean, "an empty screen changes nothing");

    let transparent = Rgba {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    burn_caption(&mut burned, &sample_screen(transparent), None);
    // Plane x 80..120 (the DRCS cell) is 160..240 at 2x; the glyph box 36x36 sits centred in it.
    let drcs = changed(&clean, &burned, 160, 880, 240, 1000);
    assert!(drcs > 400, "DRCS note drew {drcs} pixels");
    let i = ((940 * w + 200) * 3) as usize;
    assert_eq!(
        burned.data[i..i + 3],
        [255, 255, 0],
        "opaque middle of the note"
    );
    // Text cells: plane x 120..760 at y 440..500.
    let text = changed(&clean, &burned, 240, 880, 1520, 1000);
    assert!(text > 2_000, "text drew {text} pixels");
    // Nothing outside the caption rows.
    assert_eq!(changed(&clean, &burned, 0, 0, w, 860), 0);

    // With a background box, the whole run's cells are filled, also between glyphs.
    let mut boxed = clean.clone();
    let blue = Rgba {
        r: 0,
        g: 0,
        b: 200,
        a: 255,
    };
    burn_caption(
        &mut boxed,
        &sample_screen(blue),
        Some("Definitely Not Installed"),
    );
    let i = ((885 * w + 243) * 3) as usize;
    assert_eq!(boxed.data[i..i + 3], [0, 0, 200], "box corner");
}

fn read_png(path: &Path) -> (Vec<u8>, serde_json::Value) {
    let decoder = png::Decoder::new(BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut rgb).unwrap();
    let text = reader.info().utf8_text[0].get_text().unwrap();
    (rgb, serde_json::from_str(&text).unwrap())
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flat_map(|e| {
            let p = e.unwrap().path();
            if p.is_dir() { files_in(&p) } else { vec![p] }
        })
        .collect();
    files.sort();
    files
}

#[test]
fn save_with_caption_writes_clean_burned_or_both() {
    let (_w, buf, len) = buffer("save");
    let s = open_session(&buf, target(&buf, len, 60), WINDOW).unwrap();
    let frame = &s.frames[s.selected];
    let caption = s.caption_at(s.selected);
    assert!(caption.is_some());
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("captions-save");
    let _ = std::fs::remove_dir_all(&root);
    // A broadcast time names the files, so every mode gets the same name.
    let meta = Meta {
        service: Some("マリンテレビ".into()),
        broadcast_time: Some("2026-12-05T12:00:01Z".parse().unwrap()),
        ..Meta::default()
    };
    let options = SaveOptions::default();
    let save = |name: &str, caption: Option<&Screen>, mode| {
        let burn = CaptionBurnOptions {
            mode,
            ..CaptionBurnOptions::default()
        };
        let dir = root.join(name);
        let saved =
            save_with_caption(frame, &meta, &dir, &options, caption, &burn).unwrap();
        assert_eq!(
            files_in(&dir),
            saved.iter().map(|s| s.path.clone()).collect::<Vec<_>>()
        );
        saved
    };

    let none = save("none", caption, CaptionBurnMode::None);
    assert_eq!(none.len(), 1);
    let (clean_rgb, json) = read_png(&none[0].path);
    assert!(json.get("caption").is_none());
    let reference = render_with(frame, &options).unwrap();
    assert!(clean_rgb == reference.data, "None is the plain render");

    let burned = save("burned", caption, CaptionBurnMode::Burned);
    assert_eq!(burned.len(), 1);
    let (burned_rgb, json) = read_png(&burned[0].path);
    assert_eq!(json["caption"], true);
    assert_eq!(json["tags"], serde_json::json!([CAPTION_TAG]));
    assert!(burned_rgb != clean_rgb);
    let rendered = render_with_caption(frame, &options, caption, None).unwrap();
    assert!(burned_rgb == rendered.data, "Burned is render_with_caption");
    assert_eq!(
        burned[0].path.file_name(),
        none[0].path.file_name(),
        "Burned keeps the template's name"
    );

    let both = save("both", caption, CaptionBurnMode::Both);
    assert_eq!(both.len(), 2);
    let clean_name = both[0].path.file_name().unwrap().to_str().unwrap();
    let sub_name = both[1].path.file_name().unwrap().to_str().unwrap();
    assert_eq!(sub_name, clean_name.replace(".png", "_sub.png"));
    let (a, json_a) = read_png(&both[0].path);
    let (b, json_b) = read_png(&both[1].path);
    assert!(a == clean_rgb && b == burned_rgb && a != b);
    assert!(json_a.get("caption").is_none());
    assert_eq!(json_b["caption"], true);
    assert!(!both[0].meta.tags.iter().any(|t| t == CAPTION_TAG));
    assert!(both[1].meta.tags.iter().any(|t| t == CAPTION_TAG));

    // No caption on screen: one clean file, even in Both mode.
    let uncaptioned = save("both-empty", None, CaptionBurnMode::Both);
    assert_eq!(uncaptioned.len(), 1);
    let (rgb, json) = read_png(&uncaptioned[0].path);
    assert!(rgb == clean_rgb && json.get("caption").is_none());
    let cleared = save(
        "burned-cleared",
        Some(&Screen::default()),
        CaptionBurnMode::Burned,
    );
    assert_eq!(cleared.len(), 1);
    assert!(read_png(&cleared[0].path).0 == clean_rgb);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn encode_all_with_caption_produces_variants_in_memory() {
    let (_w, buf, len) = buffer("encode-all");
    let s = open_session(&buf, target(&buf, len, 60), WINDOW).unwrap();
    let frame = &s.frames[s.selected];
    let caption = s.caption_at(s.selected);
    assert!(caption.is_some());
    let meta = Meta {
        service: Some("マリンテレビ".into()),
        broadcast_time: Some("2026-12-05T12:00:01Z".parse().unwrap()),
        ..Meta::default()
    };
    let options = SaveOptions::default();

    let encode = |c: Option<&Screen>, mode| {
        let burn = CaptionBurnOptions { mode, ..Default::default() };
        marin_capture::encode_all_with_caption(frame, &meta, &options, c, &burn).unwrap()
    };

    let none = encode(caption, CaptionBurnMode::None);
    assert_eq!(none.len(), 1);
    assert!(!none[0].captioned);

    let burned = encode(caption, CaptionBurnMode::Burned);
    assert_eq!(burned.len(), 1);
    assert!(burned[0].captioned);
    assert_eq!(burned[0].name, none[0].name);
    assert_ne!(burned[0].data, none[0].data);

    let both = encode(caption, CaptionBurnMode::Both);
    assert_eq!(both.len(), 2);
    assert!(!both[0].captioned);
    assert!(both[1].captioned);
    assert_eq!(both[0].name, none[0].name);
    assert_eq!(both[1].name, none[0].name.replace(".png", "_sub.png"));

    let empty = encode(None, CaptionBurnMode::Both);
    assert_eq!(empty.len(), 1);
    assert!(!empty[0].captioned);
}
