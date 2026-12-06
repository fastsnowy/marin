//! ARIB caption overlay: maps a decoded `Screen` onto the fitted video rectangle, drawing
//! character runs in their ARIB cells and DRCS (gaiji) patterns as cached BGRA GPU images.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use gpui::{AnyElement, Bounds, Corners, FontWeight, Hsla, Pixels, RenderImage, SharedString, Window, canvas, div, prelude::*, px, rgba};
use marin_media::{Drcs, Glyph, Rgba, Screen};

const MAX_DRCS_CACHE: usize = 128;

/// GPU image cache for rasterized DRCS (gaiji) patterns, keyed by bitmap + foreground colour.
#[derive(Default)]
pub struct CaptionCache {
    images: HashMap<(Arc<Drcs>, Rgba), Arc<RenderImage>>,
}

impl CaptionCache {
    pub fn get_or_insert(&mut self, drcs: &Arc<Drcs>, fg: Rgba, window: &mut Window) -> Option<Arc<RenderImage>> {
        let key = (drcs.clone(), fg);
        if let Some(img) = self.images.get(&key) {
            return Some(img.clone());
        }
        if self.images.len() >= MAX_DRCS_CACHE {
            self.clear(window);
        }
        let img = rasterize_drcs(drcs, fg)?;
        self.images.insert(key, img.clone());
        Some(img)
    }

    pub fn clear(&mut self, window: &mut Window) {
        for (_, img) in self.images.drain() {
            let _ = window.drop_image(img);
        }
    }
}

/// Converts a single-channel DRCS alpha pattern tinted with `fg` into a BGRA `RenderImage`.
fn rasterize_drcs(drcs: &Drcs, fg: Rgba) -> Option<Arc<RenderImage>> {
    let (w, h) = (u32::from(drcs.width), u32::from(drcs.height));
    if w == 0 || h == 0 || drcs.alpha.len() != (w * h) as usize {
        return None;
    }
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for &a in &drcs.alpha {
        let alpha = (u16::from(a) * u16::from(fg.a) / 255) as u8;
        bgra.extend_from_slice(&[fg.b, fg.g, fg.r, alpha]);
    }
    let buffer = image::RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

/// The family to set on caption glyphs: a blank name means "inherit", like `None`. The OS
/// default name (`prefs::DEFAULT_CAPTION_FONT`) becomes `installed_default`, the first default
/// candidate that is installed, so a missing TV font falls back to the next broadcast-style one.
fn caption_font_family(font_family: Option<&str>, installed_default: impl FnOnce() -> Option<&'static str>) -> Option<SharedString> {
    let family = font_family.map(str::trim).filter(|f| !f.is_empty())?;
    let family = if Some(family) == crate::prefs::DEFAULT_CAPTION_FONT { installed_default().unwrap_or(family) } else { family };
    Some(SharedString::from(family.to_owned()))
}

/// The OS default caption font that is installed, looked up once per run.
fn installed_default_font(window: &Window) -> Option<&'static str> {
    static RESOLVED: OnceLock<Option<String>> = OnceLock::new();
    RESOLVED.get_or_init(|| crate::prefs::resolve_default_caption_font(&window.text_system().all_font_names()).map(str::to_owned)).as_deref()
}

fn hsla_of(c: Rgba) -> Hsla {
    let hex = (u32::from(c.r) << 24) | (u32::from(c.g) << 16) | (u32::from(c.b) << 8) | u32::from(c.a);
    rgba(hex).into()
}

