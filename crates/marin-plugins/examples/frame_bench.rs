//! Times frame processing on 1440x1080 yuv420p frames: a native filter over the whole frame, and a
//! JS region processor over a logo box (crop, copy in, JS, copy out, paste).
//! `cargo run --release -p marin-plugins --example frame_bench`

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use marin_plugins::Plugin;
use marin_plugins::api::FilterSpec;
use marin_plugins::filter::{FilterChain, StubFilters, YuvFrame};

const W: usize = 1440;
const H: usize = 1080;

fn report(name: &str, mut times: Vec<f64>) {
    times.sort_by(f64::total_cmp);
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    println!(
        "{name:<28} mean {mean:>7.3} ms  p50 {:>7.3}  p95 {:>7.3}  max {:>7.3}  (budget at 59.94 fps: 16.68 ms)",
        times[times.len() / 2],
        times[times.len() * 95 / 100],
        times[times.len() - 1]
    );
}

fn main() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bench-plugin");
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/plugins-next/bench");
    marin_plugins::build::build(&src, &out, true).unwrap();
    let plugin = Plugin::open(&out).unwrap();
    let _engine = plugin.start_headless().unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut y: Vec<u8> = (0..W * H).map(|i| (i % 251) as u8).collect();
    let mut u = vec![128u8; W * H / 4];
    let mut v = vec![128u8; W * H / 4];
    let mut frame = YuvFrame { width: W as u32, height: H as u32, y: &mut y, u: &mut u, v: &mut v, y_stride: W, uv_stride: W / 2 };

    let mut chain = FilterChain::default();
    chain.set("bench", &[FilterSpec { name: "invert".into(), ..Default::default() }], &StubFilters).unwrap();
    let mut times = Vec::new();
    for _ in 0..120 {
        let t = Instant::now();
        chain.apply(&mut frame);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    report("native invert, whole frame", times);

    let mut times = Vec::new();
    for i in 0..130 {
        let t = Instant::now();
        assert!(plugin.process_region(&mut frame, Duration::from_secs(10)).unwrap());
        if i >= 10 {
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    report("js delogo, 322x120 region", times);
}
