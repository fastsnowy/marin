//! Service logos for the fake: 64x36 PNGs, the size of an ARIB logo (type 5), drawn from the
//! service's position so each channel has its own colour.

/// ARIB logo type 5: 64x36.
const W: usize = 64;
const H: usize = 36;

/// A rounded tile in the service's hue with a white sun over two waves, as an RGBA PNG.
pub fn png(index: usize) -> Vec<u8> {
    let hue = (index as f32 * 0.137 + 0.55).fract();
    let (top, bottom) = (hsv(hue, 0.65, 0.95), hsv(hue, 0.85, 0.55));
    let mut rgba = Vec::with_capacity(W * H * 4);
    for y in 0..H {
        for x in 0..W {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let t = py / H as f32;
            let mut c = [0, 1, 2].map(|i| top[i] * (1.0 - t) + bottom[i] * t);
            let sun = coverage(1.0 + 7.0 - ((px - 20.0).powi(2) + (py - 15.0).powi(2)).sqrt());
            let wave = |base: f32| {
                let centre = base + 2.2 * (px / 6.0 + base).sin();
                coverage(1.6 - (py - centre).abs())
            };
            let white = sun.max(wave(24.0)).max(wave(30.0) * 0.8);
            c = c.map(|v| v + (1.0 - v) * white);
            let alpha = coverage(rounded_rect(px, py, 6.0));
            rgba.extend(c.map(|v| (v * 255.0).round() as u8));
            rgba.push((alpha * 255.0).round() as u8);
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, W as u32, H as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("PNG header into a Vec");
    writer.write_image_data(&rgba).expect("PNG data into a Vec");
    writer.finish().expect("PNG end into a Vec");
    out
}

/// Signed distance inside a W x H rectangle with corners of radius `r`; positive inside.
fn rounded_rect(x: f32, y: f32, r: f32) -> f32 {
    let dx = (r - x).max(x - (W as f32 - r)).max(0.0);
    let dy = (r - y).max(y - (H as f32 - r)).max(0.0);
    let inside = x.min(W as f32 - x).min(y).min(H as f32 - y);
    if dx > 0.0 && dy > 0.0 {
        r - (dx * dx + dy * dy).sqrt()
    } else {
        inside
    }
}

/// Distance in pixels to the share of the pixel covered: a one-pixel antialiasing ramp.
fn coverage(distance: f32) -> f32 {
    (distance + 0.5).clamp(0.0, 1.0)
}

fn hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let k = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [k(5.0), k(3.0), k(1.0)]
}

#[cfg(test)]
mod tests {
    #[test]
    fn logos_are_64x36_pngs_that_differ_per_service() {
        let a = super::png(0);
        assert_eq!(&a[1..4], b"PNG");
        // IHDR width and height.
        assert_eq!(a[16..24], [0, 0, 0, 64, 0, 0, 0, 36]);
        assert_ne!(a, super::png(1));
    }
}
