//! Capture picker logic: timeline position and frame-index math, ruler labels, caption burn
//! options and the status lines after a save, send or copy.

use marin_capture::{CaptionBurnMode, CaptionBurnOptions};
use crate::state::{CaptureCaptionMode, Settings};

/// One second at 59.94 fields per second, in 90 kHz ticks.
pub const SECOND_TICKS: i64 = 90_000;
/// Minimum timeline zoom span (~30 fields at 59.94p).
pub const MIN_TIMELINE_SPAN_MS: f64 = 500.0;

/// Visible capture timeline range `[start_ms, end_ms]` over a stream or recording domain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineViewport {
    pub start_ms: f64,
    pub end_ms: f64,
}

fn clamp_f64(val: f64, min: f64, max: f64) -> f64 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if !val.is_finite() {
        return lo;
    }
    val.max(lo).min(hi)
}

fn sanitize_domain(domain: (f64, f64)) -> (f64, f64) {
    let d_start = if domain.0.is_finite() { domain.0 } else { 0.0 };
    let d_end = if domain.1.is_finite() { domain.1.max(d_start) } else { d_start };
    (d_start, d_end)
}

impl TimelineViewport {
    pub fn new(start_ms: f64, end_ms: f64) -> Self {
        let start = if start_ms.is_finite() { start_ms } else { 0.0 };
        let end = if end_ms.is_finite() { end_ms.max(start) } else { start };
        Self { start_ms: start, end_ms: end }
    }

    pub fn span_ms(&self) -> f64 {
        let diff = self.end_ms - self.start_ms;
        if diff.is_finite() && diff > 0.0 { diff } else { 0.0 }
    }

    /// Clamps `[start_ms, end_ms]` to `domain` while preserving a minimum span of
    /// [`MIN_TIMELINE_SPAN_MS`] (or the full domain span when shorter).
    pub fn clamp_to(self, domain: (f64, f64)) -> Self {
        let (d_start, d_end) = sanitize_domain(domain);
        let domain_span = d_end - d_start;
        if !domain_span.is_finite() || domain_span <= MIN_TIMELINE_SPAN_MS {
            return Self { start_ms: d_start, end_ms: d_end };
        }
        let span = clamp_f64(self.span_ms(), MIN_TIMELINE_SPAN_MS, domain_span);
        if span >= domain_span {
            return Self { start_ms: d_start, end_ms: d_end };
        }
        let max_start = (d_end - span).max(d_start);
        let start_ms = clamp_f64(self.start_ms, d_start, max_start);
        let end_ms = (start_ms + span).min(d_end).max(start_ms);
        Self { start_ms, end_ms }
    }

    /// Maps `ms` into `0.0..=1.0` inside this viewport.
    pub fn ms_to_fraction(&self, ms: f64) -> f32 {
        let span = self.span_ms();
        if span <= 0.0 || !ms.is_finite() {
            return 0.0;
        }
        clamp_f64((ms - self.start_ms) / span, 0.0, 1.0) as f32
    }

    /// Maps a normalised viewport fraction (`0.0..=1.0`) to milliseconds.
    pub fn fraction_to_ms(&self, frac: f32) -> f64 {
        if !frac.is_finite() {
            return self.start_ms;
        }
        self.start_ms + f64::from(frac.clamp(0.0, 1.0)) * self.span_ms()
    }

    /// Zooms the viewport by `factor` (< 1 zooms in, > 1 zooms out) keeping `anchor_ms` at the
    /// same relative horizontal fraction while clamping to `domain`.
    pub fn zoom_around(self, anchor_ms: f64, factor: f64, domain: (f64, f64)) -> Self {
        let (d_start, d_end) = sanitize_domain(domain);
        let domain_span = d_end - d_start;
        if !domain_span.is_finite() || domain_span <= MIN_TIMELINE_SPAN_MS {
            return Self { start_ms: d_start, end_ms: d_end };
        }
        let span = self.span_ms();
        let t = if span > 0.0 && anchor_ms.is_finite() {
            clamp_f64((anchor_ms - self.start_ms) / span, 0.0, 1.0)
        } else {
            0.5
        };
        let factor = if factor.is_finite() && factor > 0.0 { factor } else { 1.0 };
        let new_span = clamp_f64(span.max(MIN_TIMELINE_SPAN_MS) * factor, MIN_TIMELINE_SPAN_MS, domain_span);
        if new_span >= domain_span {
            return Self { start_ms: d_start, end_ms: d_end };
        }
        let anchor = if anchor_ms.is_finite() {
            clamp_f64(anchor_ms, d_start, d_end)
        } else {
            d_start + 0.5 * domain_span
        };
        let max_start = (d_end - new_span).max(d_start);
        let new_start = clamp_f64(anchor - t * new_span, d_start, max_start);
        let end_ms = (new_start + new_span).min(d_end).max(new_start);
        Self { start_ms: new_start, end_ms }
    }

