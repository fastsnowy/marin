//! Loads the example plugins from plugins/ (packaged by scripts/build-plugins.sh) and the
//! test-only plugins in support/fixtures.rs, and checks what users of the host can observe:
//! pixels, HTTP requests, errors, merged metadata, overlay items.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use marin_core::{ColorInfo, Plane, Pts90k, VideoFrame};
use marin_image::RgbImage;
use marin_plugin_host::types::{
    Capture, CaptureMeta, Corner, PlaybackState, PlayerContext, ProgramInfo,
};
use marin_plugin_host::{CallError, Host, HostConfig, Limits, Pipeline, PipelineConfig, StepRef};

#[path = "support/fixtures.rs"]
mod fixtures;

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

/// A fresh plugins and data folder holding the named plugins, each `manifest.json` passed
/// through `edit` first. A name in [`fixtures`] is written from there, any other is copied
/// from the packaged plugins/.
fn install(test: &str, plugins: &[&str], edit: impl Fn(&str, String) -> String) -> HostConfig {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = std::fs::remove_dir_all(&root);
    for name in plugins {
        if let Some(fixture) = fixtures::by_name(name) {
            fixture.write_with(&root.join("plugins"), |t| edit(name, t));
            continue;
        }
        let (from, to) = (built().join(name), root.join("plugins").join(name));
        copy_tree(&from, &to);
        let manifest = to.join("manifest.json");
        let text = edit(name, std::fs::read_to_string(&manifest).unwrap());
        std::fs::write(manifest, text).unwrap();
    }
    HostConfig::new(root.join("plugins"), root.join("data"))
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

/// Loads the plugins and enables each one.
fn load(config: HostConfig) -> Host {
    let (host, errors) = Host::load(config).unwrap();
    assert!(errors.is_empty(), "load errors: {errors:?}");
    let ids: Vec<_> = host.manifests().map(|m| m.id.clone()).collect();
    for id in &ids {
        host.enable(id).unwrap();
    }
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
    let p = pipeline(
        &host,
        r#"processors = ["dev.marin.test.frame-filters/invert"]"#,
    );
    assert!(!p.has_yuv_processors(), "invert accepts rgb8 only");
    let before = gradient(33, 7);
    let mut image = before.clone();
    let failures = p.process_rgb(&mut image, None);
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
    let id = "dev.marin.test.frame-filters"
        .to_string()
        .try_into()
        .unwrap();
    host.set_settings(&id, serde_json::json!({ "rect": [8, 4, 16, 8] }))
        .unwrap();
    let p = pipeline(
        &host,
        r#"processors = ["dev.marin.test.frame-filters/blank-rect"]"#,
    );
    assert!(p.has_yuv_processors());
    let mut frame = grey_frame();
    let failures = p.process_yuv(&mut frame, None);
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
            ..CaptureMeta::default()
        },
    }
}

