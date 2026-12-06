//! Plugin costs, release build:
//!   scripts/build-plugins.sh --fixtures target/measure-plugins
//!   cargo run --release -p marin-plugin-host --example measure-plugins -- target/measure-plugins
//!
//! The processor and enricher measured here are the test-only plugins in
//! tests/support/fixtures.rs, written next to a copy of the built plugins.
//!
//! Prints median and range over several runs, and checks every output so a number never
//! stands for work that did not happen.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use marin_core::{ColorInfo, Plane, Pts90k, VideoFrame};
use marin_image::{RenderOptions, RgbImage};
use marin_plugin_host::types::ProgramInfo;
use marin_plugin_host::{Host, HostConfig, Limits, Pipeline, PipelineConfig};

#[path = "../tests/support/fixtures.rs"]
mod fixtures;

const RUNS: usize = 7;

/// A plugins folder holding a copy of `built` plus the fixture plugins.
fn plugins_folder(built: &Path) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("marin-measure-plugins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for plugin in std::fs::read_dir(built).unwrap() {
        let from = plugin.unwrap().path();
        if !from.is_dir() {
            continue;
        }
        copy_tree(&from, &dir.join(from.file_name().unwrap()));
    }
    for fixture in fixtures::ALL {
        fixture.write(&dir);
    }
    dir
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_tree(&path, &target);
        } else {
            std::fs::copy(&path, target).unwrap();
        }
    }
}

/// Loads the plugins without starting any.
fn host(built: &Path, limits: Limits) -> Host {
    let data = std::env::temp_dir().join(format!("marin-measure-{}", std::process::id()));
    let mut config = HostConfig::new(built.to_path_buf(), data);
    config.limits = limits;
    let (host, errors) = Host::load(config).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    host
}

/// Loads the plugins and starts every one.
fn started(built: &Path, limits: Limits) -> Host {
    let host = host(built, limits);
    let ids: Vec<_> = host.manifests().map(|m| m.id.clone()).collect();
    for id in &ids {
        host.enable(id).unwrap();
    }
    host
}

