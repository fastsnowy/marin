//! Measures what plugin VMs cost: the process footprint before and after starting `N` headless
//! engines (hello's `main`) and then `N` panel engines (hello's panel, mounted without native
//! views), each for its own plugin instance.
//! `cargo run --release -p marin-plugins --example vm_memory -- [N]`

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use marin_plugins::{Plugin, Surface};
use nsh_engine::perf::{PerfMonitor, ProcessSampler};
use nsh_engine::{Engine, EngineConfig};

struct Discard;

impl nsh_engine::MountSink for Discard {
    fn submit(&self, _batch: nsh_core::MountBatch) {}
}

fn footprint() -> f64 {
    ProcessSampler::new().sample().memory.unwrap_or(0) as f64 / (1 << 20) as f64
}

fn settle() {
    std::thread::sleep(Duration::from_millis(1500));
}

fn main() {
    let n: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(10);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins-next/hello");
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/plugins-next/hello-memory");
    marin_plugins::build::build(&src, &out, true).unwrap();

    // One engine first, so the process-wide parts (tokio runtime, network stack) are counted once.
    let warm = Plugin::open(&out).unwrap();
    drop(warm.start_headless().unwrap());
    settle();
    let base = footprint();

    let plugins: Vec<Plugin> = (0..n).map(|_| Plugin::open(&out).unwrap()).collect();
    let monitors: Vec<Arc<PerfMonitor>> = (0..n).map(|_| Arc::new(PerfMonitor::new())).collect();
    let headless: Vec<_> = plugins.iter().map(|p| p.start_headless().unwrap()).collect();
    for (h, m) in headless.iter().zip(&monitors) {
        h.engine().control().set_perf_monitor(Some(m.clone()));
    }
    settle();
    let with_headless = footprint();

    let panel = Surface::Panel("main".into());
    let views: Vec<_> = plugins.iter().map(|p| p.open_view(panel.clone()).unwrap()).collect();
    let panels: Vec<Engine> = views
        .iter()
        .zip(&plugins)
        .map(|(v, p)| {
            let config = EngineConfig {
                ui_sets: marin_plugins::ui_sets(),
                limits: p.limits,
                host: v.host.clone(),
                ..EngineConfig::new(v.bundle.clone())
            };
            Engine::start(config, || nsh_core::ApproxTextEngine, Discard).unwrap()
        })
        .collect();
    let panel_monitors: Vec<Arc<PerfMonitor>> = panels
        .iter()
        .map(|e| {
            let m = Arc::new(PerfMonitor::new());
            e.control().set_perf_monitor(Some(m.clone()));
            m
        })
        .collect();
    for p in &plugins {
        p.set_player(marin_plugins::PlayerState { service: "TOKYO MX1".into(), ..Default::default() });
    }
    settle();
    let with_panels = footprint();

    let heap = |ms: &[Arc<PerfMonitor>]| {
        let heaps: Vec<u64> = ms.iter().filter_map(|m| m.snapshot().memory.map(|s| s.js_heap)).collect();
        if heaps.is_empty() { "n/a".to_owned() } else { format!("{:.2} MiB", heaps.iter().sum::<u64>() as f64 / heaps.len() as f64 / (1 << 20) as f64) }
    };
    println!("plugins: {n} (hello, release bundles)");
    println!("process footprint, base:            {base:>8.1} MiB");
    println!("  + {n} headless engines:            {with_headless:>8.1} MiB  ({:.2} MiB each)", (with_headless - base) / n as f64);
    println!("  + {n} panel engines:               {with_panels:>8.1} MiB  ({:.2} MiB each)", (with_panels - with_headless) / n as f64);
    println!("headless + one panel, per plugin:   {:.2} MiB", (with_panels - base) / n as f64);
    println!("JS heap per VM (perf monitor): headless {}, panel {}", heap(&monitors), heap(&panel_monitors));
    for p in &plugins {
        assert!(p.errors().is_empty(), "{:?}", p.errors());
    }
    drop((panels, views, headless));
}