    /// Pans the viewport by `delta_ms` while clamping within `domain`.
    pub fn pan_by(self, delta_ms: f64, domain: (f64, f64)) -> Self {
        let (d_start, d_end) = sanitize_domain(domain);
        let clamped = self.clamp_to((d_start, d_end));
        let domain_span = d_end - d_start;
        let span = clamped.span_ms();
        if !domain_span.is_finite() || domain_span <= 0.0 || span >= domain_span {
            return Self { start_ms: d_start, end_ms: d_end };
        }
        let delta = if delta_ms.is_finite() { delta_ms } else { 0.0 };
        let max_start = (d_end - span).max(d_start);
        let start_ms = clamp_f64(clamped.start_ms + delta, d_start, max_start);
        let end_ms = (start_ms + span).min(d_end).max(start_ms);
        Self { start_ms, end_ms }
    }

    /// Shifts the viewport if `playhead_ms` leaves the inner `[margin_frac, 1 - margin_frac]`
    /// band, keeping smooth playback tracking inside `domain`.
    pub fn ensure_visible(self, playhead_ms: f64, margin_frac: f64, domain: (f64, f64)) -> Self {
        let (d_start, d_end) = sanitize_domain(domain);
        let clamped = self.clamp_to((d_start, d_end));
        let span = clamped.span_ms();
        let domain_span = d_end - d_start;
        if span <= 0.0 || !playhead_ms.is_finite() || span >= domain_span {
            return clamped;
        }
        let playhead = clamp_f64(playhead_ms, d_start, d_end);
        let margin = clamp_f64(margin_frac, 0.0, 0.45) * span;
        let new_start = if playhead < clamped.start_ms + margin {
            playhead - margin
        } else if playhead > clamped.end_ms - margin {
            playhead - (span - margin)
        } else {
            return clamped;
        };
        let max_start = (d_end - span).max(d_start);
        let start_ms = clamp_f64(new_start, d_start, max_start);
        let end_ms = (start_ms + span).min(d_end).max(start_ms);
        Self { start_ms, end_ms }
    }
}

/// One tick mark on the capture timecode ruler.
#[derive(Clone, Debug, PartialEq)]
pub struct RulerTick {
    pub ms: f64,
    pub frac: f32,
    pub major: bool,
    pub label: Option<String>,
}

const RULER_STEPS_MS: &[f64] = &[
    50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 15_000.0, 30_000.0, 60_000.0,
    300_000.0, 600_000.0, 1_800_000.0, 3_600_000.0, 7_200_000.0,
];

