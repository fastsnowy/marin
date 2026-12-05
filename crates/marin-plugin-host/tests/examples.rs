//! Loads the example components from plugins/ (built by scripts/build-plugins.sh) and checks
//! what users of the host can observe: pixels, HTTP requests, errors, merged metadata.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use marin_core::{ColorInfo, Plane, Pts90k, VideoFrame};
use marin_image::RgbImage;
use marin_plugin_host::wit::overlay::Corner;
use marin_plugin_host::wit::types::{Capture, CaptureMeta, ProgramInfo};
use marin_plugin_host::{CallError, Host, HostConfig, Limits, Pipeline, PipelineConfig, StepRef};

/// The example plugins, built once per test run.
fn built() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("built-plugins");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-plugins.sh");
        let status = Command::new("bash")
            .arg(script)
            .arg("--fixtures")
            .arg(&out)
            .status()
            .expect("bash runs");
        assert!(status.success(), "scripts/build-plugins.sh failed");
        out
    })
}

/// A fresh plugins and data folder holding the named example plugins, each `plugin.toml`
/// passed through `edit` first.
fn install(test: &str, plugins: &[&str], edit: impl Fn(&str, String) -> String) -> HostConfig {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = std::fs::remove_dir_all(&root);
    for name in plugins {
        let (from, to) = (built().join(name), root.join("plugins").join(name));
        std::fs::create_dir_all(&to).unwrap();
        for entry in std::fs::read_dir(&from).unwrap() {
            let path = entry.unwrap().path();
            std::fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
        }
        let toml = to.join("plugin.toml");
        let text = edit(name, std::fs::read_to_string(&toml).unwrap());
        std::fs::write(toml, text).unwrap();
    }
    HostConfig::new(root.join("plugins"), root.join("data"))
}

fn load(config: HostConfig) -> Host {
    let (host, errors) = Host::load(config).unwrap();
    assert!(errors.is_empty(), "load errors: {errors:?}");
    host
}

fn pipeline(host: &Host, toml: &str) -> Pipeline {
    let config: PipelineConfig = toml::from_str(toml).unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "resolve errors: {errors:?}");
    pipeline
}

fn gradient(width: u32, height: u32) -> RgbImage {
    let data = (0..width * height * 3)
        .map(|i| (i * 7 % 256) as u8)
        .collect();
    RgbImage {
        width,
        height,
        data,
    }
}

