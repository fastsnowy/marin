//! Capture picker logic: timeline position and frame-index math, ruler labels, caption burn
//! options and the status lines after a save, send or copy.

use marin_capture::{CaptionBurnMode, CaptionBurnOptions};
#[cfg(feature = "legacy-plugins")]
use marin_plugin_host::types::CaptureMeta;

#[cfg(feature = "legacy-plugins")]
use crate::jst;
use crate::state::{CaptureCaptionMode, Settings};

/// One second at 59.94 fields per second, in 90 kHz ticks.
pub const SECOND_TICKS: i64 = 90_000;

/// Maps a normalised timeline position (`0.0..=1.0`) to a frame index in `0..len`.
pub fn fraction_to_index(frac: f32, len: usize) -> usize {
    if len <= 1 || frac.is_nan() {
        return 0;
    }
    let clamped = frac.clamp(0.0, 1.0);
    (clamped * (len - 1) as f32).round() as usize
}

/// Maps a frame index in `0..len` to a normalised timeline position (`0.0..=1.0`).
pub fn index_to_fraction(index: usize, len: usize) -> f32 {
    if len <= 1 {
        return 0.0;
    }
    index.min(len - 1) as f32 / (len - 1) as f32
}

/// Converts a pointer X coordinate inside a track `[origin_x, origin_x + width]` to `0.0..=1.0`.
pub fn x_to_fraction(x: f32, origin_x: f32, width: f32) -> f32 {
    if width <= 0.0 || !width.is_finite() {
        return 0.0;
    }
    ((x - origin_x) / width).clamp(0.0, 1.0)
}

/// Evenly spaced sample frame indices spanning `0..len` for the filmstrip.
pub fn sample_indices(len: usize, count: usize) -> Vec<usize> {
    if len == 0 || count == 0 {
        return Vec::new();
    }
    if len == 1 || count == 1 {
        return vec![0];
    }
    if len <= count {
        return (0..len).collect();
    }
    (0..count)
        .map(|i| ((i * (len - 1)) as f64 / (count - 1) as f64).round() as usize)
        .collect()
}

/// Formats a PTS delta (in 90 kHz ticks) relative to the original capture frame (e.g. `+0.03s`,
/// `-0.12s`, `0.00s`).
pub fn format_rel_time(delta_ticks: i64) -> String {
    let secs = delta_ticks as f64 / SECOND_TICKS as f64;
    if secs.abs() < 0.005 {
        "0.00s".to_owned()
    } else if secs > 0.0 {
        format!("+{secs:.2}s")
    } else {
        format!("{secs:.2}s")
    }
}

/// Formats a PTS delta for the time ruler (e.g. `-1.0s`, `0.0s`, `+1.0s`).
pub fn format_ruler_time(delta_ticks: i64) -> String {
    let secs = delta_ticks as f64 / SECOND_TICKS as f64;
    if secs.abs() < 0.05 {
        "0.0s".to_owned()
    } else if secs > 0.0 {
        format!("+{secs:.1}s")
    } else {
        format!("{secs:.1}s")
    }
}

/// How a save or send burns the caption in `mode`, in the caption font the player uses.
pub fn build_burn_options(mode: CaptureCaptionMode, settings: &Settings) -> CaptionBurnOptions {
    CaptionBurnOptions {
        mode: mode.into(),
        font_family: crate::prefs::effective_caption_font(settings).map(str::to_owned),
        suffix: marin_capture::DEFAULT_CAPTION_SUFFIX.to_owned(),
    }
}

/// Whether `mode` writes a captioned image for `caption`: only a caption with text is burned.
pub fn burns_caption(mode: CaptionBurnMode, caption: Option<&marin_capture::Screen>) -> bool {
    mode != CaptionBurnMode::None && caption.is_some_and(|s| !s.runs.is_empty())
}

/// What hooks are told about a saved capture.
#[cfg(feature = "legacy-plugins")]
pub fn saved_capture_meta(s: &marin_capture::Saved, pts90k: u64) -> CaptureMeta {
    let m = &s.meta;
    CaptureMeta {
        work: m.work.clone(),
        episode: m.episode.clone(),
        subtitle: m.subtitle.clone(),
        tags: m.tags.clone(),
        extra: m.extra.clone(),
        program: m.program.clone(),
        service: m.service.clone(),
        source: m.source.clone(),
        pts90k,
        broadcast_time: m.broadcast_time.map(|t| jst::rfc3339(t.as_millisecond())),
        captured_at: jst::rfc3339(jst::now_ms()),
        width: s.image.width,
        height: s.image.height,
    }
}

