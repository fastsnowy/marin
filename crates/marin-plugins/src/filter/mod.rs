//! Native frame filters: whole-frame work in Rust that plugins select and configure
//! (`Marin.setFilters`), the chain the video thread runs them in under a per-frame deadline, and the
//! crop and paste around a JS region processor.

mod color;
mod delogo;
mod sample;
mod sharpen;

use std::time::{Duration, Instant};

use nsh_core::JsonValue;

pub use color::Color;
pub use delogo::{Delogo, Logo, parse_lgd};
pub use sample::{SampleReply, SampleRequest, Sampler};
pub use sharpen::Sharpen;

use crate::api::{FilterSpec, Region};

/// A yuv420p frame the video pipeline lends a filter.
pub struct YuvFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a mut [u8],
    pub u: &'a mut [u8],
    pub v: &'a mut [u8],
    pub y_stride: usize,
    pub uv_stride: usize,
}

/// A filter marin ships. One instance serves one plugin's spec; it is configured again when the
/// plugin changes its parameters.
pub trait NativeFilter: Send {
    /// Takes the plugin's `params`; an error leaves the filter out of the chain.
    fn configure(&mut self, params: &JsonValue) -> Result<(), String>;
    /// Filters `region` of `frame` (already clipped to the frame), in place.
    fn apply(&mut self, frame: &mut YuvFrame<'_>, region: Region);
}

/// The filters a host offers, by name.
pub trait FilterFactory: Send + Sync {
    fn create(&self, name: &str) -> Option<Box<dyn NativeFilter>>;
}

/// The filters marin ships to plugins: `delogo`, `color` and `sharpen`.
#[derive(Default)]
pub struct NativeFilters;

impl FilterFactory for NativeFilters {
    fn create(&self, name: &str) -> Option<Box<dyn NativeFilter>> {
        match name {
            "delogo" => Some(Box::new(Delogo::default())),
            "color" => Some(Box::new(Color::default())),
            "sharpen" => Some(Box::new(Sharpen::default())),
            _ => None,
        }
    }
}

struct Active {
    plugin: String,
    name: String,
    filter: Box<dyn NativeFilter>,
    region: Option<Region>,
    /// What its last run took; it decides whether the filter fits a frame's deadline.
    cost: Duration,
}

/// A filter [`FilterChain::apply_within`] left out of a frame because it would not have finished
/// before the deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub plugin: String,
    pub name: String,
    /// What its last run took.
    pub cost: Duration,
}

/// The filters every plugin turned on, applied in the order the plugins set them.
#[derive(Default)]
pub struct FilterChain {
    active: Vec<Active>,
}

