//! The filters marin ships, against reference output and the frame budget.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use marin_plugins::api::{FilterSpec, Region};
use marin_plugins::filter::{Delogo, FilterChain, Logo, NativeFilter, NativeFilters, YuvFrame};
use serde_json::json;

const W: usize = 256;
const H: usize = 144;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/delogo").join(name)
}

struct Planes(Vec<u8>);

impl Planes {
    fn frame(&mut self, w: usize, h: usize) -> YuvFrame<'_> {
        let (y, chroma) = self.0.split_at_mut(w * h);
        let (u, v) = chroma.split_at_mut(w * h / 4);
        YuvFrame { width: w as u32, height: h as u32, y, u, v, y_stride: w, uv_stride: w / 2 }
    }
}

/// What reference.mjs gave the JS plugin, as `delogo`'s params.
fn reference_spec(region: Option<Region>) -> FilterSpec {
    let params = json!({ "lgd": fixture("test.lgd"), "logoIndex": 0, "strength": 80, "offsetX": -2, "offsetY": 3 });
    FilterSpec { name: "delogo".into(), params, region }
}

#[test]
fn delogo_matches_the_js_plugin_byte_for_byte() {
    let mut planes = Planes(std::fs::read(fixture("input.yuv")).unwrap());
    let expected = std::fs::read(fixture("expected.yuv")).unwrap();
    assert_ne!(planes.0, expected, "the reference changes the frame");
    let mut chain = FilterChain::default();
    chain.set("test", &[reference_spec(None)], &NativeFilters).unwrap();
    chain.apply(&mut planes.frame(W, H));
    let differing = planes.0.iter().zip(&expected).filter(|(a, b)| a != b).count();
    assert_eq!(differing, 0, "{differing} bytes differ from plugins/lgd-delogo's output");
}

#[test]
fn delogo_keeps_to_its_region() {
    let input = std::fs::read(fixture("input.yuv")).unwrap();
    let expected = std::fs::read(fixture("expected.yuv")).unwrap();
    let mut planes = Planes(input.clone());
    let region = Region { x: 0, y: 0, width: W as u32, height: 24 };
    let mut chain = FilterChain::default();
    chain.set("test", &[reference_spec(Some(region))], &NativeFilters).unwrap();
    chain.apply(&mut planes.frame(W, H));
    let (luma, chroma_rows) = (W * 24, 12);
    assert_eq!(planes.0[..luma], expected[..luma], "inside the region, as the reference");
    assert_eq!(planes.0[luma..W * H], input[luma..W * H], "below it, untouched");
    let u = W * H;
    assert_eq!(planes.0[u..u + W / 2 * chroma_rows], expected[u..u + W / 2 * chroma_rows]);
    assert_eq!(planes.0[u + W / 2 * chroma_rows..u + W * H / 4], input[u + W / 2 * chroma_rows..u + W * H / 4]);
}

#[test]
fn delogo_refuses_a_bad_logo_file_and_the_chain_reports_it() {
    let mut chain = FilterChain::default();
    let spec = FilterSpec { name: "delogo".into(), params: json!({ "lgd": fixture("input.yuv") }), region: None };
    let errors = chain.set("p", &[spec], &NativeFilters).unwrap_err();
    assert_eq!(errors, ["p: delogo: lgd: unrecognized magic header (expected ver 0.1 or ver 0.2)"]);
    assert!(chain.is_empty());
}

#[test]
fn invert_is_not_offered_outside_tests() {
    let mut chain = FilterChain::default();
    let errors = chain.set("p", &[FilterSpec { name: "invert".into(), ..Default::default() }], &NativeFilters).unwrap_err();
    assert_eq!(errors, ["p: no filter `invert`"]);
}

/// A broadcaster-sized logo, larger than most: 480×200 pixels, every pixel blended.
fn big_logo() -> Logo {
    let (width, height) = (480, 200);
    let pixels = (0..width * height).map(|i| [(300 + i % 600) as i16, 4096, 400, -200, 400, 300]).collect();
    Logo { x: 1440 - 40 - width, y: 40, width, height, pixels }
}

#[test]
#[cfg_attr(debug_assertions, ignore = "timing needs --release")]
fn delogo_on_a_1440x1080_frame_takes_under_2_ms() {
    let (w, h) = (1440, 1080);
    let mut planes = Planes((0..w * h * 3 / 2).map(|i| (16 + i % 220) as u8).collect());
    let mut filter = Delogo::new(big_logo(), 1.0, 0, 0);
    let whole = Region { x: 0, y: 0, width: w as u32, height: h as u32 };
    let mut times = Vec::new();
    for i in 0..220 {
        let start = Instant::now();
        filter.apply(&mut planes.frame(w, h), whole);
        if i >= 20 {
            times.push(start.elapsed());
        }
    }
    times.sort();
    let mean = times.iter().sum::<Duration>() / times.len() as u32;
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!(
        "delogo 1440x1080, 480x200 logo: mean {:.3} ms, p50 {:.3}, p95 {:.3}, max {:.3} ({} frames)",
        ms(mean),
        ms(times[times.len() / 2]),
        ms(times[times.len() * 95 / 100]),
        ms(times[times.len() - 1]),
        times.len()
    );
    assert!(mean < Duration::from_millis(2), "mean {mean:?}");
}
