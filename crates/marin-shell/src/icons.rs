//! Lucide icons (ISC, assets/icons/LICENSE) compiled into the binary, drawn in the element's text
//! colour (`currentColor`).

use marin_player_core::state::ToolbarItem;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

macro_rules! icons {
    ($($(#[$meta:meta])* $variant:ident => $file:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($(#[$meta])* $variant),* }

        impl Icon {
            pub fn markup(self) -> &'static str {
                match self { $(Icon::$variant => include_str!(concat!("../assets/icons/", $file, ".svg"))),* }
            }
        }
    };
}

icons! {
    Play => "play",
    Pause => "pause",
    Back => "rotate-ccw",
    Forward => "rotate-cw",
    Volume => "volume-2",
    VolumeLow => "volume-1",
    Muted => "volume-x",
    Channels => "tv",
    Guide => "calendar-days",
    Camera => "camera",
    Aperture => "aperture",
    Record => "circle-dot",
    Settings => "settings",
    Maximize => "maximize",
    Pin => "pin",
    Close => "x",
    #[cfg_attr(not(windows), allow(dead_code))]
    Minimize => "minus",
    Square => "square",
    Check => "check",
    Info => "info",
    Alert => "circle-alert",
    FolderOpen => "folder-open",
    Sliders => "sliders-horizontal",
    ChevronsLeft => "chevrons-left",
    ChevronsRight => "chevrons-right",
    Storage => "hard-drive",
    Network => "globe",
    Plugin => "puzzle",
    Image => "image",
    RadioTower => "radio-tower",
    FilePlus => "file-plus",
    Grip => "grip-vertical",
    ChevronDown => "chevron-down",
    Search => "search",
    Copy => "copy",
    Save => "save",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
}

pub fn icon(icon: Icon, size: f32, color: u32) -> impl IntoElement {
    svg(ImageSrc::svg_markup(icon.markup())).w(px(size)).h(px(size)).flex_none().text_color(crate::theme::c(color))
}

pub fn toolbar_icon(item: ToolbarItem) -> Icon {
    match item {
        ToolbarItem::Tracks => Icon::Sliders,
        ToolbarItem::Channels => Icon::Channels,
        ToolbarItem::Guide => Icon::Guide,
        ToolbarItem::Library => Icon::Storage,
        ToolbarItem::OpenFile => Icon::FolderOpen,
        ToolbarItem::Info => Icon::Info,
        ToolbarItem::Plugins => Icon::Plugin,
        ToolbarItem::Record => Icon::Record,
        ToolbarItem::Capture => Icon::Camera,
        ToolbarItem::QuickCapture => Icon::Aperture,
        ToolbarItem::Settings => Icon::Settings,
        ToolbarItem::AlwaysOnTop => Icon::Pin,
        ToolbarItem::Fullscreen => Icon::Maximize,
    }
}
