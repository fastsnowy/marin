//! Capture with plugins on fixtures/sample.ts: the bundled plugins from plugins/ and the
//! test-only plugins from marin-plugin-host's tests/support/fixtures.rs run in the save
//! pipeline at the stages the host assigns them.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use marin_capture::{
    CAPTION_TAG, CaptionBurnMode, CaptionBurnOptions, Format, Meta, SaveOptions, Screen, Target,
    open_session, save, save_with, send_with, send_with_caption,
};
use marin_core::VideoFrame;
use marin_image::RenderOptions;
use marin_plugin_host::{Host, HostConfig, PipelineConfig};

#[path = "../../marin-plugin-host/tests/support/fixtures.rs"]
mod fixtures;

fn fixture_session_frame() -> VideoFrame {
    fixture_frame_and_caption("sample.ts", 150 * 3003 + 1502).0
}

/// The frame `ticks` after the first picture of `fixtures/<name>`, and the caption it shows.
fn fixture_frame_and_caption(name: &str, ticks: i64) -> (VideoFrame, Option<Screen>) {
    let ts_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    let ts = std::fs::read(&ts_path)
        .expect("run scripts/make-fixture.sh and scripts/make-tracks-fixture.sh first");
    // One path per call: the tests run in parallel, and on Unix `create` deletes the file it
    // just opened, so a shared path makes the second test's delete fail.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("marin-capture-plugins-{}-{n}", std::process::id()));
    let packets = (ts.len() / marin_ts::PACKET_LEN + 1) as u64;
    let (mut w, buf) = marin_buffer::create(&path, NonZeroU64::new(packets).unwrap()).unwrap();
    ts.chunks(50_000).for_each(|c| w.append(c).unwrap());
    let pts0 = buf.with_index(|idx| idx.frames().next().unwrap().pts);
    let target = Target {
        pts: pts0.add_ticks(ticks),
        read_before: ts.len() as u64,
    };
    let s = open_session(&buf, target, std::time::Duration::from_secs(1)).unwrap();
    (
        s.frames[s.selected].clone(),
        s.caption_at(s.selected).cloned(),
    )
}

/// Root of a fresh test folder with the named plugins installed: a name in [`fixtures`] is
/// written from there, any other is built by scripts/build-plugins.sh.
fn host_with(test: &str, plugins: &[&str], edit: impl Fn(String) -> String) -> (Host, PathBuf) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("capture-{test}"));
    let _ = std::fs::remove_dir_all(&root);
    let built = root.join("built");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/build-plugins.sh");
    let ok = Command::new("bash")
        .arg(script)
        .arg("--fixtures")
        .arg(&built)
        .status()
        .unwrap();
    assert!(ok.success(), "scripts/build-plugins.sh failed");
    let installed = root.join("plugins");
    for name in plugins {
        if let Some(fixture) = fixtures::by_name(name) {
            fixture.write_with(&installed, &edit);
            continue;
        }
        copy_tree(&built.join(name), &installed.join(name));
        let manifest = installed.join(name).join("manifest.json");
        std::fs::write(&manifest, edit(std::fs::read_to_string(&manifest).unwrap())).unwrap();
    }
    (load_enabled(&installed, &root.join("data")), root)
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

/// Loads the plugins folder and starts every plugin in it.
fn load_enabled(plugins: &Path, data: &Path) -> Host {
    let (host, errors) = Host::load(HostConfig::new(plugins.to_path_buf(), data.to_path_buf())).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let ids: Vec<_> = host.manifests().map(|m| m.id.clone()).collect();
    for id in &ids {
        host.enable(id).unwrap();
    }
    host
}

fn read_png(path: &Path) -> (Vec<u8>, serde_json::Value) {
    let decoder = png::Decoder::new(BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut rgb).unwrap();
    let text = reader.info().utf8_text[0].get_text().unwrap();
    (rgb, serde_json::from_str(&text).unwrap())
}