impl FilterChain {
    /// Replaces `plugin`'s filters with `specs`. A spec naming no filter, or whose parameters its
    /// filter refuses, is left out and reported; the others apply.
    pub fn set(&mut self, plugin: &str, specs: &[FilterSpec], factory: &dyn FilterFactory) -> Result<(), Vec<String>> {
        self.active.retain(|a| a.plugin != plugin);
        let mut errors = Vec::new();
        for spec in specs {
            let Some(mut filter) = factory.create(&spec.name) else {
                errors.push(format!("{plugin}: no filter `{}`", spec.name));
                continue;
            };
            if let Err(e) = filter.configure(&spec.params) {
                errors.push(format!("{plugin}: {}: {e}", spec.name));
                continue;
            }
            self.active.push(Active { plugin: plugin.to_owned(), name: spec.name.clone(), filter, region: spec.region, cost: Duration::ZERO });
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    /// Replaces `plugin`'s filters with those already configured in `built`.
    pub fn replace(&mut self, plugin: &str, built: FilterChain) {
        self.active.retain(|a| a.plugin != plugin);
        self.active.extend(built.active);
    }

    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    /// Puts each plugin's filters where `order` lists them, first to last. A plugin `order` leaves
    /// out follows those it names, by id, so the order never depends on when the plugins set
    /// them. Within one plugin the filters keep the order they were set in.
    pub fn reorder(&mut self, order: &[String]) {
        self.active.sort_by(|a, b| slot(order, &a.plugin).cmp(&slot(order, &b.plugin)));
    }

    /// Runs every filter on `frame`.
    pub fn apply(&mut self, frame: &mut YuvFrame<'_>) {
        for active in &mut self.active {
            active.run(frame);
        }
    }

    /// Runs the filters that fit in `budget`, and returns the ones left out. A filter is left out
    /// when its last run took longer than what remains of the budget; each time it is left out
    /// that cost halves, so a filter that overran once is tried again a few frames later.
    pub fn apply_within(&mut self, frame: &mut YuvFrame<'_>, budget: Duration) -> Vec<Skipped> {
        let start = Instant::now();
        let mut skipped = Vec::new();
        for active in &mut self.active {
            if active.cost > budget.saturating_sub(start.elapsed()) {
                skipped.push(Skipped { plugin: active.plugin.clone(), name: active.name.clone(), cost: active.cost });
                active.cost /= 2;
                continue;
            }
            active.run(frame);
        }
        skipped
    }
}

/// Where a plugin's filters sort: its place in `order`, or after every plugin `order` names.
fn slot<'a>(order: &[String], plugin: &'a str) -> (usize, &'a str) {
    (order.iter().position(|p| p == plugin).unwrap_or(usize::MAX), plugin)
}

impl Active {
    fn run(&mut self, frame: &mut YuvFrame<'_>) {
        let whole = Region { x: 0, y: 0, width: frame.width, height: frame.height };
        let Some(region) = clip(self.region.unwrap_or(whole), frame.width, frame.height) else { return };
        let start = Instant::now();
        self.filter.apply(frame, region);
        self.cost = start.elapsed();
    }
}

/// `region` inside a `width`×`height` frame, on even coordinates so it covers whole chroma
/// samples; `None` when nothing is left.
pub fn clip(region: Region, width: u32, height: u32) -> Option<Region> {
    let x = region.x.min(width) & !1;
    let y = region.y.min(height) & !1;
    let right = region.x.saturating_add(region.width).min(width).next_multiple_of(2).min(width & !1);
    let bottom = region.y.saturating_add(region.height).min(height).next_multiple_of(2).min(height & !1);
    (right > x && bottom > y).then(|| Region { x, y, width: right - x, height: bottom - y })
}

/// Copies `region` (clipped) of `frame` out as packed yuv420p: Y, then U, then V.
pub fn crop(frame: &YuvFrame<'_>, region: Region) -> Vec<u8> {
    let (w, h) = (region.width as usize, region.height as usize);
    let (x, y) = (region.x as usize, region.y as usize);
    let mut out = Vec::with_capacity(w * h * 3 / 2);
    for row in y..y + h {
        out.extend_from_slice(&frame.y[row * frame.y_stride + x..][..w]);
    }
    for plane in [&frame.u, &frame.v] {
        for row in y / 2..(y + h) / 2 {
            out.extend_from_slice(&plane[row * frame.uv_stride + x / 2..][..w / 2]);
        }
    }
    out
}

/// Writes packed yuv420p `data` of `region`'s size back into `frame`; refuses data of another size.
pub fn paste(frame: &mut YuvFrame<'_>, region: Region, data: &[u8]) -> Result<(), String> {
    let (w, h) = (region.width as usize, region.height as usize);
    if data.len() != w * h * 3 / 2 {
        return Err(format!("a {w}x{h} region is {} bytes, not {}", w * h * 3 / 2, data.len()));
    }
    let (x, y) = (region.x as usize, region.y as usize);
    let (luma, chroma) = data.split_at(w * h);
    for (i, row) in (y..y + h).enumerate() {
        frame.y[row * frame.y_stride + x..][..w].copy_from_slice(&luma[i * w..][..w]);
    }
    let (cw, ch) = (w / 2, h / 2);
    for (p, plane) in [&mut *frame.u, &mut *frame.v].into_iter().enumerate() {
        let src = &chroma[p * cw * ch..][..cw * ch];
        for (i, row) in (y / 2..y / 2 + ch).enumerate() {
            plane[row * frame.uv_stride + x / 2..][..cw].copy_from_slice(&src[i * cw..][..cw]);
        }
    }
    Ok(())
}

/// Test filters: `invert` (the luma of its region).
#[derive(Default)]
pub struct StubFilters;

impl FilterFactory for StubFilters {
    fn create(&self, name: &str) -> Option<Box<dyn NativeFilter>> {
        match name {
            "invert" => Some(Box::new(Invert)),
            _ => None,
        }
    }
}

struct Invert;

impl NativeFilter for Invert {
    fn configure(&mut self, params: &JsonValue) -> Result<(), String> {
        match params {
            JsonValue::Null => Ok(()),
            JsonValue::Object(map) if map.is_empty() => Ok(()),
            _ => Err("takes no parameters".into()),
        }
    }