/// Renders `screen` into `target` (the fitted video bounds inside the window), with character
/// glyphs drawn in `font_family`; `None` inherits the window's font.
pub fn render_caption_with_font(
    screen: &Screen,
    target: Bounds<Pixels>,
    cache: &mut CaptionCache,
    font_family: Option<&str>,
    window: &mut Window,
) -> Option<AnyElement> {
    if screen.runs.is_empty() || screen.plane.width == 0 || screen.plane.height == 0 {
        return None;
    }
    let sx = f32::from(target.size.width) / f32::from(screen.plane.width);
    let sy = f32::from(target.size.height) / f32::from(screen.plane.height);
    if sx <= 0.0 || sy <= 0.0 {
        return None;
    }
    let font_family = caption_font_family(font_family, || installed_default_font(window));

    let ox = f32::from(target.origin.x);
    let oy = f32::from(target.origin.y);
    let mut children: Vec<AnyElement> = Vec::new();

    for run in &screen.runs {
        if run.glyphs.is_empty() {
            continue;
        }
        let cell_w = f32::from(run.cell.width) * sx;
        let cell_h = f32::from(run.cell.height) * sy;
        let glyph_w = f32::from(run.glyph.width) * sx;
        let glyph_h = f32::from(run.glyph.height) * sy;
        let run_x = ox + f32::from(run.x) * sx;
        let run_y = oy + f32::from(run.y) * sy;

        if run.bg.a > 0 {
            children.push(
                div()
                    .absolute()
                    .left(px(run_x))
                    .top(px(run_y))
                    .w(px(cell_w * run.glyphs.len() as f32))
                    .h(px(cell_h))
                    .bg(hsla_of(run.bg))
                    .into_any_element(),
            );
        }

        let fg = hsla_of(run.fg);
        let need_shadow = run.bg.a == 0;
        // Use the smaller axis scale so glyphs never collide horizontally when a 16:9 caption
        // plane is fitted onto a narrower (e.g. 4:3) video frame.
        let font_size = (f32::from(run.glyph.height) * sx.min(sy)).max(1.0);

        for (i, glyph) in run.glyphs.iter().enumerate() {
            let cx = run_x + i as f32 * cell_w;
            match glyph {
                Glyph::Char(' ' | '\u{3000}') => {}
                Glyph::Char(ch) => {
                    let s: SharedString = ch.to_string().into();
                    if need_shadow {
                        let offset = (font_size * 0.06).clamp(1.0, 2.5);
                        children.push(
                            div()
                                .absolute()
                                .left(px(cx + offset))
                                .top(px(run_y + offset))
                                .w(px(cell_w))
                                .h(px(cell_h))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(font_size))
                                .line_height(px(cell_h.max(1.0)))
                                .font_weight(FontWeight::SEMIBOLD)
                                .when_some(font_family.clone(), |d, f| d.font_family(f))
                                .text_color(rgba(0x000000CC))
                                .child(s.clone())
                                .into_any_element(),
                        );
                    }
                    children.push(
                        div()
                            .absolute()
                            .left(px(cx))
                            .top(px(run_y))
                            .w(px(cell_w))
                            .h(px(cell_h))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(font_size))
                            .line_height(px(cell_h.max(1.0)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when_some(font_family.clone(), |d, f| d.font_family(f))
                            .text_color(fg)
                            .child(s)
                            .into_any_element(),
                    );
                }
                Glyph::Drcs(drcs) => {
                    let Some(image) = cache.get_or_insert(drcs, run.fg, window) else { continue };
                    let dx = cx + (cell_w - glyph_w) * 0.5;
                    let dy = run_y + (cell_h - glyph_h) * 0.5;
                    children.push(
                        div()
                            .absolute()
                            .left(px(dx))
                            .top(px(dy))
                            .w(px(glyph_w.max(1.0)))
                            .h(px(glyph_h.max(1.0)))
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, (), window, _| {
                                        let _ = window.paint_image(bounds, bounds, Corners::default(), image.clone(), 0, false);
                                    },
                                )
                                .size_full(),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
    }

    if children.is_empty() {
        return None;
    }

    Some(div().absolute().inset_0().children(children).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterize_drcs_produces_bgra_image_and_rejects_bad_dimensions() {
        let drcs = Drcs { width: 2, height: 2, alpha: vec![0, 128, 255, 255] };
        let fg = Rgba { r: 255, g: 240, b: 0, a: 255 };
        assert!(rasterize_drcs(&drcs, fg).is_some());

        let empty = Drcs { width: 0, height: 2, alpha: vec![] };
        assert!(rasterize_drcs(&empty, fg).is_none());

        let mismatch = Drcs { width: 2, height: 2, alpha: vec![255] };
        assert!(rasterize_drcs(&mismatch, fg).is_none());
    }

    #[test]
    fn caption_font_family_ignores_blank_names() {
        let none = || None;
        assert_eq!(caption_font_family(None, none), None);
        assert_eq!(caption_font_family(Some(""), none), None);
        assert_eq!(caption_font_family(Some("   "), none), None);
        assert_eq!(caption_font_family(Some(" Hiragino Sans "), none), Some(SharedString::from("Hiragino Sans")));
    }

    #[test]
    fn the_os_default_caption_font_becomes_the_installed_candidate() {
        let Some(default) = crate::prefs::DEFAULT_CAPTION_FONT else { return };
        assert_eq!(caption_font_family(Some(default), || Some("Installed Candidate")), Some(SharedString::from("Installed Candidate")));
        assert_eq!(caption_font_family(Some(default), || None), Some(SharedString::from(default)));
        // A font the user picked is used as it is.
        assert_eq!(caption_font_family(Some("Picked"), || Some("Installed Candidate")), Some(SharedString::from("Picked")));
    }
}