/// Computes major and minor ruler ticks for `[start_ms, end_ms]` across `width_px`.
pub fn ruler_ticks(start_ms: f64, end_ms: f64, width_px: f32) -> (f64, f64, Vec<RulerTick>) {
    let span = end_ms - start_ms;
    if !start_ms.is_finite() || !end_ms.is_finite() || !span.is_finite() || span <= 0.0 || !width_px.is_finite() || width_px <= 0.0 {
        return (1000.0, 200.0, Vec::new());
    }
    let max_major = (f64::from(width_px) / 95.0).max(2.0);
    let mut major_step = RULER_STEPS_MS
        .iter()
        .copied()
        .find(|&s| span / s <= max_major)
        .unwrap_or(*RULER_STEPS_MS.last().unwrap());
    while span / major_step > max_major && (major_step * 2.0).is_finite() {
        major_step *= 2.0;
    }
    let subdivs = match major_step as u64 {
        200 | 2000 => 4.0,
        _ => 5.0,
    };
    let minor_step = major_step / subdivs;
    if !minor_step.is_finite() || minor_step <= 0.0 {
        return (major_step, 0.0, Vec::new());
    }

    let first_f = (start_ms / minor_step).ceil();
    let last_f = (end_ms / minor_step).floor();
    if !first_f.is_finite() || !last_f.is_finite() || first_f < i64::MIN as f64 || last_f >= i64::MAX as f64 {
        return (major_step, minor_step, Vec::new());
    }
    let first_idx = first_f as i64;
    let last_idx = last_f as i64;
    let max_ticks = (max_major * subdivs).ceil() as u64 + 16;
    if first_idx > last_idx || first_idx.abs_diff(last_idx) > max_ticks {
        return (major_step, minor_step, Vec::new());
    }
    let subdivs_i = subdivs as i64;
    let mut ticks = Vec::new();
    for idx in first_idx..=last_idx {
        let ms = idx as f64 * minor_step;
        let frac = ((ms - start_ms) / span) as f32;
        if !(0.0..=1.0).contains(&frac) {
            continue;
        }
        let major = idx.rem_euclid(subdivs_i) == 0;
        let label = major.then(|| format_ruler_tick_label(ms, major_step));
        ticks.push(RulerTick { ms, frac, major, label });
    }
    (major_step, minor_step, ticks)
}

fn format_ruler_tick_label(ms: f64, major_step_ms: f64) -> String {
    if major_step_ms < 1000.0 {
        return format_smpte_timecode(ms);
    }
    let sign = if ms < -0.5 { "-" } else { "" };
    let total_secs = (ms.abs().round() as u64) / 1000;
    let (h, m, s) = (total_secs / 3600, (total_secs / 60) % 60, total_secs % 60);
    if h > 0 {
        format!("{sign}{h}:{m:02}:{s:02}")
    } else {
        format!("{sign}{m:02}:{s:02}")
    }
}

/// Formats `ms` as SMPTE-style 59.94fps timecode (`MM:SS.ff` or `H:MM:SS.ff` with frame `00..59`).
pub fn format_smpte_timecode(ms: f64) -> String {
    if !ms.is_finite() {
        return "00:00.00".to_owned();
    }
    let abs_ms = ms.abs();
    let mut total_secs = (abs_ms / 1000.0).floor() as u64;
    let rem_ms = abs_ms - total_secs as f64 * 1000.0;
    let mut frame = (rem_ms * (60.0 / 1001.0)).round() as u64;
    if frame >= 60 {
        total_secs = total_secs.saturating_add(1);
        frame = 0;
    }
    let sign = if ms < 0.0 && (total_secs > 0 || frame > 0) { "-" } else { "" };
    let (h, m, s) = (total_secs / 3600, (total_secs / 60) % 60, total_secs % 60);
    if h > 0 {
        format!("{sign}{h}:{m:02}:{s:02}.{frame:02}")
    } else {
        format!("{sign}{m:02}:{s:02}.{frame:02}")
    }
}

/// Compact badge label for the timeline zoom span (`2.0s`, `15s`, `2m`, or `全体` when showing the
/// full domain).
pub fn format_zoom_span(span_ms: f64, domain_span_ms: f64) -> String {
    if !span_ms.is_finite() || span_ms <= 0.0 {
        return "0.0s".to_owned();
    }
    if domain_span_ms.is_finite() && domain_span_ms > 0.0 && span_ms >= domain_span_ms * 0.98 {
        return "全体".to_owned();
    }
    let secs = span_ms / 1000.0;
    if secs < 9.95 {
        format!("{secs:.1}s")
    } else if secs.round() < 60.0 {
        format!("{:.0}s", secs.round())
    } else {
        let mins = secs / 60.0;
        if (mins - mins.round()).abs() < 0.05 {
            format!("{:.0}m", mins.round())
        } else {
            format!("{mins:.1}m")
        }
    }
}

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