    fn apply(&mut self, frame: &mut YuvFrame<'_>, region: Region) {
        for row in region.y..region.y + region.height {
            let start = row as usize * frame.y_stride + region.x as usize;
            for p in &mut frame.y[start..start + region.width as usize] {
                *p = 255 - *p;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Owned {
        y: Vec<u8>,
        u: Vec<u8>,
        v: Vec<u8>,
    }

    impl Owned {
        fn new(w: usize, h: usize) -> Owned {
            Owned {
                y: (0..w * h).map(|i| i as u8).collect(),
                u: vec![100; w * h / 4],
                v: vec![200; w * h / 4],
            }
        }

        fn frame(&mut self, w: u32, h: u32) -> YuvFrame<'_> {
            YuvFrame {
                width: w,
                height: h,
                y: &mut self.y,
                u: &mut self.u,
                v: &mut self.v,
                y_stride: w as usize,
                uv_stride: w as usize / 2,
            }
        }
    }

    #[test]
    fn a_selected_filter_changes_only_its_region() {
        let mut owned = Owned::new(8, 8);
        let before = owned.y.clone();
        let mut chain = FilterChain::default();
        let spec = FilterSpec { name: "invert".into(), params: JsonValue::Null, region: Some(Region { x: 2, y: 2, width: 2, height: 2 }), ..Default::default() };
        chain.set("p", &[spec], &StubFilters).unwrap();
        chain.apply(&mut owned.frame(8, 8));
        for (i, (a, b)) in before.iter().zip(&owned.y).enumerate() {
            let (x, y) = (i % 8, i / 8);
            let inside = (2..4).contains(&x) && (2..4).contains(&y);
            assert_eq!(*b, if inside { 255 - a } else { *a }, "pixel {x},{y}");
        }
    }

    #[test]
    fn the_order_puts_named_plugins_first_and_the_rest_by_id() {
        let mut chain = FilterChain::default();
        let spec = || FilterSpec { name: "invert".into(), ..Default::default() };
        chain.set("zeta", &[spec()], &StubFilters).unwrap();
        chain.set("alpha", &[spec()], &StubFilters).unwrap();
        let names = |c: &FilterChain| c.active.iter().map(|a| a.plugin.clone()).collect::<Vec<_>>();
        assert_eq!(names(&chain), ["zeta", "alpha"], "in the order they were set");
        chain.reorder(&["alpha".into()]);
        assert_eq!(names(&chain), ["alpha", "zeta"], "named first, the rest after");
        chain.reorder(&["zeta".into(), "alpha".into()]);
        assert_eq!(names(&chain), ["zeta", "alpha"]);
    }

    #[test]
    fn unknown_filters_and_bad_params_are_reported_and_left_out() {
        let mut chain = FilterChain::default();
        let specs = [
            FilterSpec { name: "nope".into(), ..Default::default() },
            FilterSpec { name: "invert".into(), params: serde_json::json!({ "x": 1 }), ..Default::default() },
        ];
        let errors = chain.set("p", &specs, &StubFilters).unwrap_err();
        assert_eq!(errors, vec!["p: no filter `nope`", "p: invert: takes no parameters"]);
        assert!(chain.is_empty());
    }

    struct Slow;

    impl FilterFactory for Slow {
        fn create(&self, name: &str) -> Option<Box<dyn NativeFilter>> {
            match name {
                "slow" => Some(Box::new(Sleep)),
                other => StubFilters.create(other),
            }
        }
    }

    struct Sleep;

    impl NativeFilter for Sleep {
        fn configure(&mut self, _: &JsonValue) -> Result<(), String> {
            Ok(())
        }

        fn apply(&mut self, _: &mut YuvFrame<'_>, _: Region) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_filter_over_the_deadline_is_skipped_and_reported_while_the_others_run() {
        let mut owned = Owned::new(8, 8);
        let mut chain = FilterChain::default();
        let specs = [FilterSpec { name: "slow".into(), ..Default::default() }, FilterSpec { name: "invert".into(), ..Default::default() }];
        chain.set("p", &specs, &Slow).unwrap();
        let budget = Duration::from_millis(8);
        let mut skipped = Vec::new();
        let mut inverted = Vec::new();
        for i in 0..4 {
            let before = owned.y[0];
            let start = Instant::now();
            let out = chain.apply_within(&mut owned.frame(8, 8), budget);
            if i == 1 || i == 2 {
                assert!(start.elapsed() < budget, "frame {i} took {:?}", start.elapsed());
            }
            inverted.push(owned.y[0] != before);
            skipped.push(out.into_iter().map(|s| s.name).collect::<Vec<_>>());
        }
        // Frame 0 learns slow's cost (20 ms). Frames 1 and 2 leave it out while that halves.
        // Frame 3 runs it again, and it uses up the budget, so invert is left out instead.
        assert_eq!(skipped, [vec![], vec!["slow"], vec!["slow"], vec!["invert"]]);
        assert_eq!(inverted, [true, true, true, false]);
    }

    #[test]
    fn a_region_crops_and_pastes_back_unchanged() {
        let mut owned = Owned::new(16, 8);
        let before = (owned.y.clone(), owned.u.clone(), owned.v.clone());
        let region = clip(Region { x: 3, y: 1, width: 7, height: 5 }, 16, 8).unwrap();
        assert_eq!(region, Region { x: 2, y: 0, width: 8, height: 6 });
        let mut frame = owned.frame(16, 8);
        let data = crop(&frame, region);
        assert_eq!(data.len(), 8 * 6 * 3 / 2);
        paste(&mut frame, region, &data).unwrap();
        assert!(paste(&mut frame, region, &data[1..]).is_err());
        assert_eq!((owned.y, owned.u, owned.v), before);
    }
}