/// What the frame-filters fixture's blank-rect does to its default rectangle [1200, 40, 200, 100].
fn blank_default_rect(frame: &mut VideoFrame) {
    for (i, plane) in frame.planes.iter_mut().enumerate() {
        let (value, s) = if i == 0 { (16, 0) } else { (128, 1) };
        for row in (40 >> s)..(140 >> s) {
            plane.data[row * plane.stride + (1200 >> s)..][..200 >> s].fill(value);
        }
    }
}

#[test]
fn the_yuv_processor_runs_before_rgb_conversion_and_the_rgb_one_after() {
    let frame = fixture_session_frame();
    let (host, root) = host_with("stages", &["frame-filters"], |t| t);
    let config: PipelineConfig = toml::from_str(
        // Listed RGB first on purpose: the stage, not the list order, puts blank-rect first.
        r#"processors = ["dev.marin.test.frame-filters/invert", "dev.marin.test.frame-filters/blank-rect"]"#,
    )
    .unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let meta = Meta {
        service: Some("マリンテレビ".into()),
        ..Meta::default()
    };

    let plain = save(&frame, &meta, &root.join("plain")).unwrap();
    let filtered = save_with(
        &frame,
        &meta,
        &root.join("filtered"),
        &SaveOptions {
            format: Format::Png,
            ..SaveOptions::default()
        },
        &pipeline,
    )
    .unwrap();
    assert!(
        filtered.plugin_failures.is_empty(),
        "{:?}",
        filtered.plugin_failures
    );
    let (plain_rgb, _) = read_png(&plain.path);
    let (filtered_rgb, _) = read_png(&filtered.path);

    // The reference: blank the rectangle in YUV, convert and resize, then invert.
    let mut blanked = frame.clone();
    blank_default_rect(&mut blanked);
    let opts = RenderOptions {
        crop: None,
        size: Some((1920, 1080)),
    };
    let expected: Vec<u8> = marin_image::render(&blanked, &opts)
        .unwrap()
        .data
        .iter()
        .map(|b| 255 - b)
        .collect();
    assert!(
        filtered_rgb == expected,
        "PNG is not invert(render(blank(yuv)))"
    );

    // Against the unfiltered capture: inverted everywhere except where the blanked rectangle
    // (x 1600..1867, y 40..140 at 1920 wide) and the resampling filter's reach change it.
    let near_rect = |x: usize, y: usize| (1590..1877).contains(&x) && (30..150).contains(&y);
    let mut changed_near = 0;
    for (i, (p, f)) in plain_rgb.chunks(3).zip(filtered_rgb.chunks(3)).enumerate() {
        let (x, y) = (i % 1920, i / 1920);
        let inverted_plain: Vec<u8> = p.iter().map(|b| 255 - b).collect();
        if near_rect(x, y) {
            changed_near += usize::from(f != inverted_plain.as_slice());
        } else {
            assert_eq!(
                f,
                inverted_plain.as_slice(),
                "pixel ({x}, {y}) away from the rectangle"
            );
        }
        if (1610..1857).contains(&x) && (50..130).contains(&y) {
            assert_eq!(
                f,
                [255, 255, 255],
                "inside the rectangle: inverted black at ({x}, {y})"
            );
        }
    }
    eprintln!("{changed_near} pixels near the rectangle differ from the inverted plain capture");
    assert!(changed_near > 266 * 100 / 2);
}

/// Each request's JSON body, and whether the file it names existed when it arrived.
type Seen = Arc<Mutex<Vec<(serde_json::Value, bool)>>>;

/// Answers 200 with `response_body` to every request and records it.
fn mock_sink_with(response_body: &'static str) -> (u16, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let existed = Path::new(body["path"].as_str().unwrap()).is_file();
            record.lock().unwrap().push((body, existed));
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });
    (port, seen)
}

