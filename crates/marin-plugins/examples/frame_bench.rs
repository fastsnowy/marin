//! Times a JS frame processor on 1440x1080 yuv420p frames: the round trip (copy in, JS, copy
//! out) per mode. `cargo run --release -p marin-plugins --example frame_bench`

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use marin_plugins::Plugin;
use serde_json::json;

const W: u32 = 1440;
const H: u32 = 1080;

fn main() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bench-plugin");
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/plugins-next/bench");
    marin_plugins::build::build(&src, &out, true).unwrap();
    let plugin = Plugin::open(&out).unwrap();
    let _engine = plugin.start_headless().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let frame: Vec<u8> = (0..(W * H * 3 / 2) as usize).map(|i| (i % 251) as u8).collect();

    let mut native = frame.clone();
    let t = Instant::now();
    for _ in 0..60 {
        for p in &mut native[..(W * H) as usize] {
            *p = 255 - *p;
        }
    }
    println!("native invert (Rust)  {:>8.3} ms/frame", t.elapsed().as_secs_f64() * 1000.0 / 60.0);

    for mode in ["copy", "delogo", "invert"] {
        plugin.emit("mode", json!(mode));
        let mut times = Vec::new();
        for i in 0..70 {
            let t = Instant::now();
            let result = plugin.process_frame(frame.clone(), W, H, Duration::from_secs(10)).unwrap();
            if i >= 10 {
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            assert_eq!(result.len(), frame.len());
        }
        times.sort_by(f64::total_cmp);
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        println!(
            "js {mode:<7} mean {mean:>8.3} ms  p50 {:>8.3}  p95 {:>8.3}  max {:>8.3}  (budget at 59.94 fps: 16.68 ms)",
            times[times.len() / 2],
            times[times.len() * 95 / 100],
            times[times.len() - 1]
        );
    }
}
