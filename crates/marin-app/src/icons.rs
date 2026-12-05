//! Lucide icons (ISC, assets/icons/LICENSE) compiled into the binary and served to GPUI's SVG
//! renderer, which draws each one as a mask in the element's text colour.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

macro_rules! icons {
    ($($variant:ident => $file:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon { $($variant),* }

        impl Icon {
            pub fn path(self) -> &'static str {
                match self { $(Icon::$variant => concat!("icons/", $file, ".svg")),* }
            }
        }

        const FILES: &[(&str, &[u8])] = &[
            $((concat!("icons/", $file, ".svg"), include_bytes!(concat!("../assets/icons/", $file, ".svg")))),*
        ];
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
    Record => "circle-dot",
    Settings => "settings",
    Maximize => "maximize",
    Minimize => "minimize",
    Pin => "pin",
    Close => "x",
    Minus => "minus",
    Square => "square",
    ChevronDown => "chevron-down",
    Save => "save",
    Copy => "copy",
    Check => "check",
    Search => "search",
    ArrowUp => "arrow-up",
    ArrowDown => "arrow-down",
    Plugin => "puzzle",
    Network => "globe",
    Storage => "hard-drive",
    Image => "image",
    Info => "info",
    Alert => "circle-alert",
    Enricher => "sparkles",
    Sink => "send",
    Processor => "wand-sparkles",
    FolderOpen => "folder-open",
    Download => "download",
    FilePlus => "file-plus",
    Paste => "clipboard-paste",
    Sliders => "sliders-horizontal",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
    ChevronsLeft => "chevrons-left",
    ChevronsRight => "chevrons-right",
    RadioTower => "radio-tower",
    ListFilter => "list-filter",
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(p, _)| *p == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(FILES.iter().filter(|(p, _)| p.starts_with(path)).map(|(p, _)| SharedString::from(*p)).collect())
    }
}