fn sink_host(test: &str, hosts: &str, program: bool, port: u16) -> (Host, Pipeline) {
    let config = install(test, &["eagle-sink"], |_, t| {
        t.replace(
            "\"hosts\": [\n      \"localhost:41595\"\n    ]",
            &format!("\"hosts\": {hosts}"),
        )
        .replace("\"program\": true", &format!("\"program\": {program}"))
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
            "dev.marin.test.frame-filters/invert",
        ]"#,
    );
    let before = gradient(16, 16);
    let mut image = before.clone();
    let start = Instant::now();
    let failures = p.process_rgb(&mut image, None);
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

    // Three crashes within a minute stop the plugin; enabling it again starts a fresh
    // instance that traps the same way, rather than refusing to be entered.
    let misbehave = "dev.marin.test.misbehave".to_string().try_into().unwrap();
    assert!(!host.is_running(&misbehave));
    host.enable(&misbehave).unwrap();
    let again = pipeline(&host, r#"processors = ["dev.marin.test.misbehave/panic"]"#);
    let failures = again.process_rgb(&mut image, None);
    assert!(matches!(&failures[0].error, CallError::Trap(m) if m.contains("asked to panic")));
}

#[test]
fn a_manifest_with_an_unknown_permission_does_not_load() {
    let config = install(
        "unknown-permission",
        &["frame-filters", "episode"],
        |name, t| {
            if name == "frame-filters" {
                t.replace(
                    "\"permissions\": {",
                    "\"permissions\": { \"filesystem\": true,",
                )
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
    assert_eq!(loaded, ["dev.marin.test.episode"]);
}

#[test]
fn the_enricher_fills_work_episode_and_tags_from_the_program_name() {
    let host = load(install("enricher", &["episode"], |_, t| t));
    let p = pipeline(&host, r#"enrichers = ["dev.marin.test.episode/episode"]"#);
    let ask = |name: &str| {
        let (e, failures) = p.enrich(&ProgramInfo {
            name: Some(name.into()),
            ..ProgramInfo::default()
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

/// Writes `files` into `<root>/plugins/<name>/`.
fn write_plugin(root: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = root.join("plugins").join(name);
    for (rel, text) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root.join("plugins")
}

/// The minimal layout `marin-plugin init --template minimal` writes: `manifest.json`, a
/// TypeScript entry and a module beside it, run without a build step.
#[test]
fn a_typescript_plugin_split_into_modules_runs_without_a_build() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ts-modules");
    let _ = std::fs::remove_dir_all(&root);
    let plugins_dir = write_plugin(
        &root,
        "quick-tag",
        &[
            (
                "manifest.json",
                r#"{ "id": "dev.user.quick-tag", "name": "Quick Tag", "version": "0.1.0",
                     "minAppVersion": "0.1.0", "main": "main.ts",
                     "permissions": { "program": true } }"#,
            ),
            (
                "main.ts",
                r#"import { Plugin, type ProgramInfo } from "marin";
import { tidy } from "./src/tidy";

export default class QuickTag extends Plugin {
  onload(): void {
    this.addEnricher({
      id: "tag",
      name: "Add Quick Tag",
      enrich: (program: ProgramInfo) => ({ work: tidy(program.name), tags: ["quick-ts"] }),
    });
  }
}
"#,
            ),
            (
                "src/tidy.ts",
                "export function tidy(s: string | null): string | null {\n  return s ? s.trim() : null;\n}\n",
            ),
        ],
    );

    let host = load(HostConfig::new(plugins_dir, root.join("data")));
    let p = pipeline(&host, r#"enrichers = ["dev.user.quick-tag/tag"]"#);
    let (e, failures) = p.enrich(&ProgramInfo {
        name: Some("  テスト作品  ".into()),
        ..ProgramInfo::default()
    });
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(e.work.as_deref(), Some("テスト作品"));
    assert_eq!(e.tags, vec!["quick-ts"]);
}

/// `process` edits the planes in place and returns nothing.
#[test]
fn a_processor_edits_the_frame_in_place() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("processor-in-place");
    let _ = std::fs::remove_dir_all(&root);
    let plugins_dir = write_plugin(
        &root,
        "invert",
        &[
            (
                "manifest.json",
                r#"{ "id": "dev.example.invert", "name": "Invert", "version": "0.1.0",
                     "minAppVersion": "0.1.0" }"#,
            ),
            (
                "main.js",
                r#"import { Plugin } from "marin";

export default class Invert extends Plugin {
  onload() {
    this.addProcessor({
      id: "invert",
      name: "Invert colours",
      format: "rgb8",
      process(frame) {
        const data = frame.planes[0].data;
        for (let i = 0; i < data.length; i++) data[i] = 255 - data[i];
      },
    });
  }
}
"#,
            ),
        ],
    );

    let host = load(HostConfig::new(plugins_dir, root.join("data")));
    let p = pipeline(&host, r#"processors = ["dev.example.invert/invert"]"#);
    let before = gradient(17, 5);
    let mut image = before.clone();
    let failures = p.process_rgb(&mut image, None);
    assert!(failures.is_empty(), "{failures:?}");
    let expected: Vec<u8> = before.data.iter().map(|b| 255 - b).collect();
    assert_eq!(image.data, expected);
}

#[test]
fn lgd_delogo_restores_blended_logo_in_yuv420p() {
    // Build a minimal valid AviUtl .lgd v0.1 file with a 4x4 semi-transparent logo at (8, 4).
    let mut lgd = Vec::new();
    let mut magic = [0u8; 32];
    magic[..24].copy_from_slice(b"<Logo Data File ver 0.1>");
    lgd.extend_from_slice(&magic);
    lgd.extend_from_slice(&1u32.to_be_bytes()); // logonum = 1
    lgd.extend_from_slice(&[0u8; 32]); // name (v0.1 = 32 bytes)
    // x=8, y=4, h=4, w=4, fi=0, fo=0, start=0, end=0
    for val in [8i16, 4, 4, 4, 0, 0, 0, 0] {
        lgd.extend_from_slice(&val.to_le_bytes());
    }
    // 16 pixels: dp_y=500 (50% opacity), y=4096 (white), chroma dp=0
    for _ in 0..16 {
        for val in [500i16, 4096, 0, 0, 0, 0] {
            lgd.extend_from_slice(&val.to_le_bytes());
        }
    }

    // Standard base64 encode helper
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::new();
    for chunk in lgd.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        b64.push(TBL[((n >> 18) & 0x3f) as usize] as char);
        b64.push(TBL[((n >> 12) & 0x3f) as usize] as char);
        b64.push(if chunk.len() > 1 {
            TBL[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        b64.push(if chunk.len() > 2 {
            TBL[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }

    let config = install("lgd-delogo", &["lgd-delogo"], |_, t| t);
    let host = load(config);
    let id = "dev.marin.lgd-delogo".to_string().try_into().unwrap();
    host.set_settings(
        &id,
        serde_json::json!({ "lgd_base64": b64, "strength": 100 }),
    )
    .unwrap();
    let p = pipeline(&host, r#"processors = ["dev.marin.lgd-delogo/delogo"]"#);
    assert!(p.has_yuv_processors());

    // Original frame has Y=120 everywhere. Forward-blend 50% white logo inside (8..12, 4..8):
    // out_yc = (orig_yc * 500 + 4096 * 500) / 1000 -> ~178 in Y8.
    let mut frame = grey_frame();
    let blended_y = (((120.0_f64 - 16.0) * 0.5 + 219.0 * 0.5) + 16.0).round() as u8;
    for y in 4..8 {
        for x in 8..12 {
            let stride = frame.planes[0].stride;
            frame.planes[0].data[y * stride + x] = blended_y;
        }
    }

    let failures = p.process_yuv(&mut frame, None);
    assert!(failures.is_empty(), "{failures:?}");
    let stride = frame.planes[0].stride;
    for y in 4..8 {
        for x in 8..12 {
            let got = frame.planes[0].data[y * stride + x];
            assert!(
                (got as i32 - 120).abs() <= 1,
                "expected restored luma ~120 at ({x},{y}), got {got}"
            );
        }
    }
    // Outside the logo must remain untouched.
    assert_eq!(frame.planes[0].data[0], 120);
}

#[test]
fn syobocal_enricher_matches_api_and_uses_storage_cache() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(Mutex::new(0usize));
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let hits_ref = hits.clone();
    let requests_ref = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            requests_ref.lock().unwrap().push(line);
            loop {
                let mut hdr = String::new();
                let _ = reader.read_line(&mut hdr);
                if hdr.trim().is_empty() {
                    break;
                }
            }
            *hits_ref.lock().unwrap() += 1;
            let body = r#"{"Programs":{"1":{"Title":"灯台守のマリン","ShortTitle":"マリン","SubTitle":"霧の夜に","Count":"7","StTime":"1796472000","EdTime":"1796473800","ChName":"TOKYO MX","Cat":"1","Deleted":"0"}}}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });

    let config = install("syobocal", &["syobocal-enricher"], |_, t| {
        t.replace("cal.syoboi.jp", "127.0.0.1")
    });
    let host = load(config);
    let id = "dev.marin.syobocal-enricher"
        .to_string()
        .try_into()
        .unwrap();
    host.set_settings(
        &id,
        serde_json::json!({
            "api_base": format!("http://127.0.0.1:{port}"),
            "cache_ttl_minutes": 60,
            "enabled_tags": true
        }),
    )
    .unwrap();
    let p = pipeline(
        &host,
        r#"enrichers = ["dev.marin.syobocal-enricher/syobocal"]"#,
    );

    let program = ProgramInfo {
        name: Some("[字]灯台守のマリン「霧の夜に」".into()),
        service: Some("TOKYO MX1".into()),
        broadcast_time: Some("2026-12-05T21:00:05+09:00".into()),
        ..ProgramInfo::default()
    };

    let (e1, f1) = p.enrich(&program);
    assert!(f1.is_empty(), "{f1:?}");
    assert_eq!(e1.work.as_deref(), Some("灯台守のマリン"));
    assert_eq!(e1.episode.as_deref(), Some("7"));
    assert_eq!(e1.tags, vec!["アニメ"]);
    assert_eq!(e1.subtitle.as_deref(), Some("霧の夜に"));
    assert_eq!(
        e1.extra.get("syobocalChName").map(String::as_str),
        Some("TOKYO MX")
    );
    assert_eq!(e1.extra.get("syobocalCat").map(String::as_str), Some("1"));
    assert_eq!(*hits.lock().unwrap(), 1);
    let line = requests.lock().unwrap()[0].clone();
    assert!(
        line.starts_with("GET /json.php?Req=ProgramByDate&Start=2026-12-05&Days=2 "),
        "{line}"
    );

    // Second call should hit storage cache without making another HTTP request.
    let (e2, f2) = p.enrich(&program);
    assert!(f2.is_empty(), "{f2:?}");
    assert_eq!(e2, e1);
    assert_eq!(*hits.lock().unwrap(), 1);
}

#[test]
fn host_settings_reads_and_persists_plugin_settings() {
    let config = install("settings-get", &["frame-filters"], |_, t| t);
    let id = "dev.marin.test.frame-filters"
        .to_string()
        .try_into()
        .unwrap();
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

fn playing(program: ProgramInfo, position_ms: u64) -> PlayerContext {
    PlayerContext {
        program: Some(program),
        playback: PlaybackState {
            position_ms: Some(position_ms),
            ..PlaybackState::default()
        },
        ..PlayerContext::default()
    }
}

#[test]
fn hud_overlay_renders_program_and_elapsed_with_settings() {
    let config = install("overlay-hud", &["hud"], |_, t| t);
    let host = load(config);
    let id = "dev.marin.test.hud".to_string().try_into().unwrap();
    host.set_settings(
        &id,
        serde_json::json!({ "corner": "bottom-left", "show_elapsed": true }),
    )
    .unwrap();
    let steps: Vec<StepRef> = vec!["dev.marin.test.hud/hud".parse().unwrap()];
    let program = ProgramInfo {
        name: Some("灯台守のマリン #7".into()),
        service: Some("マリンテレビ".into()),
        broadcast_time: Some("2026-12-05T21:00:05.000+09:00".into()),
        ..ProgramInfo::default()
    };
    let (items, failures) = host.render_overlays(&steps, &playing(program, 125_000));
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].corner, Corner::BottomLeft);
    assert_eq!(items[0].text, "灯台守のマリン #7");
    assert_eq!(items[0].subtext.as_deref(), Some("マリンテレビ · 02:05"));
    assert!(items[0].accent_rgba.is_some());
}

#[test]
fn overlay_without_program_permission_receives_blanked_program_info() {
    let config = install("overlay-no-program", &["hud"], |_, t| {
        t.replace("\"program\": true", "\"program\": false")
    });
    let host = load(config);
    let steps: Vec<StepRef> = vec!["dev.marin.test.hud/hud".parse().unwrap()];
    let program = ProgramInfo {
        name: Some("秘密の番組".into()),
        service: Some("マリンテレビ".into()),
        broadcast_time: Some("2026-12-05T21:00:05.000+09:00".into()),
        ..ProgramInfo::default()
    };
    let (items, failures) = host.render_overlays(&steps, &playing(program, 65_000));
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].corner, Corner::TopRight);
    assert_eq!(items[0].text, "01:05");
    assert_eq!(items[0].subtext, None);
}
