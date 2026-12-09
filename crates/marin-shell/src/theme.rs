//! The look every screen shares: colours, the type scale and corner radii.

use nsh_core::prelude::*;

/// `0xRRGGBBAA` as a colour.
pub fn c(hex: u32) -> Rgba {
    rgba(hex)
}

pub const TEXT: u32 = 0xF5F5F7FF;
pub const TEXT_2: u32 = 0xEBEBF5A3;
pub const TEXT_3: u32 = 0xEBEBF561;
/// Panels and sheets over the picture.
pub const SURFACE: u32 = 0x16171CF2;
/// Controls on a surface.
pub const FILL: u32 = 0xFFFFFF0F;
pub const FILL_HOVER: u32 = 0xFFFFFF1F;
pub const FILL_ACTIVE: u32 = 0xFFFFFF2E;
pub const BORDER: u32 = 0xFFFFFF14;
pub const ACCENT: u32 = 0x3DB2FFFF;
pub const ACCENT_SOFT: u32 = 0x3DB2FF2E;
pub const LIVE: u32 = 0xFF453AFF;
pub const WARN: u32 = 0xFFB340FF;
pub const CONTENT_BG: u32 = 0x16181EFF;
/// The player's bars over the picture.
pub const BAR: u32 = 0x0B0C10D8;

/// The type scale, in points.
pub const CAPTION: f32 = 11.;
pub const SMALL: f32 = 12.;
pub const BODY: f32 = 13.;
pub const TITLE: f32 = 17.;

/// Corner radii.
pub const R_MD: f32 = 10.;
pub const R_LG: f32 = 16.;

/// The UI font every window's text inherits ("" for the system font), and the windows that follow
/// it.
static UI_FONT: std::sync::Mutex<UiFont> = std::sync::Mutex::new(UiFont { family: String::new(), next: 0, hosts: Vec::new() });

struct UiFont {
    family: String,
    next: u64,
    hosts: Vec<(u64, nsh_engine::HostChannel)>,
}

const UI_FONT_EVENT: &str = "ui-font";

/// The family the UI font setting names: "" (the system font) when it is unset or blank.
pub fn ui_font_family(setting: Option<&str>) -> String {
    setting.map(str::trim).unwrap_or_default().to_owned()
}

/// Sets the UI font from the setting and tells every open window when it changed. Any thread.
pub fn set_ui_font(setting: Option<&str>) {
    let family = ui_font_family(setting);
    let mut f = UI_FONT.lock().unwrap();
    if f.family == family {
        return;
    }
    println!("theme: ui font {:?}", family);
    f.family = family;
    for (_, host) in &f.hosts {
        let _ = host.send(UI_FONT_EVENT, nsh_core::JsonValue::String(f.family.clone()));
    }
}

/// Sends the window behind `host` the UI font whenever it changes, until [`unfollow_ui_font`].
pub fn follow_ui_font(host: &nsh_engine::HostChannel) -> u64 {
    let mut f = UI_FONT.lock().unwrap();
    f.next += 1;
    let id = f.next;
    f.hosts.push((id, host.clone()));
    id
}

pub fn unfollow_ui_font(id: u64) {
    UI_FONT.lock().unwrap().hosts.retain(|(i, _)| *i != id);
}

/// `root` with the UI font, following changes. Each screen's root goes through this.
pub fn with_ui_font(root: View) -> View {
    let family = signal(UI_FONT.lock().unwrap().family.clone());
    on_host_event(UI_FONT_EVENT, move |e| family.set(e.as_str().unwrap_or_default().to_owned()));
    root.font_family(move || SharedString::from(family.get()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_or_unset_ui_font_is_the_system_font() {
        assert_eq!(ui_font_family(None), "");
        assert_eq!(ui_font_family(Some("  ")), "");
        assert_eq!(ui_font_family(Some(" Hiragino Sans ")), "Hiragino Sans");
    }
}
