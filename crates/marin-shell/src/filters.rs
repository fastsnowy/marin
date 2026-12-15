//! The native filters plugins turn on (`Marin.setFilters`): run on each frame on the video thread
//! before it is shown, within a per-frame deadline, and on the frames captures decode.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use marin_media::VideoFrame;
use marin_plugins::api::{FilterScope, FilterSpec};
use marin_plugins::filter::{FilterChain, NativeFilters, Sampler, Skipped, YuvFrame};

/// What the filters may take of one frame on the video thread. Half a field period at 59.94 fps,
/// so decoding and drawing keep the other half.
pub const BUDGET: Duration = Duration::from_micros(8_300);

/// Every plugin's filters, in the order the user set for the plugins in the settings' プラグイン
/// page.
#[derive(Default)]
pub struct Filters {
    /// Some filter runs on the frames shown.
    on: AtomicBool,
    /// Some filter runs on captures.
    capture_on: AtomicBool,
    generation: AtomicU64,
    /// Plugin ids, first to last, as `host.json` keeps the enabled plugins. A plugin left out
    /// follows the others by id, so the order never depends on when a plugin called `setFilters`.
    order: Mutex<Vec<String>>,
    specs: Mutex<Vec<(String, Vec<FilterSpec>)>>,
    playing: Mutex<FilterChain>,
    meter: Mutex<Meter>,
    /// Copies of frames plugins asked for, taken before the filters.
    pub sampler: Sampler,
}

impl Filters {
    /// Replaces `plugin`'s filters with `specs`. Specs naming no filter, or whose parameters their
    /// filter refuses, are left out and returned as errors.
    pub fn set(&self, plugin: &str, specs: Vec<FilterSpec>) -> Result<(), Vec<String>> {
        let (shown, captured): (Vec<FilterSpec>, Vec<FilterSpec>) = specs.iter().cloned().partition(|s| s.scope.covers(FilterScope::Playback));
        // Build and configure filters (including any `.lgd` disk I/O) before taking the video-thread locks.
        let mut built = FilterChain::default();
        let mut errors = built.set(plugin, &shown, &NativeFilters).err().unwrap_or_default();
        // Specs that skip playback are configured here only to report their errors.
        errors.extend(FilterChain::default().set(plugin, &captured, &NativeFilters).err().unwrap_or_default());

        let order = self.order.lock().unwrap().clone();
        let mut all = self.specs.lock().unwrap();
        all.retain(|(p, _)| p != plugin);
        if !specs.is_empty() {
            all.push((plugin.to_owned(), specs));
        }
        all.sort_by(|(a, _), (b, _)| rank(&order, a).cmp(&rank(&order, b)));
        let mut playing = self.playing.lock().unwrap();
        playing.replace(plugin, built);
        playing.reorder(&order);
        let on = !playing.is_empty();
        drop(playing);
        let capture_on = all.iter().flat_map(|(_, s)| s).any(|s| s.scope.covers(FilterScope::Capture));
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.on.store(on, Ordering::Release);
        self.capture_on.store(capture_on, Ordering::Release);
        let names: Vec<_> = all.iter().flat_map(|(p, s)| s.iter().map(move |s| format!("{p}/{}", s.name))).collect();
        println!("filters: set {plugin} active=[{}] errors={errors:?}", names.join(","));
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    /// Sets the order the plugins' filters run in: the ids named run first, the rest follow by id.
    /// Reorders what already runs, and the captures build their chain in it from then on.
    pub fn set_plugin_order(&self, order: Vec<String>) {
        *self.order.lock().unwrap() = order.clone();
        self.specs.lock().unwrap().sort_by(|(a, _), (b, _)| rank(&order, a).cmp(&rank(&order, b)));
        self.playing.lock().unwrap().reorder(&order);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// The order the plugins' filters run in (`host.json`).
    pub fn plugin_order(&self) -> Vec<String> {
        self.order.lock().unwrap().clone()
    }

    /// Runs the filters on a frame about to be shown, leaving out those that would overrun
    /// [`BUDGET`]. With no filter on, the frame is not touched.
    /// The plugins' JS region processors run after them, with what is left of the budget.
    pub fn play(&self, frame: &mut VideoFrame) {
        let pts_ms = frame.pts.ticks() as f64 / 90.0;
        self.sampler.offer(&yuv(frame), pts_ms);
        let regions = crate::plugins::host().filter(|h| h.has_regions());
        if !self.on.load(Ordering::Acquire) && regions.is_none() {
            return;
        }
        let start = Instant::now();
        if self.on.load(Ordering::Acquire) {
            let skipped = self.playing.lock().unwrap().apply_within(&mut yuv(frame), BUDGET);
            self.meter.lock().unwrap().add(start.elapsed(), &skipped);
        }
        if let Some(host) = regions {
            host.process_regions(&mut yuv(frame), BUDGET.saturating_sub(start.elapsed()));
        }
    }

    /// Bumped each time a plugin changes its filters.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// What captures run their frames through: the filters whose scope covers captures, with no
    /// deadline, in a chain of their own so a capture never holds up playback.
    pub fn capture_filter(self: &Arc<Self>) -> marin_capture::FrameFilter {
        let filters = self.clone();
        let chain = Mutex::new((u64::MAX, FilterChain::default()));
        Arc::new(move |frame: &mut VideoFrame| {
            if !filters.capture_on.load(Ordering::Acquire) {
                return;
            }
            let mut chain = chain.lock().unwrap();
            let generation = filters.generation.load(Ordering::Acquire);
            if chain.0 != generation {
                let specs = filters.specs.lock().unwrap().clone();
                *chain = (generation, build(&specs, FilterScope::Capture));
            }
            chain.1.apply(&mut yuv(frame));
        })
    }
}

/// Reads `FilterSpec[]` as JSON from `path`: `--filters`, which turns filters on without a plugin.
pub fn load(path: &Path) -> Result<Vec<FilterSpec>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Where a plugin's filters sort: its place in `order` (`host.json`), and the plugins `order`
/// leaves out after them, by id.
pub(crate) fn rank<'a>(order: &[String], plugin: &'a str) -> (usize, &'a str) {
    (order.iter().position(|p| p == plugin).unwrap_or(usize::MAX), plugin)
}

/// The chain of `all` that runs on frames of `stage`.
fn build(all: &[(String, Vec<FilterSpec>)], stage: FilterScope) -> FilterChain {
    let mut chain = FilterChain::default();
    for (p, specs) in all {
        let specs: Vec<FilterSpec> = specs.iter().filter(|s| s.scope.covers(stage)).cloned().collect();
        let _ = chain.set(p, &specs, &NativeFilters);
    }
    chain
}

fn yuv(frame: &mut VideoFrame) -> YuvFrame<'_> {
    let [y, u, v] = &mut frame.planes;
    YuvFrame {
        width: frame.width,
        height: frame.height,
        y: &mut y.data,
        u: &mut u.data,
        v: &mut v.data,
        y_stride: y.stride,
        uv_stride: u.stride,
    }
}

