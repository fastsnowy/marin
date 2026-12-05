//! Sample overlay plugin: shows the current service, program name, and elapsed playback
//! time (`mm:ss`) in a configurable corner badge.

use std::sync::OnceLock;

use marin_plugin::overlay::exports::marin::plugin::overlay::{self as api, Corner, OverlayItem};
use marin_plugin::overlay;
use marin_plugin::types::ProgramInfo;
use serde::Deserialize;

const ACCENT_RGBA: u32 = 0x3DB2_FFFF;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default = "default_corner")]
    corner: String,
    #[serde(default = "default_show_elapsed")]
    show_elapsed: bool,
}

fn default_corner() -> String {
    "top-right".into()
}

fn default_show_elapsed() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            corner: default_corner(),
            show_elapsed: default_show_elapsed(),
        }
    }
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();

struct ProgramHud;

impl overlay::Guest for ProgramHud {
    fn configure(settings: String) -> Result<(), String> {
        let parsed: Settings =
            serde_json::from_str(&settings).map_err(|e| format!("settings: {e}"))?;
        parse_corner(&parsed.corner)?;
        SETTINGS
            .set(parsed)
            .map_err(|_| "configured twice".to_string())
    }
}

impl api::Guest for ProgramHud {
    fn render(
        id: String,
        program: ProgramInfo,
        elapsed_ms: u64,
    ) -> Result<Vec<OverlayItem>, String> {
        if id != "hud" {
            return Err(format!("unknown extension {id:?}"));
        }
        let settings = SETTINGS.get().ok_or("not configured")?;
        Ok(build_items(settings, &program, elapsed_ms))
    }
}

fn parse_corner(s: &str) -> Result<Corner, String> {
    match s.trim() {
        "top-left" => Ok(Corner::TopLeft),
        "top-right" => Ok(Corner::TopRight),
        "bottom-left" => Ok(Corner::BottomLeft),
        "bottom-right" => Ok(Corner::BottomRight),
        other => Err(format!(
            "invalid corner {other:?} (expected top-left, top-right, bottom-left, or bottom-right)"
        )),
    }
}

fn format_elapsed(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

fn build_items(settings: &Settings, program: &ProgramInfo, elapsed_ms: u64) -> Vec<OverlayItem> {
    let corner = parse_corner(&settings.corner).unwrap_or(Corner::TopRight);
    let elapsed = settings.show_elapsed.then(|| format_elapsed(elapsed_ms));
    let name = program
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let service = program
        .service
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (text, subtext) = match (name, service, elapsed) {
        (Some(name), Some(service), Some(elapsed)) => {
            (name.to_string(), Some(format!("{service} · {elapsed}")))
        }
        (Some(name), Some(service), None) => (name.to_string(), Some(service.to_string())),
        (Some(name), None, Some(elapsed)) => (name.to_string(), Some(elapsed)),
        (Some(name), None, None) => (name.to_string(), None),
        (None, Some(service), Some(elapsed)) => (service.to_string(), Some(elapsed)),
        (None, Some(service), None) => (service.to_string(), None),
        (None, None, Some(elapsed)) => (elapsed, None),
        (None, None, None) => return Vec::new(),
    };

    vec![OverlayItem {
        corner,
        text,
        subtext,
        accent_rgba: Some(ACCENT_RGBA),
    }]
}

overlay::export_overlay!(ProgramHud);

#[cfg(test)]
mod tests {
    use super::*;

    fn prog(service: Option<&str>, name: Option<&str>) -> ProgramInfo {
        ProgramInfo {
            name: name.map(Into::into),
            service: service.map(Into::into),
            broadcast_time: None,
        }
    }

    #[test]
    fn formats_elapsed_as_mm_ss() {
        assert_eq!(format_elapsed(0), "00:00");
        assert_eq!(format_elapsed(5_999), "00:05");
        assert_eq!(format_elapsed(65_000), "01:05");
        assert_eq!(format_elapsed(3_661_000), "61:01");
    }

    #[test]
    fn renders_program_service_and_elapsed() {
        let settings = Settings::default();
        let items = build_items(
            &settings,
            &prog(Some("マリンテレビ"), Some("灯台守のマリン #7")),
            125_000,
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].corner, Corner::TopRight);
        assert_eq!(items[0].text, "灯台守のマリン #7");
        assert_eq!(items[0].subtext.as_deref(), Some("マリンテレビ · 02:05"));
        assert_eq!(items[0].accent_rgba, Some(ACCENT_RGBA));
    }

    #[test]
    fn respects_corner_and_show_elapsed_settings() {
        let settings = Settings {
            corner: "bottom-left".into(),
            show_elapsed: false,
        };
        let items = build_items(
            &settings,
            &prog(Some("マリンテレビ"), Some("ニュース7")),
            90_000,
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].corner, Corner::BottomLeft);
        assert_eq!(items[0].text, "ニュース7");
        assert_eq!(items[0].subtext.as_deref(), Some("マリンテレビ"));
    }

    #[test]
    fn handles_blanked_program_info() {
        let settings = Settings::default();
        let items = build_items(&settings, &prog(None, None), 42_000);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "00:42");
        assert_eq!(items[0].subtext, None);

        let hidden = Settings {
            corner: "top-left".into(),
            show_elapsed: false,
        };
        assert!(build_items(&hidden, &prog(None, None), 42_000).is_empty());
    }

    #[test]
    fn rejects_invalid_corner() {
        assert!(parse_corner("center").is_err());
        assert_eq!(parse_corner("top-left").unwrap(), Corner::TopLeft);
        assert_eq!(parse_corner("bottom-right").unwrap(), Corner::BottomRight);
    }
}