/// The status line after a save of `names` (the clean file first, then the captioned one).
pub fn save_note(names: &[String], copied: bool, captioned: bool) -> String {
    let prefix = if copied { "保存＆コピー完了" } else { "保存完了" };
    let files = names.join(" + ");
    let tag = if captioned && names.len() == 1 { " (字幕付き)" } else { "" };
    format!("{prefix}: {files}{tag}")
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
        assert_eq!(save_note(&one, false, false), "保存完了: a.png");
        assert_eq!(save_note(&one, true, false), "保存＆コピー完了: a.png");
        assert_eq!(save_note(&one, false, true), "保存完了: a.png (字幕付き)");
        assert_eq!(save_note(&both, true, true), "保存＆コピー完了: a.png + a_sub.png");
    }

    #[test]
    fn copy_notes_mark_a_captioned_copy() {
        assert_eq!(copy_note(false), "クリップボードにコピーしました");
        assert_eq!(copy_note(true), "クリップボードにコピーしました (字幕あり)");
    }

    #[test]
    fn timeline_viewport_zoom_keeps_anchor_and_clamps_to_domain() {
        let domain = (0.0, 60_000.0);
        let vp = TimelineViewport::new(10_000.0, 30_000.0);
        assert_eq!(vp.ms_to_fraction(10_000.0), 0.0);
        assert_eq!(vp.ms_to_fraction(20_000.0), 0.5);
        assert_eq!(vp.ms_to_fraction(30_000.0), 1.0);
        assert!((vp.fraction_to_ms(0.25) - 15_000.0).abs() < 1e-6);

        let zoomed_in = vp.zoom_around(15_000.0, 0.5, domain);
        assert!((zoomed_in.span_ms() - 10_000.0).abs() < 1e-6);
        assert!((f64::from(zoomed_in.ms_to_fraction(15_000.0)) - 0.25).abs() < 1e-5);

        let min_zoom = zoomed_in.zoom_around(15_000.0, 0.01, domain);
        assert!((min_zoom.span_ms() - MIN_TIMELINE_SPAN_MS).abs() < 1e-6);

        let max_zoom = vp.zoom_around(20_000.0, 10.0, domain);
        assert_eq!(max_zoom, TimelineViewport::new(0.0, 60_000.0));
    }

    #[test]
    fn timeline_viewport_pan_and_ensure_visible_stay_in_domain() {
        let domain = (1000.0, 11_000.0);
        let vp = TimelineViewport::new(3000.0, 5000.0);
        assert_eq!(vp.pan_by(-5000.0, domain), TimelineViewport::new(1000.0, 3000.0));
        assert_eq!(vp.pan_by(10_000.0, domain), TimelineViewport::new(9000.0, 11_000.0));

        assert_eq!(vp.ensure_visible(4000.0, 0.1, domain), vp);
        let shifted = vp.ensure_visible(4950.0, 0.1, domain);
        assert!((shifted.end_ms - 5150.0).abs() < 1e-6);
        let shifted_left = vp.ensure_visible(1050.0, 0.1, domain);
        assert_eq!(shifted_left, TimelineViewport::new(1000.0, 3000.0));
    }

    #[test]
    fn ruler_ticks_choose_clean_nle_steps_and_subdivisions() {
        let (major, minor, ticks) = ruler_ticks(0.0, 10_000.0, 950.0);
        assert_eq!(major, 1000.0);
        assert_eq!(minor, 200.0);
        let majors: Vec<_> = ticks.iter().filter(|t| t.major).collect();
        assert_eq!(majors.len(), 11);
        assert_eq!(majors[0].label.as_deref(), Some("00:00"));
        assert_eq!(majors[5].label.as_deref(), Some("00:05"));

        let (sub_major, sub_minor, sub_ticks) = ruler_ticks(0.0, 1_000.0, 950.0);
        assert_eq!(sub_major, 100.0);
        assert_eq!(sub_minor, 20.0);
        assert!(sub_ticks.iter().any(|t| t.major && t.label.as_deref() == Some("00:00.30")));

        // 4-hour recording (14_400_000 ms) picks 30-minute major ticks with bounded tick count.
        let (long_major, _, long_ticks) = ruler_ticks(0.0, 14_400_000.0, 950.0);
        assert_eq!(long_major, 1_800_000.0);
        let long_majors = long_ticks.iter().filter(|t| t.major).count();
        assert!(long_majors <= 11 && long_ticks.len() <= 60, "majors={long_majors} total={}", long_ticks.len());

        // Extreme finite span scales major_step dynamically without hanging or panicking.
        let (huge_major, _, huge_ticks) = ruler_ticks(0.0, 1e15, 950.0);
        assert!(huge_major > 7_200_000.0 && huge_major.is_finite());
        assert!(huge_ticks.len() <= 64, "huge span produced {} ticks", huge_ticks.len());
    }

    #[test]
    fn smpte_timecode_and_zoom_span_formatting() {
        assert_eq!(format_smpte_timecode(0.0), "00:00.00");
        assert_eq!(format_smpte_timecode(-0.0), "00:00.00");
        assert_eq!(format_smpte_timecode(-0.1), "00:00.00");
        assert_eq!(format_smpte_timecode(500.0), "00:00.30");
        assert_eq!(format_smpte_timecode(1000.0), "00:01.00");
        assert_eq!(format_smpte_timecode(65_000.0), "01:05.00");
        assert_eq!(format_smpte_timecode(3_661_000.0), "1:01:01.00");
        assert_eq!(format_smpte_timecode(-1000.0), "-00:01.00");

        // Consecutive 59.94p field steps must advance 00..59 with zero duplicates or skips.
        for i in 0..60u64 {
            let ms = i as f64 * (1001.0 / 60.0);
            assert_eq!(format_smpte_timecode(ms), format!("00:00.{i:02}"), "field {i}");
        }

        assert_eq!(format_zoom_span(60_000.0, 60_000.0), "全体");
        assert_eq!(format_zoom_span(2000.0, 60_000.0), "2.0s");
        assert_eq!(format_zoom_span(15_000.0, 60_000.0), "15s");
        assert_eq!(format_zoom_span(59_600.0, 300_000.0), "1m");
        assert_eq!(format_zoom_span(90_000.0, 300_000.0), "1.5m");
        assert_eq!(format_zoom_span(f64::NAN, 60_000.0), "0.0s");
        assert_eq!(format_zoom_span(-100.0, 60_000.0), "0.0s");
    }

    #[test]
    fn pan_by_enforces_min_timeline_span_consistently() {
        let domain = (1000.0, 11_000.0);
        let narrow = TimelineViewport::new(3000.0, 3100.0);
        let panned = narrow.pan_by(500.0, domain);
        assert_eq!(panned, TimelineViewport::new(3500.0, 3500.0 + MIN_TIMELINE_SPAN_MS));
    }

    #[test]
    fn timeline_viewport_full_zoom_with_negative_b_frame_oldest_never_panics_on_ulp_drift() {
        // Live streams with leading B-frames have negative `oldest` ticks (e.g. -6006 / 90.0 =
        // -66.73333333333333 ms) and large positive `live` ticks (e.g. 20_479_401 / 90.0 ms),
        // where IEEE-754 `d_end - (d_end - d_start)` rounds 1 ULP below `d_start`.
        let domain = (-6006.0 / 90.0, 20_479_401.0 / 90.0);
        assert!(
            domain.1 - (domain.1 - domain.0) < domain.0,
            "reproduces IEEE-754 d_end - domain_span < d_start"
        );
        let mut vp = TimelineViewport::new(220_000.0, 222_000.0);
        for _ in 0..20 {
            vp = vp.zoom_around(221_000.0, 1.65, domain);
        }
        assert_eq!(vp, TimelineViewport::new(domain.0, domain.1));
        assert_eq!(vp.clamp_to(domain), TimelineViewport::new(domain.0, domain.1));
        assert_eq!(vp.pan_by(-5000.0, domain), TimelineViewport::new(domain.0, domain.1));
        assert_eq!(vp.pan_by(5000.0, domain), TimelineViewport::new(domain.0, domain.1));
        assert_eq!(vp.ensure_visible(domain.0, 0.08, domain), TimelineViewport::new(domain.0, domain.1));

        // Non-finite inputs must also degrade cleanly without panicking.
        let nan_vp = vp.zoom_around(f64::NAN, f64::NAN, (f64::NAN, f64::INFINITY));
        assert!(nan_vp.start_ms.is_finite() && nan_vp.end_ms.is_finite());
    }
}