#[test]
fn invert_turns_every_rgb_byte_into_255_minus_it() {
    let host = load(install("invert", &["frame-filters"], |_, t| t));
    let p = pipeline(&host, r#"processors = ["dev.marin.frame-filters/invert"]"#);
    assert!(!p.has_yuv_processors(), "invert accepts rgb8 only");
    let before = gradient(33, 7);
    let mut image = before.clone();
    let failures = p.process_rgb(&mut image);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!((image.width, image.height), (33, 7));
    let expected: Vec<u8> = before.data.iter().map(|b| 255 - b).collect();
    assert_eq!(image.data, expected);
}

/// 64x32 limited-range grey with a stride wider than the picture, as decoders produce.
fn grey_frame() -> VideoFrame {
    let plane = |w: usize, h: usize, v: u8| Plane {
        data: vec![v; (w + 16) * h],
        stride: w + 16,
    };
    VideoFrame {
        pts: Pts90k::new(0),
        width: 64,
        height: 32,
        sar: (1, 1),
        color: ColorInfo::BROADCAST_HD,
        planes: [plane(64, 32, 120), plane(32, 16, 100), plane(32, 16, 150)],
    }
}

#[test]
fn blank_rect_paints_its_rectangle_black_in_yuv_and_leaves_the_rest() {
    let config = install("blank", &["frame-filters"], |_, t| t);
    let host = load(config);
    let id = "dev.marin.frame-filters".to_string().try_into().unwrap();
    host.set_settings(&id, serde_json::json!({ "rect": [8, 4, 16, 8] }))
        .unwrap();
    let p = pipeline(
        &host,
        r#"processors = ["dev.marin.frame-filters/blank-rect"]"#,
    );
    assert!(p.has_yuv_processors());
    let mut frame = grey_frame();
    let failures = p.process_yuv(&mut frame);
    assert!(failures.is_empty(), "{failures:?}");
    let original = grey_frame();
    for (i, (plane, before)) in frame.planes.iter().zip(&original.planes).enumerate() {
        let (w, h, rect, black) = if i == 0 {
            (64, 32, (8..24, 4..12), 16)
        } else {
            (32, 16, (4..12, 2..6), 128)
        };
        for y in 0..h {
            for x in 0..w {
                let got = plane.data[y * plane.stride + x];
                let want = if rect.0.contains(&x) && rect.1.contains(&y) {
                    black
                } else {
                    before.data[y * before.stride + x]
                };
                assert_eq!(got, want, "plane {i} at ({x}, {y})");
            }
        }
    }
}

/// A one-thread HTTP server that answers like Eagle and records what it got.
struct MockEagle {
    port: u16,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

fn mock_eagle() -> MockEagle {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = header.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.lock()
                .unwrap()
                .push((line.trim().to_string(), String::from_utf8(body).unwrap()));
            let reply = r#"{"status":"success"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    MockEagle { port, requests }
}

fn capture() -> Capture {
    Capture {
        path: "/captures/灯台守のマリン/灯台守のマリン_20261205_210005_1234.png".into(),
        mime: "image/png".into(),
        data: vec![0x89, b'P', b'N', b'G'],
        meta: CaptureMeta {
            work: Some("灯台守のマリン".into()),
            episode: Some("7".into()),
            tags: vec!["新番組".into()],
            program: Some("灯台守のマリン #7「霧の夜に」".into()),
            service: Some("マリンテレビ".into()),
            source: "http://mirakurun:40772/api/services/1/stream".into(),
            pts90k: 111_060,
            broadcast_time: Some("2026-12-05T21:00:05.000+09:00".into()),
            captured_at: "2026-12-05T21:03:00.000+09:00".into(),
            width: 1920,
            height: 1080,
        },
    }
}

fn sink_host(test: &str, hosts: &str, program: bool, port: u16) -> (Host, Pipeline) {
    let config = install(test, &["eagle-sink"], |_, t| {
        t.replace(
            r#"hosts = ["localhost:41595"]"#,
            &format!("hosts = {hosts}"),
        )
        .replace("program = true", &format!("program = {program}"))
    });
    let host = load(config);
    let id = "dev.marin.eagle-sink".to_string().try_into().unwrap();
    let url = format!("http://127.0.0.1:{port}/api/item/addFromPath");
    host.set_settings(&id, serde_json::json!({ "url": url, "folder_id": "F1" }))
        .unwrap();
    let p = pipeline(&host, r#"sinks = ["dev.marin.eagle-sink/add-from-path"]"#);
    (host, p)
}

#[test]
fn the_eagle_sink_posts_add_from_path_json_to_the_configured_url() {
    let mock = mock_eagle();
    let (_host, p) = sink_host("sink-ok", r#"["127.0.0.1"]"#, true, mock.port);
    let failures = p.send(&capture());
    assert!(failures.is_empty(), "{failures:?}");
    let requests = mock.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let (line, body) = &requests[0];
    assert_eq!(line, "POST /api/item/addFromPath HTTP/1.1");
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "path": "/captures/灯台守のマリン/灯台守のマリン_20261205_210005_1234.png",
            "name": "灯台守のマリン_20261205_210005_1234",
            "annotation": "灯台守のマリン #7「霧の夜に」\nepisode 7\nマリンテレビ\n2026-12-05T21:00:05.000+09:00",
            "tags": ["新番組", "灯台守のマリン"],
            "folderId": "F1",
        })
    );
}

#[test]
fn a_sink_whose_manifest_lacks_the_host_is_denied_and_sends_nothing() {
    let mock = mock_eagle();
    let (_host, p) = sink_host("sink-denied", r#"["localhost:41595"]"#, true, mock.port);
    let failures = p.send(&capture());
    assert_eq!(failures.len(), 1);
    match &failures[0].error {
        CallError::Denied(what) => assert!(what.contains("127.0.0.1"), "{what}"),
        other => panic!("expected a permission error, got {other}"),
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        mock.requests.lock().unwrap().is_empty(),
        "the mock saw a request"
    );
}

#[test]
fn a_sink_without_the_program_permission_gets_no_program_fields() {
    let mock = mock_eagle();
    let (_host, p) = sink_host("sink-no-program", r#"["127.0.0.1"]"#, false, mock.port);
    assert!(p.send(&capture()).is_empty());
    let requests = mock.requests.lock().unwrap();
    let body: serde_json::Value = serde_json::from_str(&requests[0].1).unwrap();
    assert_eq!(body["tags"], serde_json::json!([]));
    assert_eq!(body["annotation"], "2026-12-05T21:00:05.000+09:00");
}

#[test]
fn trapping_spinning_and_hogging_plugins_are_stopped_and_the_next_plugin_still_runs() {
    let mut config = install("misbehave", &["misbehave", "frame-filters"], |_, t| t);
    config.limits = Limits {
        call_time: Duration::from_millis(300),
        memory_bytes: 64 << 20,
        ..Limits::default()
    };
    let host = load(config);
    let p = pipeline(
        &host,
        r#"processors = [
            "dev.marin.test.misbehave/panic",
            "dev.marin.test.misbehave/spin",
            "dev.marin.test.misbehave/hog",
            "dev.marin.frame-filters/invert",
        ]"#,
    );
    let before = gradient(16, 16);
    let mut image = before.clone();
    let start = Instant::now();
    let failures = p.process_rgb(&mut image);
    let elapsed = start.elapsed();
    eprintln!("three misbehaving calls plus invert took {elapsed:?}");

    let errors: Vec<String> = failures.iter().map(|f| f.to_string()).collect();
    eprintln!("{errors:#?}");
    assert_eq!(failures.len(), 3, "{errors:?}");
    assert!(
        matches!(&failures[0].error, CallError::Trap(m) if m.contains("asked to panic")),
        "{}",
        errors[0]
    );
    assert!(
        matches!(failures[1].error, CallError::Timeout),
        "{}",
        errors[1]
    );
    assert!(
        matches!(failures[2].error, CallError::OutOfMemory),
        "{}",
        errors[2]
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "the spin was not stopped in time"
    );
    let inverted: Vec<u8> = before.data.iter().map(|b| 255 - b).collect();
    assert_eq!(image.data, inverted, "invert ran after the failures");

    // The trapped instance was replaced: the same plugin traps again the same way, rather
    // than refusing to be entered.
    let again = pipeline(&host, r#"processors = ["dev.marin.test.misbehave/panic"]"#);
    let failures = again.process_rgb(&mut image);
    assert!(matches!(&failures[0].error, CallError::Trap(m) if m.contains("asked to panic")));
}

#[test]
fn a_manifest_with_an_unknown_permission_does_not_load() {
    let config = install(
        "unknown-permission",
        &["frame-filters", "episode-enricher"],
        |name, t| {
            if name == "frame-filters" {
                t.replace("[permissions]", "[permissions]\nfilesystem = true")
            } else {
                t
            }
        },
    );
    let (host, errors) = Host::load(config).unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].dir.ends_with("frame-filters"));
    assert!(
        errors[0].reason.contains("unknown field `filesystem`"),
        "{}",
        errors[0]
    );
    let loaded: Vec<String> = host.manifests().map(|m| m.id.to_string()).collect();
    assert_eq!(loaded, ["dev.marin.episode-enricher"]);
}

#[test]
fn the_enricher_fills_work_episode_and_tags_from_the_program_name() {
    let host = load(install("enricher", &["episode-enricher"], |_, t| t));
    let p = pipeline(
        &host,
        r#"enrichers = ["dev.marin.episode-enricher/episode"]"#,
    );
    let ask = |name: &str| {
        let (e, failures) = p.enrich(&ProgramInfo {
            name: Some(name.into()),
            service: None,
            broadcast_time: None,
        });
        assert!(failures.is_empty(), "{failures:?}");
        (e.work, e.episode, e.tags)
    };
    let some = |s: &str| Some(s.to_string());
    assert_eq!(
        ask("[新]灯台守のマリン ＃１「旅立ち」"),
        (
            some("灯台守のマリン"),
            some("1"),
            vec!["新番組".to_string()]
        )
    );
    assert_eq!(
        ask("灯台守のマリン　第９話「霧の夜に」[字]"),
        (some("灯台守のマリン"), some("9"), vec![])
    );
    assert_eq!(ask("ニュース7"), (None, None, vec![]));
}

#[test]
fn component_compile_cache_is_written_reused_and_recovers_from_corruption() {
    let config = install("compile-cache", &["frame-filters"], |_, t| t);
    let cache_path = config
        .data_dir
        .join("dev.marin.frame-filters")
        .join("component.cwasm");
    assert!(!cache_path.exists());

    // 1. First load + call compiles and writes the cache file.
    let before = gradient(17, 5);
    let expected: Vec<u8> = before.data.iter().map(|b| 255 - b).collect();
    {
        let host = load(config.clone());
        let p = pipeline(&host, r#"processors = ["dev.marin.frame-filters/invert"]"#);
        let mut image = before.clone();
        let failures = p.process_rgb(&mut image);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(image.data, expected);
    }
    let first_cache = std::fs::read(&cache_path).expect("cache file should exist");
    assert!(first_cache.len() > 32, "cache file should hold header + cwasm");

    // 2. Second Host::load + call succeeds using the cached artifact.
    {
        let host = load(config.clone());
        let p = pipeline(&host, r#"processors = ["dev.marin.frame-filters/invert"]"#);
        let mut image = before.clone();
        let failures = p.process_rgb(&mut image);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(image.data, expected);
    }
    assert_eq!(
        std::fs::read(&cache_path).unwrap(),
        first_cache,
        "valid cache should be reused without rewriting"
    );

    // 3. Corrupted cache with garbage bytes falls back cleanly and rewrites cache.
    std::fs::write(&cache_path, b"not a valid cache").unwrap();
    {
        let host = load(config.clone());
        let p = pipeline(&host, r#"processors = ["dev.marin.frame-filters/invert"]"#);
        let mut image = before.clone();
        let failures = p.process_rgb(&mut image);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(image.data, expected);
    }
    assert!(std::fs::read(&cache_path).unwrap().len() > 32);

    // 4. Corrupted payload with matching header also falls back cleanly.
    let mut bad_payload = first_cache[..32].to_vec();
    bad_payload.extend_from_slice(b"corrupted cwasm payload");
    std::fs::write(&cache_path, &bad_payload).unwrap();
    {
        let host = load(config.clone());
        let p = pipeline(&host, r#"processors = ["dev.marin.frame-filters/invert"]"#);
        let mut image = before.clone();
        let failures = p.process_rgb(&mut image);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(image.data, expected);
    }
    assert!(std::fs::read(&cache_path).unwrap().len() > bad_payload.len());
}

#[test]
fn host_settings_reads_and_persists_plugin_settings() {
    let config = install("settings-get", &["frame-filters"], |_, t| t);
    let id = "dev.marin.frame-filters".to_string().try_into().unwrap();
    let missing = "dev.marin.missing".to_string().try_into().unwrap();

    let host = load(config.clone());
    assert_eq!(host.settings(&id).unwrap(), serde_json::json!({}));
    assert!(host.settings(&missing).is_err());

    let val = serde_json::json!({ "rect": [1, 2, 3, 4], "enabled": true });
    host.set_settings(&id, val.clone()).unwrap();
    assert_eq!(host.settings(&id).unwrap(), val);

    // Reloading from disk returns the persisted settings.
    let host2 = load(config);
    assert_eq!(host2.settings(&id).unwrap(), val);
}

#[test]
fn program_hud_overlay_renders_program_and_elapsed_with_settings() {
    let config = install("overlay-hud", &["program-hud"], |_, t| t);
    let host = load(config);
    let id = "dev.marin.program-hud".to_string().try_into().unwrap();
    host.set_settings(
        &id,
        serde_json::json!({ "corner": "bottom-left", "show_elapsed": true }),
    )
    .unwrap();
    let steps: Vec<StepRef> = vec!["dev.marin.program-hud/hud".parse().unwrap()];
    let program = ProgramInfo {
        name: Some("灯台守のマリン #7".into()),
        service: Some("マリンテレビ".into()),
        broadcast_time: Some("2026-12-05T21:00:05.000+09:00".into()),
    };
    let (items, failures) = host.render_overlays(&steps, &program, 125_000);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].corner, Corner::BottomLeft);
    assert_eq!(items[0].text, "灯台守のマリン #7");
    assert_eq!(items[0].subtext.as_deref(), Some("マリンテレビ · 02:05"));
    assert!(items[0].accent_rgba.is_some());
}

#[test]
fn overlay_without_program_permission_receives_blanked_program_info() {
    let config = install("overlay-no-program", &["program-hud"], |_, t| {
        t.replace("program = true", "program = false")
    });
    let host = load(config);
    let steps: Vec<StepRef> = vec!["dev.marin.program-hud/hud".parse().unwrap()];
    let program = ProgramInfo {
        name: Some("秘密の番組".into()),
        service: Some("マリンテレビ".into()),
        broadcast_time: Some("2026-12-05T21:00:05.000+09:00".into()),
    };
    let (items, failures) = host.render_overlays(&steps, &program, 65_000);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].corner, Corner::TopRight);
    assert_eq!(items[0].text, "01:05");
    assert_eq!(items[0].subtext, None);
}