fn pipeline(host: &Host, toml: &str) -> Pipeline {
    let config: PipelineConfig = toml::from_str(toml).unwrap();
    let (p, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    p
}

fn report(what: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    println!(
        "{what}: median {:.3} ms, range {:.3}-{:.3} ms, {} runs",
        ms(samples[samples.len() / 2]),
        ms(samples[0]),
        ms(samples[samples.len() - 1]),
        samples.len()
    );
}

fn main() {
    let built = plugins_folder(Path::new(
        &std::env::args().nth(1).expect("built plugins folder"),
    ));
    let limits = Limits::default();

    // Cold start: a fresh host each run, so compile + instantiate + configure all count.
    for id in [
        "dev.marin.test.frame-filters",
        "dev.marin.eagle-sink",
        "dev.marin.test.episode",
    ] {
        let id = id.to_string().try_into().unwrap();
        let samples = (0..RUNS)
            .map(|_| {
                let h = host(&built, limits);
                let t = Instant::now();
                h.warm(&id).unwrap();
                t.elapsed()
            })
            .collect();
        report(&format!("cold start {id}"), samples);

        // Sources already prepared: an unload drops only the instance.
        let h = host(&built, limits);
        h.warm(&id).unwrap();
        let samples = (0..RUNS)
            .map(|_| {
                h.dispose_plugin(&id);
                let t = Instant::now();
                h.warm(&id).unwrap();
                t.elapsed()
            })
            .collect();
        report(&format!("re-instantiate {id}"), samples);
    }

    let h = started(&built, limits);
    let invert = pipeline(
        &h,
        r#"processors = ["dev.marin.test.frame-filters/invert"]"#,
    );

    // Per-call overhead: a 1x1 frame, so the plugin does almost nothing.
    let calls = 10_000;
    let samples = (0..RUNS)
        .map(|_| {
            let mut img = RgbImage {
                width: 1,
                height: 1,
                data: vec![1, 2, 3],
            };
            let t = Instant::now();
            for _ in 0..calls {
                assert!(invert.process_rgb(&mut img, None).is_empty());
            }
            let per_call = t.elapsed() / calls;
            assert_eq!(
                img.data,
                [1, 2, 3],
                "an even number of inverts is the identity"
            );
            per_call
        })
        .collect();
    report("per call, 1x1 rgb8 invert", samples);

    let enricher = pipeline(&h, r#"enrichers = ["dev.marin.test.episode/episode"]"#);
    let program = ProgramInfo {
        name: Some("灯台守のマリン #7「霧の夜に」".into()),
        ..ProgramInfo::default()
    };
    let samples = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            for _ in 0..1000 {
                let (e, failures) = enricher.enrich(&program);
                assert!(failures.is_empty() && e.episode.as_deref() == Some("7"));
            }
            t.elapsed() / 1000
        })
        .collect();
    report("per call, enrich one program name", samples);

    // A full HD rgb8 frame through invert, checked byte for byte.
    let source: Vec<u8> = (0..1920 * 1080 * 3).map(|i| (i * 7 % 251) as u8).collect();
    let expected: Vec<u8> = source.iter().map(|b| 255 - b).collect();
    let samples = (0..RUNS * 3)
        .map(|_| {
            let mut img = RgbImage {
                width: 1920,
                height: 1080,
                data: source.clone(),
            };
            let t = Instant::now();
            assert!(invert.process_rgb(&mut img, None).is_empty());
            let d = t.elapsed();
            assert!(img.data == expected);
            d
        })
        .collect();
    report("1920x1080 rgb8 through invert", samples);

    // The boundary alone: copy the frame in and out, no work inside.
    let noop = pipeline(&h, r#"processors = ["dev.marin.test.misbehave/noop"]"#);
    let samples = (0..RUNS * 3)
        .map(|_| {
            let mut img = RgbImage {
                width: 1920,
                height: 1080,
                data: source.clone(),
            };
            let t = Instant::now();
            assert!(noop.process_rgb(&mut img, None).is_empty());
            let d = t.elapsed();
            assert!(img.data == source);
            d
        })
        .collect();
    report("1920x1080 rgb8 through noop", samples);

    // The same work natively, to show what the boundary adds.
    let samples = (0..RUNS * 3)
        .map(|_| {
            let mut data = std::hint::black_box(source.clone());
            let t = Instant::now();
            data.iter_mut().for_each(|b| *b = 255 - *b);
            let d = t.elapsed();
            assert!(std::hint::black_box(&data) == &expected);
            d
        })
        .collect();
    report("1920x1080 rgb8 invert natively", samples);

    // What a capture costs without plugins: render 1440x1080 YUV to 1920x1080 RGB and PNG it.
    let plane = |w: usize, h: usize| Plane {
        data: (0..w * h).map(|i| (i * 13 % 219 + 16) as u8).collect(),
        stride: w,
    };
    let frame = VideoFrame {
        pts: Pts90k::new(0),
        width: 1440,
        height: 1080,
        sar: (4, 3),
        color: ColorInfo::BROADCAST_HD,
        planes: [plane(1440, 1080), plane(720, 540), plane(720, 540)],
    };
    let samples = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            let opts = RenderOptions {
                crop: None,
                size: Some((1920, 1080)),
            };
            let img = marin_image::render(&frame, &opts).unwrap();
            let png = marin_image::encode_png(&img, "{}").unwrap();
            let d = t.elapsed();
            assert!(png.len() > 1000);
            d
        })
        .collect();
    report("capture without plugins (render + PNG)", samples);

    // How long a runaway plugin holds a capture up.
    let budget = Duration::from_millis(100);
    let strict = started(
        &built,
        Limits {
            call_time: budget,
            ..limits
        },
    );
    let spin = pipeline(&strict, r#"processors = ["dev.marin.test.misbehave/spin"]"#);
    let samples = (0..RUNS)
        .map(|_| {
            let mut img = RgbImage {
                width: 1,
                height: 1,
                data: vec![0; 3],
            };
            // Three crashes stop a plugin; start it again so each run times a real cut-off.
            strict
                .enable(&"dev.marin.test.misbehave".to_string().try_into().unwrap())
                .unwrap();
            let t = Instant::now();
            let failures = spin.process_rgb(&mut img, None);
            let d = t.elapsed();
            assert!(failures.len() == 1, "{failures:?}");
            d
        })
        .collect();
    report(
        &format!("spin stopped (budget {budget:?}, includes re-instantiation)"),
        samples,
    );
}