/// One line a second of what the filters took on the video thread, next to the player's meter.
#[derive(Default)]
struct Meter {
    since: Option<Instant>,
    frames: u32,
    total: Duration,
    max: Duration,
    skipped: u32,
    over: Vec<String>,
}

impl Meter {
    fn add(&mut self, took: Duration, skipped: &[Skipped]) {
        let since = *self.since.get_or_insert_with(Instant::now);
        self.frames += 1;
        self.total += took;
        self.max = self.max.max(took);
        self.skipped += skipped.len() as u32;
        for s in skipped {
            let name = format!("{}/{}({:.1}ms)", s.plugin, s.name, s.cost.as_secs_f64() * 1e3);
            if !self.over.contains(&name) {
                self.over.push(name);
            }
        }
        if since.elapsed() >= Duration::from_secs(1) {
            println!(
                "filters: frames={} mean_ms={:.3} max_ms={:.3} skipped={} over_deadline=[{}]",
                self.frames,
                self.total.as_secs_f64() * 1e3 / f64::from(self.frames),
                self.max.as_secs_f64() * 1e3,
                self.skipped,
                self.over.join(",")
            );
            *self = Meter { since: Some(Instant::now()), ..Meter::default() };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use marin_core::{ColorInfo, Plane, Pts90k};

    use super::*;

    const W: usize = 256;
    const H: usize = 144;

    fn delogo_fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../marin-plugins/tests/fixtures/delogo").join(name)
    }

    fn frame_of(packed: &[u8]) -> VideoFrame {
        let (y, chroma) = packed.split_at(W * H);
        let (u, v) = chroma.split_at(W * H / 4);
        let plane = |data: &[u8], stride| Plane { data: data.to_vec(), stride };
        VideoFrame {
            pts: Pts90k::new(0),
            width: W as u32,
            height: H as u32,
            sar: (1, 1),
            color: ColorInfo::BROADCAST_HD,
            planes: [plane(y, W), plane(u, W / 2), plane(v, W / 2)],
        }
    }

    fn delogo() -> FilterSpec {
        let params = serde_json::json!({ "lgd": delogo_fixture("test.lgd"), "strength": 80, "offsetX": -2, "offsetY": 3 });
        FilterSpec { name: "delogo".into(), params, ..Default::default() }
    }

    fn color() -> FilterSpec {
        FilterSpec { name: "color".into(), params: serde_json::json!({ "brightness": 20 }), ..Default::default() }
    }

    #[test]
    fn playback_and_captures_apply_the_same_filters_and_leave_frames_alone_when_none_are_on() {
        let input = std::fs::read(delogo_fixture("input.yuv")).unwrap();
        let expected = frame_of(&std::fs::read(delogo_fixture("expected.yuv")).unwrap());
        let filters = Arc::new(Filters::default());
        let capture = filters.capture_filter();
        let run = |f: &dyn Fn(&mut VideoFrame)| {
            let mut frame = frame_of(&input);
            f(&mut frame);
            frame
        };
        assert!(run(&|f| filters.play(f)) == frame_of(&input));
        assert!(run(&*capture) == frame_of(&input));

        filters.set("dev.example.delogo", vec![delogo()]).unwrap();
        assert!(run(&|f| filters.play(f)) == expected, "on screen");
        assert!(run(&*capture) == expected, "in a capture taken after the plugin turned it on");

        filters.set("dev.example.delogo", Vec::new()).unwrap();
        assert!(run(&*capture) == frame_of(&input), "turned off again");
    }

    #[test]
    fn a_scoped_filter_runs_only_on_its_frames() {
        let input = std::fs::read(delogo_fixture("input.yuv")).unwrap();
        let expected = frame_of(&std::fs::read(delogo_fixture("expected.yuv")).unwrap());
        let filters = Arc::new(Filters::default());
        let capture = filters.capture_filter();
        let run = |f: &dyn Fn(&mut VideoFrame)| {
            let mut frame = frame_of(&input);
            f(&mut frame);
            frame
        };

        filters.set("p", vec![FilterSpec { scope: FilterScope::Capture, ..delogo() }]).unwrap();
        assert!(run(&|f| filters.play(f)) == frame_of(&input), "capture only: the screen is untouched");
        assert!(run(&*capture) == expected, "capture only: captures are filtered");

        filters.set("p", vec![FilterSpec { scope: FilterScope::Playback, ..delogo() }]).unwrap();
        assert!(run(&|f| filters.play(f)) == expected, "playback only: the screen is filtered");
        assert!(run(&*capture) == frame_of(&input), "playback only: captures are untouched");
    }

    #[test]
    fn a_sample_is_the_frame_shown_as_decoded_before_the_filters() {
        let input = std::fs::read(delogo_fixture("input.yuv")).unwrap();
        let filters = Filters::default();
        filters.set("p", vec![delogo()]).unwrap();
        let got = Arc::new(Mutex::new(None));
        let sink = got.clone();
        let region = marin_plugins::api::Region { x: 0, y: 0, width: W as u32, height: H as u32 };
        let request = marin_plugins::filter::SampleRequest { region, count: 1, every: Duration::ZERO, timeout: Duration::from_secs(5) };
        filters.sampler.add(request, Box::new(move |r| *sink.lock().unwrap() = r.ok()));
        let mut frame = frame_of(&input);
        filters.play(&mut frame);
        let samples = got.lock().unwrap().take().expect("answered after one frame");
        assert!(samples[0].data == input, "the decoded frame, not the delogoed one");
        assert!(frame != frame_of(&input), "the screen still gets the filtered frame");
    }

    #[test]
    fn the_order_the_user_set_decides_which_plugin_runs_first_and_captures_follow_it() {
        let input = std::fs::read(delogo_fixture("input.yuv")).unwrap();
        let filters = Arc::new(Filters::default());
        let capture = filters.capture_filter();
        let run = |f: &dyn Fn(&mut VideoFrame)| {
            let mut frame = frame_of(&input);
            f(&mut frame);
            frame
        };
        filters.set("p", vec![delogo()]).unwrap();
        filters.set("q", vec![color()]).unwrap();
        let by_id = run(&|f| filters.play(f));

        filters.set_plugin_order(vec!["q".into(), "p".into()]);
        assert_eq!(filters.plugin_order(), ["q", "p"]);
        let ordered = run(&|f| filters.play(f));
        assert!(ordered != by_id, "the colour now runs before the logo is removed");
        assert!(run(&*capture) == ordered, "captures run them in the same order");

        filters.set("p", vec![delogo()]).unwrap();
        assert!(run(&|f| filters.play(f)) == ordered, "setting them again does not move them");
    }

    #[test]
    fn a_plugin_gets_back_only_its_own_refused_specs() {
        let filters = Filters::default();
        filters.set("a", vec![delogo()]).unwrap();
        let errors = filters.set("b", vec![FilterSpec { name: "invert".into(), ..Default::default() }]).unwrap_err();
        assert_eq!(errors, ["b: no filter `invert`"]);
        let mut frame = frame_of(&std::fs::read(delogo_fixture("input.yuv")).unwrap());
        filters.play(&mut frame);
        assert!(frame == frame_of(&std::fs::read(delogo_fixture("expected.yuv")).unwrap()), "a's filter still runs");
    }
}
