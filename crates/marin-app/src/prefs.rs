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

/// Builds a `RecorderClient` when an external recording server is configured and valid.
pub fn recorder_client(cx: &App) -> Option<RecorderClient> {
    let s = get(cx);
    if s.recorder_kind == RecorderKind::None {
        return None;
    }
    let url = s.recorder_url.as_deref()?.trim();
    if url.is_empty() {
        return None;
    }
    RecorderClient::new(s.recorder_kind, url).ok()
}

/// Effective caption font family (`caption_font`, else `ui_font`, else OS default).
pub fn effective_caption_font(s: &Settings) -> Option<&str> {
    s.caption_font
        .as_deref()
        .filter(|f| !f.trim().is_empty())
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
}