/// Answers 200 to every request and records it.
fn mock_sink() -> (u16, Seen) {
    mock_sink_with(r#"{"status":"success"}"#)
}

#[test]
fn enrichers_name_the_capture_and_sinks_get_the_saved_file() {
    let frame = fixture_session_frame();
    let (port, seen) = mock_sink();
    let (host, root) = host_with("enrich-send", &["episode", "eagle-sink"], |t| {
        t.replace("localhost:41595", "127.0.0.1")
    });
    let sink = "dev.marin.eagle-sink".to_string().try_into().unwrap();
    let url = format!("http://127.0.0.1:{port}/api/item/addFromPath");
    host.set_settings(&sink, serde_json::json!({ "url": url }))
        .unwrap();
    let config: PipelineConfig = toml::from_str(
        r#"enrichers = ["dev.marin.test.episode/episode"]
           sinks = ["dev.marin.eagle-sink/add-from-path"]"#,
    )
    .unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let meta = Meta {
        program: Some("[新]灯台守のマリン #7「霧の夜に」".into()),
        service: Some("マリンテレビ".into()),
        ..Meta::default()
    };
    let saved = save_with(
        &frame,
        &meta,
        &root.join("out"),
        &SaveOptions {
            format: Format::Png,
            ..SaveOptions::default()
        },
        &pipeline,
    )
    .unwrap();
    assert!(
        saved.plugin_failures.is_empty(),
        "{:?}",
        saved.plugin_failures
    );
    assert!(
        saved
            .path
            .starts_with(root.join("out").join("灯台守のマリン"))
    );
    let (_, json) = read_png(&saved.path);
    assert_eq!(json["work"], "灯台守のマリン");
    assert_eq!(json["episode"], "7");
    assert_eq!(json["tags"], serde_json::json!(["新番組"]));

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (body, existed) = &seen[0];
    let sent_path = Path::new(body["path"].as_str().unwrap());
    assert_eq!(
        std::fs::canonicalize(sent_path).unwrap(),
        std::fs::canonicalize(&saved.path).unwrap()
    );
    assert!(existed, "the file was on disk when the sink ran");
    assert_eq!(
        body["tags"],
        serde_json::json!(["新番組", "灯台守のマリン"])
    );
}

#[test]
fn send_with_sends_via_temp_file_and_cleans_up_without_duplicate_save() {
    let frame = fixture_session_frame();
    let (port, seen) = mock_sink();
    let (host, _root) = host_with("send-only", &["episode", "eagle-sink"], |t| {
        t.replace("localhost:41595", "127.0.0.1")
    });
    let sink = "dev.marin.eagle-sink".to_string().try_into().unwrap();
    let url = format!("http://127.0.0.1:{port}/api/item/addFromPath");
    host.set_settings(&sink, serde_json::json!({ "url": url }))
        .unwrap();
    let config: PipelineConfig = toml::from_str(
        r#"enrichers = ["dev.marin.test.episode/episode"]
           sinks = ["dev.marin.eagle-sink/add-from-path"]"#,
    )
    .unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let meta = Meta {
        program: Some("[新]灯台守のマリン #7「霧の夜に」".into()),
        service: Some("マリンテレビ".into()),
        ..Meta::default()
    };
    let sent = send_with(
        &frame,
        &meta,
        &SaveOptions {
            format: Format::Png,
            ..SaveOptions::default()
        },
        &pipeline,
    )
    .unwrap();
    assert!(
        sent.plugin_failures.is_empty(),
        "{:?}",
        sent.plugin_failures
    );
    assert_eq!(sent.meta.work.as_deref(), Some("灯台守のマリン"));
    assert_eq!(sent.meta.episode.as_deref(), Some("7"));

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (body, existed) = &seen[0];
    assert!(existed, "temp file existed on disk while the sink ran");
    let sent_path = Path::new(body["path"].as_str().unwrap());
    assert!(
        sent_path.is_file(),
        "temp file stays briefly on disk so async sinks like Eagle can finish copying"
    );
    assert!(
        body["name"]
            .as_str()
            .unwrap()
            .starts_with("灯台守のマリン_"),
        "eagle item name uses enriched work name: {:?}",
        body["name"]
    );
    assert_eq!(
        body["tags"],
        serde_json::json!(["新番組", "灯台守のマリン"])
    );
    let _ = std::fs::remove_dir_all(sent_path.parent().unwrap());
}

#[test]
fn eagle_sink_reports_json_error_payload_on_http_200() {
    let frame = fixture_session_frame();
    let (port, seen) = mock_sink_with(r#"{"status":"error","message":"ENOENT: no such file"}"#);
    let (host, _root) = host_with("eagle-json-err", &["eagle-sink"], |t| {
        t.replace("localhost:41595", "127.0.0.1")
    });
    let sink = "dev.marin.eagle-sink".to_string().try_into().unwrap();
    let url = format!("http://127.0.0.1:{port}/api/item/addFromPath");
    host.set_settings(&sink, serde_json::json!({ "url": url }))
        .unwrap();
    let config: PipelineConfig =
        toml::from_str(r#"sinks = ["dev.marin.eagle-sink/add-from-path"]"#).unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let sent = send_with(&frame, &Meta::default(), &SaveOptions::default(), &pipeline).unwrap();
    assert_eq!(sent.plugin_failures.len(), 1);
    assert!(
        sent.plugin_failures[0].error.to_string().contains("ENOENT"),
        "expected ENOENT error, got: {}",
        sent.plugin_failures[0].error
    );
    let seen = seen.lock().unwrap();
    if let Some((body, _)) = seen.first()
        && let Some(p) = body["path"].as_str().and_then(|s| Path::new(s).parent())
    {
        let _ = std::fs::remove_dir_all(p);
    }
}

#[test]
fn send_with_caption_both_sends_the_clean_and_the_captioned_image_as_distinct_items() {
    // 1 s into tracks.ts, the first caption statement is on screen.
    let (frame, caption) = fixture_frame_and_caption("tracks.ts", 30 * 3003);
    let caption = caption.expect("a caption is on screen 1 s in");
    let (port, seen) = mock_sink();
    let (host, _root) = host_with("send-caption", &["episode", "eagle-sink"], |t| {
        t.replace("localhost:41595", "127.0.0.1")
    });
    let sink = "dev.marin.eagle-sink".to_string().try_into().unwrap();
    let url = format!("http://127.0.0.1:{port}/api/item/addFromPath");
    host.set_settings(&sink, serde_json::json!({ "url": url }))
        .unwrap();
    let config: PipelineConfig = toml::from_str(
        r#"enrichers = ["dev.marin.test.episode/episode"]
           sinks = ["dev.marin.eagle-sink/add-from-path"]"#,
    )
    .unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let meta = Meta {
        program: Some("[新]灯台守のマリン #7「霧の夜に」".into()),
        service: Some("マリンテレビ".into()),
        ..Meta::default()
    };
    let burn = CaptionBurnOptions {
        mode: CaptionBurnMode::Both,
        ..CaptionBurnOptions::default()
    };
    let sent = send_with_caption(
        &frame,
        &meta,
        &SaveOptions::default(),
        &pipeline,
        Some(&caption),
        &burn,
    )
    .unwrap();
    assert_eq!(sent.len(), 2);
    for s in &sent {
        assert!(s.plugin_failures.is_empty(), "{:?}", s.plugin_failures);
        assert_eq!(s.meta.work.as_deref(), Some("灯台守のマリン"));
    }
    assert!(
        sent[0].image != sent[1].image,
        "the second image has the caption burned in"
    );
    assert!(!sent[0].meta.tags.iter().any(|t| t == CAPTION_TAG));
    assert!(sent[1].meta.tags.iter().any(|t| t == CAPTION_TAG));

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "the sink ran once per image");
    let leaf = |i: usize| {
        Path::new(seen[i].0["path"].as_str().unwrap())
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned()
    };
    assert!(seen.iter().all(|(_, existed)| *existed));
    assert_eq!(leaf(1), leaf(0).replace(".png", "_sub.png"));
    let clean_name = seen[0].0["name"].as_str().unwrap();
    let sub_name = seen[1].0["name"].as_str().unwrap();
    assert!(clean_name.starts_with("灯台守のマリン_"), "{clean_name}");
    assert_ne!(clean_name, sub_name);
    assert!(sub_name.ends_with("_sub"), "{sub_name}");
    assert_eq!(
        seen[0].0["tags"],
        serde_json::json!(["新番組", "灯台守のマリン"])
    );
    assert_eq!(
        seen[1].0["tags"],
        serde_json::json!(["新番組", CAPTION_TAG, "灯台守のマリン"])
    );
    for (body, _) in seen.iter() {
        let _ =
            std::fs::remove_dir_all(Path::new(body["path"].as_str().unwrap()).parent().unwrap());
    }
}

/// One plugin with an enricher, a processor and a sink: the enricher's subtitle and extra
/// reach the PNG metadata and the sink, and the processor sees the program as `ctx.program`.
const META_PROBE_MANIFEST: &str = r#"{
  "id": "dev.marin.test.meta-probe",
  "name": "Meta probe (test)",
  "version": "0.1.0",
  "minAppVersion": "0.1.0",
  "permissions": { "capture": true, "program": true, "storage": true }
}"#;

const META_PROBE: &str = r#"import { Plugin } from "marin";

export default class MetaProbe extends Plugin {
  onload() {
    this.addEnricher({
      id: "subtitle",
      name: "Subtitle",
      enrich: () => ({ subtitle: "霧の夜に", extra: { source: "probe" } }),
    });
    this.addProcessor({
      id: "stamp",
      name: "Stamp when the program is known",
      format: "rgb8",
      process(frame, ctx) {
        if (ctx.program && ctx.program.name && ctx.program.name.includes("マリン")) {
          frame.planes[0].data.set([1, 2, 3], 0);
        }
      },
    });
    this.addSink({
      id: "record",
      name: "Record the meta",
      send: (capture) => marin.storage.setJson("last", capture.meta),
    });
  }
}
"#;

#[test]
fn subtitle_and_extra_reach_the_png_and_sinks_and_processors_see_the_program() {
    let frame = fixture_session_frame();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("capture-meta-probe");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("plugins/meta-probe")).unwrap();
    std::fs::write(root.join("plugins/meta-probe/manifest.json"), META_PROBE_MANIFEST).unwrap();
    std::fs::write(root.join("plugins/meta-probe/main.js"), META_PROBE).unwrap();
    let host = load_enabled(&root.join("plugins"), &root.join("data"));
    let config: PipelineConfig = toml::from_str(
        r#"enrichers = ["dev.marin.test.meta-probe/subtitle"]
           processors = ["dev.marin.test.meta-probe/stamp"]
           sinks = ["dev.marin.test.meta-probe/record"]"#,
    )
    .unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let meta = Meta {
        program: Some("灯台守のマリン #7".into()),
        work: Some("灯台守のマリン".into()),
        ..Meta::default()
    };
    let saved = save_with(
        &frame,
        &meta,
        &root.join("out"),
        &SaveOptions::default(),
        &pipeline,
    )
    .unwrap();
    assert!(saved.plugin_failures.is_empty(), "{:?}", saved.plugin_failures);
    assert_eq!(saved.meta.subtitle.as_deref(), Some("霧の夜に"));
    let (rgb, json) = read_png(&saved.path);
    assert_eq!(&rgb[..3], &[1, 2, 3], "the processor saw ctx.program");
    assert_eq!(json["subtitle"], "霧の夜に");
    assert_eq!(json["extra"], serde_json::json!({ "source": "probe" }));

    let recorded = std::fs::read_to_string(
        root.join("data/dev.marin.test.meta-probe/storage/last"),
    )
    .unwrap();
    let recorded: serde_json::Value = serde_json::from_str(&recorded).unwrap();
    assert_eq!(recorded["subtitle"], "霧の夜に");
    assert_eq!(recorded["extra"], serde_json::json!({ "source": "probe" }));
    assert_eq!(recorded["program"], "灯台守のマリン #7");

    // Copying renders without the save's metadata, so the processor gets no program.
    let (image, failures) =
        marin_capture::render_with(&frame, &SaveOptions::default(), &pipeline).unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    assert_ne!(&image.data[..3], &[1, 2, 3]);
}
