//! The settings as an app global, so every window reads and changes the same copy. A change goes
//! through `edit`, which saves the file and notifies the views observing `Prefs`.
//!
//! `cx.global_mut` notifies every observer, so nothing here may run from a render or a per-frame
//! poll.

use std::path::PathBuf;

use gpui::{App, Global};
use marin_source::{RecorderClient, RecorderKind};

use crate::state::{self, Settings};

pub struct Prefs {
    settings: Settings,
    /// `--out`, for this run only: it overrides the saved folder and is never saved.
    out_override: Option<PathBuf>,
}

impl Global for Prefs {}

pub fn init(settings: Settings, out_override: Option<PathBuf>, cx: &mut App) {
    cx.set_global(Prefs { settings, out_override });
}

pub fn get(cx: &App) -> &Settings {
    &cx.global::<Prefs>().settings
}

/// Where captures go: `--out`, else the saved folder, else `~/Pictures/marin`.
pub fn capture_dir(cx: &App) -> PathBuf {
    let prefs = cx.global::<Prefs>();
    resolve_capture_dir(prefs.out_override.as_ref(), prefs.settings.capture_dir.as_ref())
}

/// Where recordings go: the saved folder, else `record::default_dir`.
pub fn record_dir(cx: &App) -> PathBuf {
    get(cx).record_dir.clone().unwrap_or_else(crate::record::default_dir)
}

/// Builds an EPGStation `RecorderClient` when configured and valid.
pub fn epgstation_client(cx: &App) -> Option<RecorderClient> {
    let url = get(cx).effective_epgstation_url()?;
    RecorderClient::new(RecorderKind::EpgStation, url).ok()
}

/// Builds a KonomiTV `RecorderClient` when configured and valid.
pub fn konomitv_client(cx: &App) -> Option<RecorderClient> {
    let url = get(cx).effective_konomitv_url()?;
    RecorderClient::new(RecorderKind::KonomiTv, url).ok()
}

/// Preferred client for recording reservations: EPGStation first (native Mirakurun support),
/// falling back to KonomiTV (EDCB backend).
#[allow(dead_code)] // wired in Wave 1 UI workers
pub fn reservation_client(cx: &App) -> Option<RecorderClient> {
    epgstation_client(cx).or_else(|| konomitv_client(cx))
}

/// Builds the primary recording-playback `RecorderClient` (KonomiTV preferred for CM chapters,
/// falling back to EPGStation).
pub fn recorder_client(cx: &App) -> Option<RecorderClient> {
    konomitv_client(cx).or_else(|| epgstation_client(cx))
}

/// OS default broadcast-style caption font candidates (in priority order).
pub const DEFAULT_CAPTION_FONT_CANDIDATES: &[&str] = if cfg!(windows) {
    &["Windows TV 丸ゴシック", "BIZ UDPGothic", "Yu Gothic UI", "Meiryo"]
} else if cfg!(target_os = "macos") {
    &["Hiragino Maru Gothic ProN", "Hiragino Sans"]
} else {
    &["Noto Sans CJK JP", "Noto Sans JP"]
};

/// Primary OS default caption font name used when `Settings::caption_font` is `None`.
pub const DEFAULT_CAPTION_FONT: Option<&str> = if cfg!(windows) {
    Some("Windows TV 丸ゴシック")
} else if cfg!(target_os = "macos") {
    Some("Hiragino Maru Gothic ProN")
} else {
    None
};

/// Human-readable label for the OS default caption font shown in Settings.
#[allow(dead_code)] // wired in Wave 1 UI workers
pub fn default_caption_font_label() -> &'static str {
    DEFAULT_CAPTION_FONT.unwrap_or("システム標準")
}

/// Resolves the best available default caption font from a list of installed font family names.
#[allow(dead_code)] // wired in Wave 1 UI workers
pub fn resolve_default_caption_font(installed: &[String]) -> Option<&str> {
    for candidate in DEFAULT_CAPTION_FONT_CANDIDATES {
        if let Some(hit) = installed.iter().find(|f| f.eq_ignore_ascii_case(candidate)) {
            return Some(hit.as_str());
        }
    }
    DEFAULT_CAPTION_FONT
}

/// Effective caption font family (`caption_font`, else OS TV default font, else `ui_font`).
pub fn effective_caption_font(s: &Settings) -> Option<&str> {
    s.caption_font
        .as_deref()
        .filter(|f| !f.trim().is_empty())
        .or(DEFAULT_CAPTION_FONT)
        .or_else(|| s.ui_font.as_deref().filter(|f| !f.trim().is_empty()))
}

/// Whether `--out` decides the capture folder for this run.
pub fn capture_dir_overridden(cx: &App) -> bool {
    cx.global::<Prefs>().out_override.is_some()
}

fn resolve_capture_dir(out_override: Option<&PathBuf>, saved: Option<&PathBuf>) -> PathBuf {
    out_override.or(saved).cloned().unwrap_or_else(marin_capture::default_dir)
}

/// Changes the settings and saves them. Observers hear of it only when something changed.
pub fn edit(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    if let Some(settings) = change(cx, f) {
        state::save_settings(settings);
    }
}

/// `edit` without saving, for a slider while it is dragged; `save` when it is let go.
pub fn edit_unsaved(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    change(cx, f);
}

pub fn save(cx: &App) {
    state::save_settings(get(cx));
}

fn change(cx: &mut App, f: impl FnOnce(&mut Settings)) -> Option<&Settings> {
    let mut next = get(cx).clone();
    f(&mut next);
    if next == *get(cx) {
        return None;
    }
    let prefs = cx.global_mut::<Prefs>();
    prefs.settings = next;
    Some(&prefs.settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_flag_beats_the_saved_folder_which_beats_the_default() {
        let out = PathBuf::from("/tmp/out");
        let saved = PathBuf::from("/tmp/saved");
        assert_eq!(resolve_capture_dir(Some(&out), Some(&saved)), out);
        assert_eq!(resolve_capture_dir(None, Some(&saved)), saved);
        assert_eq!(resolve_capture_dir(None, None), marin_capture::default_dir());
    }

    #[test]
    fn effective_caption_font_prefers_explicit_then_os_default() {
        let defaults = Settings::default();
        assert_eq!(effective_caption_font(&defaults), DEFAULT_CAPTION_FONT);

        let custom = Settings { caption_font: Some("CustomFont".into()), ..Settings::default() };
        assert_eq!(effective_caption_font(&custom), Some("CustomFont"));
    }
}
