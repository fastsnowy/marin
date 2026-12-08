//! The settings as an app global, so every window reads and changes the same copy. A change goes
//! through `edit`, which saves the file and notifies the views observing `Prefs`.
//!
//! `cx.global_mut` notifies every observer, so nothing here may run from a render or a per-frame
//! poll.

use std::path::PathBuf;

use gpui::{App, Global};
pub use marin_player_core::prefs::{
    DEFAULT_CAPTION_FONT, default_caption_font_label, effective_caption_font, resolve_default_caption_font,
};
use marin_source::RecorderClient;

use crate::state::{self, Settings};

pub struct Prefs(pub marin_player_core::prefs::Prefs);

impl Global for Prefs {}

pub fn init(settings: Settings, out_override: Option<PathBuf>, cx: &mut App) {
    cx.set_global(Prefs(marin_player_core::prefs::Prefs::new(settings, out_override)));
}

fn prefs(cx: &App) -> &marin_player_core::prefs::Prefs {
    &cx.global::<Prefs>().0
}

pub fn get(cx: &App) -> &Settings {
    prefs(cx).settings()
}

pub fn capture_dir(cx: &App) -> PathBuf {
    prefs(cx).capture_dir()
}

pub fn record_dir(cx: &App) -> PathBuf {
    prefs(cx).record_dir()
}

pub fn epgstation_client(cx: &App) -> Option<RecorderClient> {
    prefs(cx).epgstation_client()
}

pub fn konomitv_client(cx: &App) -> Option<RecorderClient> {
    prefs(cx).konomitv_client()
}

pub fn reservation_client(cx: &App) -> Option<RecorderClient> {
    prefs(cx).reservation_client()
}

pub fn recorder_client(cx: &App) -> Option<RecorderClient> {
    prefs(cx).recorder_client()
}

pub fn capture_dir_overridden(cx: &App) -> bool {
    prefs(cx).capture_dir_overridden()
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
    prefs(cx).save();
}

fn change(cx: &mut App, f: impl FnOnce(&mut Settings)) -> Option<&Settings> {
    let next = prefs(cx).changed(f)?;
    let prefs = &mut cx.global_mut::<Prefs>().0;
    prefs.set(next);
    Some(prefs.settings())
}
