//! The app-wide state every window shares: the settings and the installed plugins.

use std::path::PathBuf;
use std::sync::Arc;

use marin_plugin_host::{Host, PluginId, StepRef};

use crate::plugins::{self, PluginView, Plugins};
use crate::prefs::Prefs;
use crate::state::Settings;

pub struct AppState {
    pub prefs: Prefs,
    pub plugins: Plugins,
}

impl AppState {
    /// Starts loading the plugins `settings` enables in the background.
    pub fn new(settings: Settings, out_override: Option<PathBuf>) -> Self {
        let plugins = Plugins::load(settings.enabled_plugins.clone());
        AppState { prefs: Prefs::new(settings, out_override), plugins }
    }

    pub fn settings(&self) -> &Settings {
        self.prefs.settings()
    }

    pub fn host(&self) -> Option<Arc<Host>> {
        self.plugins.host()
    }

    /// Loads the plugins folder again with the plugins the settings enable.
    pub fn reload_plugins(&mut self) {
        let enabled = self.prefs.settings().enabled_plugins.clone();
        self.plugins.reload(enabled);
    }

    /// Turns a whole plugin on or off in the background, and remembers the choice.
    pub fn set_plugin_enabled(&mut self, id: &PluginId, on: bool) {
        self.prefs.edit(|s| plugins::set_enabled(s, id, on));
        if let Some(host) = self.host() {
            plugins::request_toggle(host, id, on);
        }
    }

    /// Toggles `step` in the saved pipeline. Returns whether it is on now.
    pub fn toggle_step(&mut self, plugin: &PluginView, step: &StepRef) -> bool {
        let mut on = false;
        self.prefs.edit(|s| on = plugins::toggle(&mut s.pipeline, plugin, step.clone()));
        on
    }
}
