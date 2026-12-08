//! The user's settings, plus the `--out` override that lasts for one run.

use std::path::PathBuf;

use marin_source::{RecorderClient, RecorderKind};

use crate::state::{self, Settings};

pub struct Prefs {
    settings: Settings,
    /// `--out`, for this run only: it overrides the saved folder and is never saved.
    out_override: Option<PathBuf>,
}

impl Prefs {
    pub fn new(settings: Settings, out_override: Option<PathBuf>) -> Self {
        Prefs { settings, out_override }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Where captures go: `--out`, else the saved folder, else `~/Pictures/marin`.
    pub fn capture_dir(&self) -> PathBuf {
        resolve_capture_dir(self.out_override.as_ref(), self.settings.capture_dir.as_ref())
    }

    /// Whether `--out` decides the capture folder for this run.
    pub fn capture_dir_overridden(&self) -> bool {
        self.out_override.is_some()
    }

    /// Where recordings go: the saved folder, else `record::default_dir`.
    pub fn record_dir(&self) -> PathBuf {
        self.settings.record_dir.clone().unwrap_or_else(crate::record::default_dir)
    }

    /// Builds an EPGStation `RecorderClient` when configured and valid.
    pub fn epgstation_client(&self) -> Option<RecorderClient> {
        let url = self.settings.effective_epgstation_url()?;
        RecorderClient::new(RecorderKind::EpgStation, url).ok()
    }

    /// Builds a KonomiTV `RecorderClient` when configured and valid.
    pub fn konomitv_client(&self) -> Option<RecorderClient> {
        let url = self.settings.effective_konomitv_url()?;
        RecorderClient::new(RecorderKind::KonomiTv, url).ok()
    }

    /// Preferred client for recording reservations: EPGStation first (native Mirakurun support),
    /// falling back to KonomiTV (EDCB backend).
    pub fn reservation_client(&self) -> Option<RecorderClient> {
        self.epgstation_client().or_else(|| self.konomitv_client())
    }

    /// Builds the primary recording-playback `RecorderClient` (KonomiTV preferred for CM chapters,
    /// falling back to EPGStation).
    pub fn recorder_client(&self) -> Option<RecorderClient> {
        self.konomitv_client().or_else(|| self.epgstation_client())
    }

    /// The settings after `f`, or `None` when `f` changed nothing.
    pub fn changed(&self, f: impl FnOnce(&mut Settings)) -> Option<Settings> {
        let mut next = self.settings.clone();
        f(&mut next);
        (next != self.settings).then_some(next)
    }

    pub fn set(&mut self, settings: Settings) {
        self.settings = settings;
    }

    /// Changes the settings and saves them. Returns whether anything changed.
    pub fn edit(&mut self, f: impl FnOnce(&mut Settings)) -> bool {
        let Some(next) = self.changed(f) else { return false };
        self.settings = next;
        self.save();
        true
    }

    pub fn save(&self) {
        state::save_settings(&self.settings);
    }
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
pub fn default_caption_font_label() -> &'static str {
    DEFAULT_CAPTION_FONT.unwrap_or("システム標準")
}

/// Resolves the best available default caption font from a list of installed font family names.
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

fn resolve_capture_dir(out_override: Option<&PathBuf>, saved: Option<&PathBuf>) -> PathBuf {
    out_override.or(saved).cloned().unwrap_or_else(marin_capture::default_dir)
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

    #[test]
    fn changed_is_none_when_nothing_changed_and_the_new_settings_otherwise() {
        let mut prefs = Prefs::new(Settings::default(), None);
        assert!(prefs.changed(|_| {}).is_none());
        let next = prefs.changed(|s| s.caption_font = Some("X".into())).unwrap();
        prefs.set(next);
        assert_eq!(prefs.settings().caption_font.as_deref(), Some("X"));
        assert!(prefs.changed(|s| s.caption_font = Some("X".into())).is_none());
    }

    #[test]
    fn the_out_override_wins_and_is_reported() {
        let out = PathBuf::from("/tmp/out");
        let prefs = Prefs::new(Settings::default(), Some(out.clone()));
        assert_eq!(prefs.capture_dir(), out);
        assert!(prefs.capture_dir_overridden());
        assert!(!Prefs::new(Settings::default(), None).capture_dir_overridden());
    }
}
