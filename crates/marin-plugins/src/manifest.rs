//! `plugin.json`: what a plugin is and which entries it has.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// A plugin's manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Logic without a view: hooks, enrichers, commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    /// A component shown in the side panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    /// A component drawn over the video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<String>,
    /// nsh capabilities the plugin declares (`network.hosts`, ...); `None` grants nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<serde_json::Value>,
}

impl Manifest {
    pub fn read(path: &Path) -> Result<Manifest, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The source entry of `surface`, if the plugin has one.
    pub fn entry(&self, surface: Surface) -> Option<&str> {
        match surface {
            Surface::Main => self.main.as_deref(),
            Surface::Panel => self.panel.as_deref(),
            Surface::Overlay => self.overlay.as_deref(),
        }
    }
}

/// Where a plugin's code runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Main,
    Panel,
    Overlay,
}

impl Surface {
    pub const ALL: [Surface; 3] = [Surface::Main, Surface::Panel, Surface::Overlay];

    /// The built bundle's file name.
    pub fn file_name(self) -> &'static str {
        match self {
            Surface::Main => "main.js",
            Surface::Panel => "panel.js",
            Surface::Overlay => "overlay.js",
        }
    }
}
