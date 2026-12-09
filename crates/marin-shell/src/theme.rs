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