/// The status line after a save of `names` (the clean file first, then the captioned one).
pub fn save_note(names: &[String], copied: bool, captioned: bool, plugin_failures: usize) -> String {
    let prefix = if copied { "保存＆コピー完了" } else { "保存完了" };
    let files = names.join(" + ");
    let tag = if captioned && names.len() == 1 { " (字幕付き)" } else { "" };
    let warn = if plugin_failures == 0 { String::new() } else { format!(" (プラグイン失敗 {plugin_failures}件)") };
    format!("{prefix}: {files}{tag}{warn}")
}

/// The status line after `count` images went to the sink `label` without failures.
pub fn sink_note(label: &str, count: usize, captioned: bool) -> String {
    match (count, captioned) {
        (2.., _) => format!("{label} 完了 (字幕あり＋なし {count}枚)"),
        (_, true) => format!("{label} 完了 (字幕あり)"),
        _ => format!("{label} 完了"),
    }
}

/// The status line after a copy.
pub fn copy_note(captioned: bool) -> String {
    if captioned { "クリップボードにコピーしました (字幕あり)" } else { "クリップボードにコピーしました" }.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_index_round_trip() {
        let len = 132;
        for i in [0, 1, 33, 65, 66, 130, 131] {
            let f = index_to_fraction(i, len);
            assert_eq!(fraction_to_index(f, len), i);
        }
    }

    #[test]
    fn fraction_index_clamping_and_edges() {
        assert_eq!(fraction_to_index(-0.5, 100), 0);
        assert_eq!(fraction_to_index(0.0, 100), 0);
        assert_eq!(fraction_to_index(1.0, 100), 99);
        assert_eq!(fraction_to_index(1.5, 100), 99);
        assert_eq!(fraction_to_index(f32::NAN, 100), 0);

        assert_eq!(index_to_fraction(0, 100), 0.0);
        assert_eq!(index_to_fraction(99, 100), 1.0);
        assert_eq!(index_to_fraction(500, 100), 1.0);
    }

    #[test]
    fn single_and_empty_frame_edge_cases() {
        assert_eq!(fraction_to_index(0.0, 1), 0);
        assert_eq!(fraction_to_index(0.5, 1), 0);
        assert_eq!(fraction_to_index(1.0, 1), 0);
        assert_eq!(index_to_fraction(0, 1), 0.0);

        assert_eq!(fraction_to_index(0.5, 0), 0);
        assert_eq!(index_to_fraction(0, 0), 0.0);

        assert_eq!(sample_indices(0, 10), Vec::<usize>::new());
        assert_eq!(sample_indices(1, 10), vec![0]);
        assert_eq!(sample_indices(5, 10), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn sample_indices_spans_session() {
        let s = sample_indices(120, 10);
        assert_eq!(s.len(), 10);
        assert_eq!(*s.first().unwrap(), 0);
        assert_eq!(*s.last().unwrap(), 119);
        assert!(s.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn x_to_fraction_clamps() {
        assert_eq!(x_to_fraction(50.0, 100.0, 200.0), 0.0);
        assert_eq!(x_to_fraction(100.0, 100.0, 200.0), 0.0);
        assert_eq!(x_to_fraction(200.0, 100.0, 200.0), 0.5);
        assert_eq!(x_to_fraction(300.0, 100.0, 200.0), 1.0);
        assert_eq!(x_to_fraction(450.0, 100.0, 200.0), 1.0);
        assert_eq!(x_to_fraction(150.0, 100.0, 0.0), 0.0);
        assert_eq!(x_to_fraction(150.0, 100.0, -10.0), 0.0);
    }

    #[test]
    fn relative_time_formatting() {
        assert_eq!(format_rel_time(0), "0.00s");
        assert_eq!(format_rel_time(-100), "0.00s");
        assert_eq!(format_rel_time(100), "0.00s");
        assert_eq!(format_rel_time(3003), "+0.03s");
        assert_eq!(format_rel_time(-10800), "-0.12s");
        assert_eq!(format_rel_time(SECOND_TICKS), "+1.00s");
        assert_eq!(format_rel_time(-SECOND_TICKS), "-1.00s");

        assert_eq!(format_ruler_time(0), "0.0s");
        assert_eq!(format_ruler_time(-1000), "0.0s");
        assert_eq!(format_ruler_time(SECOND_TICKS), "+1.0s");
        assert_eq!(format_ruler_time(-SECOND_TICKS), "-1.0s");
        assert_eq!(format_ruler_time(-45_000), "-0.5s");
    }

    #[test]
    fn capture_caption_modes_map_to_burn_modes() {
        assert_eq!(CaptionBurnMode::from(CaptureCaptionMode::None), CaptionBurnMode::None);
        assert_eq!(CaptionBurnMode::from(CaptureCaptionMode::Burned), CaptionBurnMode::Burned);
        assert_eq!(CaptionBurnMode::from(CaptureCaptionMode::Both), CaptionBurnMode::Both);
    }

    #[test]
    fn burn_options_carry_the_mode_caption_font_and_default_suffix() {
        let settings = Settings { caption_font: Some("Picked".into()), ..Settings::default() };
        let burn = build_burn_options(CaptureCaptionMode::Both, &settings);
        assert_eq!(burn.mode, CaptionBurnMode::Both);
        assert_eq!(burn.font_family.as_deref(), Some("Picked"));
        assert_eq!(burn.suffix, marin_capture::DEFAULT_CAPTION_SUFFIX);

        let defaults = build_burn_options(CaptureCaptionMode::None, &Settings::default());
        assert_eq!(defaults.font_family.as_deref(), crate::prefs::effective_caption_font(&Settings::default()));
    }

    #[test]
    fn only_a_caption_with_text_is_burned() {
        let empty = marin_capture::Screen::default();
        assert!(!burns_caption(CaptionBurnMode::Burned, None));
        assert!(!burns_caption(CaptionBurnMode::Both, Some(&empty)));

        let white = marin_media::Rgba { r: 255, g: 255, b: 255, a: 255 };
        let run = marin_media::Run {
            x: 0,
            y: 0,
            cell: Default::default(),
            glyph: Default::default(),
            fg: white,
            bg: marin_media::Rgba { a: 0, ..white },
            glyphs: vec![marin_media::Glyph::Char('字')],
        };
        let shown = marin_capture::Screen { plane: Default::default(), runs: vec![run] };
        assert!(!burns_caption(CaptionBurnMode::None, Some(&shown)));
        assert!(burns_caption(CaptionBurnMode::Burned, Some(&shown)));
        assert!(burns_caption(CaptionBurnMode::Both, Some(&shown)));
    }

    #[test]
    fn save_notes_name_every_file_written() {
        let one = ["a.png".to_owned()];
        let both = ["a.png".to_owned(), "a_sub.png".to_owned()];
        assert_eq!(save_note(&one, false, false, 0), "保存完了: a.png");
        assert_eq!(save_note(&one, true, false, 0), "保存＆コピー完了: a.png");
        assert_eq!(save_note(&one, false, true, 0), "保存完了: a.png (字幕付き)");
        assert_eq!(save_note(&both, true, true, 0), "保存＆コピー完了: a.png + a_sub.png");
        assert_eq!(save_note(&both, false, true, 2), "保存完了: a.png + a_sub.png (プラグイン失敗 2件)");
    }

    #[test]
    fn sink_notes_say_what_was_sent() {
        assert_eq!(sink_note("Eagle", 1, false), "Eagle 完了");
        assert_eq!(sink_note("Eagle", 1, true), "Eagle 完了 (字幕あり)");
        assert_eq!(sink_note("Eagle", 2, true), "Eagle 完了 (字幕あり＋なし 2枚)");
    }

    #[test]
    fn copy_notes_mark_a_captioned_copy() {
        assert_eq!(copy_note(false), "クリップボードにコピーしました");
        assert_eq!(copy_note(true), "クリップボードにコピーしました (字幕あり)");
    }
}
