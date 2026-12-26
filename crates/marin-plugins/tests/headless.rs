use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use marin_plugins::api::{
    AppUpdate, ButtonSpec, CaptureFile, CaptureImage, Chapter, ChapterKind, CommandInfo, CommandSpec, Enrichment, MediaInfo, NotifyLevel, Place,
    Program, Recording, RecordingFile, RecordingSource, Region, Reservation, Service, SinkFile, SinkKind, TitleParts,
};
use marin_plugins::filter::{FilterChain, NativeFilters, YuvFrame};
use marin_plugins::{Event, HostData, HostReply, Outgoing, Plugin, State, Surface};
use nsh_engine::{Engine, EngineConfig, Limits};
use serde_json::json;

/// Builds `src` into a folder of its own: tests running at once never share one.
fn built(name: &str, src: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{n}"));
    marin_plugins::build::build(src, &out, false).unwrap();
    out
}

fn hello(name: &str) -> PathBuf {
    built(name, &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/hello"))
}

fn fixture(name: &str) -> PathBuf {
    built(&format!("fixture-{name}"), &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name))
}

fn wait_outgoing(plugin: &Plugin, n: usize) -> Vec<Outgoing> {
    let mut got = Vec::new();
    for _ in 0..300 {
        got.extend(plugin.take_outgoing());
        if got.len() >= n {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    got
}

fn notices(out: Vec<Outgoing>) -> Vec<String> {
    out.into_iter()
        .filter_map(|o| match o {
            Outgoing::Notify { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn wait_notice(plugin: &Plugin) -> String {
    for _ in 0..300 {
        if let Some(text) = notices(plugin.take_outgoing()).pop() {
            return text;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no notice; errors: {:?}", plugin.errors());
}

/// Waits until the headless engine has run `main` far enough to register its command.
fn started(plugin: &Plugin, command: &str) {
    for _ in 0..300 {
        if plugin.commands().iter().any(|c| c.id == command) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{command} was not registered; errors: {:?}", plugin.errors());
}

#[test]
fn commands_register_with_their_shortcuts_and_run_by_id() {
    let plugin = Plugin::open(&hello("hello-commands")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    assert_eq!(
        plugin.commands(),
        vec![CommandSpec { id: "hello.greet".into(), label: "あいさつする".into(), shortcuts: vec!["secondary-shift-h".into()] }]
    );
    assert!(plugin.take_outgoing().contains(&Outgoing::Commands { plugin: "dev.marin.hello".into() }));

    plugin.run_command("hello.greet").unwrap();
    assert_eq!(wait_notice(&plugin), "こんにちは");
    assert!(plugin.run_command("hello.nope").is_err());
}

#[test]
fn typed_events_reach_their_listeners() {
    let plugin = Plugin::open(&hello("hello-events")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    plugin.emit(Event::Tuned(Service { name: "TOKYO MX1".into(), ..Default::default() }));
    assert_eq!(wait_notice(&plugin), "hello: TOKYO MX1 を選局しました");
    plugin.emit(Event::RecordingStopped(RecordingFile { path: "/rec/a.ts".into(), duration_ms: Some(1.0) }));
    assert_eq!(wait_notice(&plugin), "録画を保存しました: /rec/a.ts");
}

#[test]
fn settings_are_validated_saved_per_plugin_and_delivered() {
    let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("settings-data/dev.marin.hello");
    let _ = std::fs::remove_dir_all(&data);
    let mut plugin = Plugin::open(&hello("hello-settings")).unwrap();
    plugin.set_data_dir(data.clone());
    assert_eq!(plugin.settings(), json!({ "greeting": "こんにちは", "mono_logo": false }).as_object().unwrap().clone());
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");

    let bad = json!({ "greeting": 1, "nope": true }).as_object().unwrap().clone();
    assert_eq!(plugin.set_settings(bad).unwrap_err(), vec!["greeting: not a string", "nope: no such setting"]);

    plugin.set_settings(json!({ "greeting": "やあ" }).as_object().unwrap().clone()).unwrap();
    // The `settings` event is queued before the command, so the command sees the new value.
    plugin.run_command("hello.greet").unwrap();
    assert_eq!(wait_notice(&plugin), "やあ");

    let mut again = Plugin::open(&hello("hello-settings")).unwrap();
    again.set_data_dir(data);
    assert_eq!(again.settings()["greeting"], "やあ");
}

#[test]
fn the_enricher_gets_a_programme_and_returns_typed_metadata() {
    let plugin = Plugin::open(&hello("hello-enrich")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    let program = Program { name: "【新】作品名 #1".into(), ..Default::default() };
    let enriched = plugin.enrich(&program, Duration::from_secs(5)).unwrap();
    assert_eq!(enriched, Some(Enrichment { work: Some("作品名 #1".into()), tags: vec!["hello".into()], ..Default::default() }));
}

#[test]
fn the_title_normalizer_reads_titles_in_order_and_leaves_others_to_marin() {
    let plugin = Plugin::open(&hello("hello-titles")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    assert!(plugin.provides().titles);
    let titles = vec!["作品名 特別編 ＃１２".to_owned(), "ニュース7".to_owned()];
    let parts = plugin.normalize_titles(titles, Duration::from_secs(5)).unwrap();
    assert_eq!(parts, vec![Some(TitleParts { series: Some("作品名".into()), episode: None }), None]);
}

#[test]
fn the_chapter_provider_answers_for_a_file() {
    let plugin = Plugin::open(&hello("hello-chapters")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    let media = MediaInfo { source: "/rec/a.ts".into(), duration_ms: Some(60_000.0), ..Default::default() };
    let chapters = plugin.chapters(&media, Duration::from_secs(5)).unwrap();
    assert_eq!(
        chapters,
        vec![
            Chapter { start_ms: 0.0, end_ms: Some(30_000.0), kind: ChapterKind::Main, title: Some("前半".into()) },
            Chapter { start_ms: 30_000.0, end_ms: None, kind: ChapterKind::Main, title: Some("後半".into()) },
        ]
    );
}

#[test]
fn the_sink_gets_a_capture_with_its_bytes_and_a_recording_by_path() {
    let plugin = Plugin::open(&hello("hello-sink")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    assert!(plugin.provides().sink);
    let capture = SinkFile {
        kind: SinkKind::Capture,
        path: "/cap/a.png".into(),
        mime: "image/png".into(),
        data: Some(vec![0; 4096]),
        ..Default::default()
    };
    plugin.sink(capture, Duration::from_secs(5)).unwrap();
    assert_eq!(wait_notice(&plugin), "capture: /cap/a.png (4096 bytes)");
    let recording = SinkFile { kind: SinkKind::Recording, path: "/rec/a.ts".into(), mime: "video/mp2t".into(), ..Default::default() };
    plugin.sink(recording, Duration::from_secs(5)).unwrap();
    assert_eq!(wait_notice(&plugin), "recording: /rec/a.ts (0 bytes)");
}

#[test]
fn buttons_show_where_they_ask_and_a_capture_button_gets_the_rendered_image() {
    let plugin = Plugin::open(&hello("hello-buttons")).unwrap();
    let engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    let button = |id: &str, label: &str, place| ButtonSpec { id: id.into(), label: label.into(), place };
    assert_eq!(
        plugin.buttons(),
        [
            button("hello.inspect", "サイズを表示", Place::Capture),
            button("hello.tone", "色調補正", Place::Capture),
            button("hello.frame", "フレーム情報", Place::Capture),
            button("hello.live", "ライブへ", Place::Player)
        ]
    );
    let image = CaptureImage {
        data: vec![0; 2048],
        mime: "image/png".into(),
        name: "a.png".into(),
        width: 1920,
        height: 1080,
        ..Default::default()
    };
    plugin.press_button("hello.inspect", Some(image.clone()), Duration::from_secs(5)).unwrap();
    assert_eq!(wait_notice(&plugin), "a.png: 1920x1080 image/png (2048 bytes)");
    assert!(plugin.press_button("nope", Some(image), Duration::from_secs(5)).is_err());
    drop(engine);
    assert!(plugin.buttons().is_empty(), "the buttons go with their engine");
}

#[test]
fn a_plugin_opens_and_closes_only_the_windows_it_declares() {
    let plugin = Plugin::open(&hello("hello-window")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    plugin.press_button("hello.tone", None, Duration::from_secs(5)).unwrap();
    let opened: Vec<_> = wait_outgoing(&plugin, 1).into_iter().filter(|o| matches!(o, Outgoing::OpenWindow { .. })).collect();
    assert_eq!(opened, [Outgoing::OpenWindow { plugin: "dev.marin.hello".into(), id: "tone".into() }]);

    let view = plugin.open_view(Surface::Window("tone".into())).unwrap();
    assert!(!view.transparent);
    assert_eq!(view.host.params()["kind"], "window");
}

struct Data;

impl HostData for Data {
    fn services(&self) -> Vec<Service> {
        vec![Service { name: "TOKYO MX1".into(), network_id: 32391, service_id: 23608, channel_type: Some("GR".into()) }]
    }
    fn programs(&self, network_id: u32, service_id: u32) -> Vec<Program> {
        vec![Program { name: format!("{network_id}/{service_id}"), ..Default::default() }]
    }
    fn commands(&self) -> Vec<CommandInfo> {
        vec![CommandInfo { id: "toggle-pause".into(), label: "再生 / 一時停止".into(), ..Default::default() }]
    }
    fn plugin_order(&self) -> Vec<String> {
        vec!["dev.test.control".into()]
    }
    fn window_always_on_top(&self, plugin: &str, id: &str) -> Option<bool> {
        (plugin == "dev.test.on-top" && id == "chosen").then_some(false)
    }
    fn app_settings(&self) -> serde_json::Value {
        json!({ "format": "png" })
    }
    fn sample_frames(&self, request: marin_plugins::filter::SampleRequest, reply: marin_plugins::filter::SampleReply) {
        let (w, h) = (request.region.width, request.region.height);
        let sample = |i: usize| marin_plugins::api::FrameSample { data: vec![i as u8; (w * h * 3 / 2) as usize], width: w, height: h, pts_ms: i as f64 * 33.0 };
        reply(Ok((0..request.count).map(sample).collect()));
    }
    fn capture_images(&self, caption: Option<marin_plugins::api::CaptureCaption>, _single: bool, reply: marin_plugins::CaptureImagesReply) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let clean = CaptureImage { name: "a.png".into(), width: 1920, height: 1080, captioned: false, ..Default::default() };
            let burned = CaptureImage { name: "a_sub.png".into(), width: 1920, height: 1080, captioned: true, ..Default::default() };
            let out = match caption {
                Some(marin_plugins::api::CaptureCaption::Burned) => vec![burned],
                Some(marin_plugins::api::CaptureCaption::Both) => vec![clean, burned],
                _ => vec![clean],
            };
            reply(Ok(out));
        });
    }
    fn recordings(&self, source: RecordingSource, reply: HostReply<Vec<Recording>>) {
        reply(match source {
            RecordingSource::Epgstation => Ok(vec![Recording { id: "12".into(), source, title: "録画".into(), playable: true, ..Default::default() }]),
            _ => Err(format!("{source:?} is not set up")),
        });
    }
    fn captures(&self, reply: HostReply<Vec<CaptureFile>>) {
        reply(Ok(vec![CaptureFile { path: "/c/a.png".into(), ..Default::default() }]));
    }
    fn reservations(&self, reply: HostReply<Vec<Reservation>>) {
        reply(Ok(Vec::new()));
    }
    fn reserve(&self, network_id: u32, service_id: u32, event_id: u32, reply: HostReply<Reservation>) {
        let id = format!("{network_id}-{service_id}-{event_id}");
        std::thread::spawn(move || reply(Ok(Reservation { id, event_id: Some(event_id), ..Default::default() })));
    }
    fn cancel_reservation(&self, _id: String, reply: HostReply<()>) {
        reply(Ok(()));
    }
    fn check_update(&self, reply: HostReply<AppUpdate>) {
        reply(Ok(AppUpdate { current: "1".into(), latest: "2".into(), available: true, ..Default::default() }));
    }
    fn install_update(&self, reply: HostReply<bool>) {
        std::thread::spawn(move || reply(Ok(true)));
    }
}

#[test]
fn a_plugin_reads_the_state_and_the_host_data_and_runs_actions() {
    let plugin = Plugin::open(&fixture("control")).unwrap();
    plugin.set_host_data(std::sync::Arc::new(Data));
    plugin.set_state(State { title: "テスト番組".into(), paused: true, ..Default::default() });
    let _engine = plugin.start_headless().unwrap();
    let out = wait_outgoing(&plugin, 13);
    let runs: Vec<_> = out.iter().filter_map(|o| if let Outgoing::Run { action, .. } = o { Some(serde_json::to_value(action).unwrap()) } else { None }).collect();
    assert_eq!(
        runs,
        [
            json!({ "type": "command", "command": "toggle-pause" }),
            json!({ "type": "seekBy", "ms": -10000.0 }),
            json!({ "type": "command", "command": "other.go", "plugin": "dev.test.other" }),
            json!({ "type": "playRecording", "source": "epgstation", "id": "12" }),
            json!({ "type": "captureNow" }),
            json!({ "type": "selectCaptureFrame", "index": 3 }),
            json!({ "type": "seekCapture", "positionMs": 1234.0 }),
            json!({ "type": "selectTracks", "videoPid": 273 })
        ]
    );
    assert!(out.iter().any(|o| matches!(o, Outgoing::Filters { .. })));
    assert_eq!(plugin.filters()[0].name, "color");
    assert!(out.iter().any(|o| matches!(o, Outgoing::SetSettings { values, .. } if values["greeting"] == "hi")));
    assert!(out.contains(&Outgoing::OpenUrl { plugin: "dev.test.control".into(), url: "https://example.com/".into() }));
    assert!(out.contains(&Outgoing::OpenPanel { plugin: "dev.test.control".into(), id: "side".into() }));
    let all_notices = notices(out);
    assert_eq!(all_notices.len(), 2);
    assert_eq!(
        all_notices[0],
        r#"{"title":"テスト番組","paused":true,"services":["TOKYO MX1"],"programs":"32391/23608","commands":["toggle-pause"],"format":"png","image":"a.png 1920x1080","samples":"3 64x32 66ms","recordings":["epgstation:12 録画"],"captures":["/c/a.png"],"reserved":"32391-23608-7 7","reservations":[],"update":"2","bad":["no built-in command `jump`","no settings page `general`","volume 2 is not 0 to 1","only http and https URLs open","no panel `nope` in plugin.json","Konomitv is not set up","a region is 1 to 262144 pixels"]}"#
    );
    assert_eq!(all_notices[1], r#"{"imageBurned":true,"images":["a.png:clean","a_sub.png:sub"]}"#);
}

#[test]
fn a_plugin_reads_and_changes_the_plugin_order() {
    let plugin = Plugin::open(&fixture("plugin-order")).unwrap();
    plugin.set_host_data(std::sync::Arc::new(Data));
    let _engine = plugin.start_headless().unwrap();
    let out = wait_outgoing(&plugin, 1);
    let runs: Vec<_> = out.iter().filter_map(|o| if let Outgoing::Run { action, .. } = o { Some(serde_json::to_value(action).unwrap()) } else { None }).collect();
    assert_eq!(runs, [json!({ "type": "setPluginOrder", "order": ["dev.test.plugin-order", "dev.test.control"] })]);
}

#[test]
fn a_plugin_installs_the_update_and_learns_that_marin_restarts() {
    let plugin = Plugin::open(&fixture("install-update")).unwrap();
    plugin.set_host_data(std::sync::Arc::new(Data));
    let _engine = plugin.start_headless().unwrap();
    assert_eq!(wait_notice(&plugin), "restarting true");
}

#[test]
fn notifications_carry_their_level_and_are_cut_to_length() {
    let plugin = Plugin::open(&fixture("sandboxed")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    plugin.emit(Event::Tuned(Service { name: "long".into(), ..Default::default() }));
    let out = wait_outgoing(&plugin, 1);
    let [Outgoing::Notify { text, level, .. }] = out.as_slice() else { panic!("{out:?}") };
    assert_eq!((text.chars().count(), *level), (marin_plugins::MAX_NOTIFY_CHARS, NotifyLevel::Warn));
}

#[test]
fn a_plugin_selects_native_filters_and_processes_a_small_region_in_js() {
    let plugin = Plugin::open(&hello("hello-filters")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "hello.greet");
    let _ = plugin.take_outgoing();
    plugin.set_settings(json!({ "mono_logo": true }).as_object().unwrap().clone()).unwrap();
    let filters = filters_out(&plugin);
    assert_eq!(filters[0].region, Some(Region { x: 0, y: 0, width: 320, height: 120 }));

    let (w, h) = (640usize, 360usize);
    let mut y = vec![16u8; w * h];
    let (mut u, mut v) = (vec![128u8; w * h / 4], vec![128u8; w * h / 4]);
    let mut frame = YuvFrame { width: w as u32, height: h as u32, y: &mut y, u: &mut u, v: &mut v, y_stride: w, uv_stride: w / 2 };
    let mut chain = FilterChain::default();
    chain.set("dev.marin.hello", &filters, &NativeFilters).unwrap();
    chain.apply(&mut frame);
    assert!(plugin.process_region(&mut frame, Duration::from_secs(5)).unwrap());
    // Native color brightens the black logo box to mid grey; the JS processor inverts its region
    // (16,16 64x32) of that.
    let grey = y[0];
    assert!((120..=130).contains(&grey), "{grey}");
    assert_eq!((y[319], y[320], y[120 * w]), (grey, 16, 16));
    assert_eq!((y[16 * w + 16], y[47 * w + 79], y[48 * w + 16]), (255 - grey, 255 - grey, grey));
}

fn filters_out(plugin: &Plugin) -> Vec<marin_plugins::api::FilterSpec> {
    for _ in 0..300 {
        if plugin.take_outgoing().iter().any(|o| matches!(o, Outgoing::Filters { .. })) {
            return plugin.filters();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no filters; errors: {:?}", plugin.errors());
}

#[test]
fn fetch_outside_declared_hosts_is_refused() {
    let plugin = Plugin::open(&fixture("sandboxed")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let program = Program { name: "https://example.com/".into(), ..Default::default() };
    let answer = plugin.enrich(&program, Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(answer.extra, [("code".into(), "ERR_ACCESS_DENIED".into()), ("permission".into(), "network".into())].into());
}

#[test]
fn a_call_past_its_budget_is_cut_off_and_the_plugin_goes_on() {
    let mut plugin = Plugin::open(&fixture("sandboxed")).unwrap();
    plugin.limits = Limits { call_budget: Duration::from_millis(100), ..plugin.limits };
    let _engine = plugin.start_headless().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    plugin.emit(Event::Tuned(Service { name: "spin".into(), ..Default::default() }));
    plugin.emit(Event::Tuned(Service { name: "ping".into(), ..Default::default() }));
    assert_eq!(wait_notice(&plugin), "pong ping");
    assert!(plugin.errors().iter().any(|e| e.contains("budget")), "{:?}", plugin.errors());
}

#[test]
fn a_runaway_plugin_never_stalls_the_caller() {
    let plugin = Plugin::open(&fixture("sandboxed")).unwrap();
    let _engine = plugin.start_headless().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    plugin.emit(Event::Tuned(Service { name: "spin".into(), ..Default::default() }));
    std::thread::sleep(Duration::from_millis(50));

    let started = Instant::now();
    for i in 0..10_000 {
        plugin.set_state(State { position_ms: Some(i as f64), ..Default::default() });
        plugin.emit(Event::Tuned(Service { name: format!("t{i}"), ..Default::default() }));
    }
    let emitting = started.elapsed();
    assert!(emitting < Duration::from_millis(200), "emitting took {emitting:?}");
    assert!(plugin.dropped() > 0);

    let started = Instant::now();
    let program = Program::default();
    assert!(plugin.enrich(&program, Duration::from_millis(50)).is_err());
    assert!(started.elapsed() < Duration::from_millis(150), "{:?}", started.elapsed());
}

#[derive(serde::Deserialize)]
struct Report {
    players: u32,
    #[serde(rename = "lastPosition")]
    last_position: f64,
    recordings: u64,
    #[serde(rename = "inOrder")]
    in_order: bool,
}

#[test]
fn a_slow_listener_gets_the_newest_state_and_discrete_events_in_order_up_to_the_queue() {
    let mut plugin = Plugin::open(&fixture("backpressure")).unwrap();
    plugin.queue = 64;
    let _engine = plugin.start_headless().unwrap();
    started(&plugin, "report");

    let started = Instant::now();
    for i in 0..300 {
        plugin.set_state(State { position_ms: Some(i as f64), ..Default::default() });
        plugin.emit(Event::RecordingStopped(RecordingFile { path: String::new(), duration_ms: Some(i as f64) }));
    }
    plugin.set_state(State { position_ms: Some(9999.0), ..Default::default() });
    assert!(started.elapsed() < Duration::from_millis(50), "emitting took {:?}", started.elapsed());
    std::thread::sleep(Duration::from_millis(300));
    plugin.run_command("report").unwrap();

    let report: Report = serde_json::from_str(&wait_notice(&plugin)).unwrap();
    assert_eq!(report.last_position, 9999.0);
    assert!(report.players < 300, "{} player events were delivered", report.players);
    assert!(report.in_order);
    assert_eq!(report.recordings + plugin.dropped(), 300);
    assert!(plugin.dropped() > 0);
}

#[test]
fn a_view_attaches_reloads_and_detaches_with_its_view() {
    let plugin = Plugin::open(&fixture("views")).unwrap();
    let view = plugin.open_view(Surface::Panel("side".into())).unwrap();
    assert!(!view.transparent);
    assert_eq!(view.host.params()["kind"], "panel");
    let start = |host: nsh_engine::HostChannel| {
        let config = EngineConfig {
            ui_sets: marin_plugins::ui_sets(),
            host,
            ..EngineConfig::new(plugin.bundle(&Surface::Panel("side".into())).unwrap())
        };
        Engine::start(config, || nsh_core::ApproxTextEngine, Discard).unwrap()
    };

    let first = start(view.host.clone());
    started(&plugin, "panel.ping");
    plugin.run_command("panel.ping").unwrap();
    assert_eq!(wait_notice(&plugin), "panel/side attached=true");
    assert_eq!(plugin.commands().len(), 3, "ping, post and filter");
    drop(first);

    let reloaded = start(view.host.clone());
    std::thread::sleep(Duration::from_millis(300));
    plugin.run_command("panel.ping").unwrap();
    assert_eq!(wait_notice(&plugin), "panel/side attached=true");
    assert_eq!(plugin.commands().len(), 3);

    let host = view.host.clone();
    drop(view);
    assert!(plugin.commands().is_empty());
    drop(reloaded);
    let _closed = start(host);
    std::thread::sleep(Duration::from_millis(300));
    assert!(plugin.commands().is_empty());
}

#[test]
fn an_engines_filters_go_when_it_ends() {
    let plugin = Plugin::open(&fixture("views")).unwrap();
    let _main = plugin.start_headless().unwrap();
    started(&plugin, "main.ready");
    let view = plugin.open_view(Surface::Panel("side".into())).unwrap();
    let config = EngineConfig {
        ui_sets: marin_plugins::ui_sets(),
        host: view.host.clone(),
        ..EngineConfig::new(plugin.bundle(&Surface::Panel("side".into())).unwrap())
    };
    let panel = Engine::start(config, || nsh_core::ApproxTextEngine, Discard).unwrap();
    started(&plugin, "panel.filter");
    plugin.run_command("main.filter").unwrap();
    filters_out(&plugin);
    plugin.run_command("panel.filter").unwrap();
    let names = |f: Vec<marin_plugins::api::FilterSpec>| f.into_iter().map(|f| f.params["brightness"].as_f64()).collect::<Vec<_>>();
    assert_eq!(names(filters_out(&plugin)), [Some(10.0), Some(20.0)], "main's, then the panel's");
    drop(view);
    drop(panel);
    assert_eq!(names(filters_out(&plugin)), [Some(10.0)], "the panel's went with it");
}

#[test]
fn a_message_reaches_the_plugins_other_engines_only() {
    let plugin = Plugin::open(&fixture("views")).unwrap();
    let _main = plugin.start_headless().unwrap();
    started(&plugin, "main.ready");
    let view = plugin.open_view(Surface::Panel("side".into())).unwrap();
    let config = EngineConfig {
        ui_sets: marin_plugins::ui_sets(),
        host: view.host.clone(),
        ..EngineConfig::new(plugin.bundle(&Surface::Panel("side".into())).unwrap())
    };
    let _panel = Engine::start(config, || nsh_core::ApproxTextEngine, Discard).unwrap();
    started(&plugin, "panel.post");
    plugin.run_command("panel.post").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(notices(plugin.take_outgoing()), [r#"main got {"from":"panel"}"#]);
}

struct Discard;

impl nsh_engine::MountSink for Discard {
    fn submit(&self, _batch: nsh_core::MountBatch) {}
}


#[test]
fn the_bundled_capture_tone_turns_its_settings_into_capture_filters_and_its_panel_mounts() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/marin-shell/bundled/capture-tone");
    let plugin = Plugin::open(&dir).unwrap();
    let _main = plugin.start_headless().unwrap();
    let set = |values: serde_json::Value| {
        let mut all = plugin.settings();
        all.extend(values.as_object().unwrap().clone());
        plugin.set_settings(all).unwrap();
        filters_out(&plugin)
    };
    let filters = set(json!({ "brightness": 20, "sharpness": 150 }));
    let got: Vec<_> = filters.iter().map(|f| (f.name.as_str(), f.scope, f.params.clone())).collect();
    use marin_plugins::api::FilterScope::Capture;
    assert_eq!(
        got,
        [
            ("color", Capture, json!({ "brightness": 20, "contrast": 100, "saturation": 100, "gamma": 1 })),
            ("sharpen", Capture, json!({ "amount": 150 })),
        ]
    );
    assert!(FilterChain::default().set("t", &filters, &NativeFilters).is_ok(), "marin's filters take them");
    assert!(set(json!({ "brightness": 0, "sharpness": 0 })).is_empty(), "neutral settings turn them off");

    let view = plugin.open_view(Surface::Panel("tone".into())).unwrap();
    let config = EngineConfig { ui_sets: marin_plugins::ui_sets(), host: view.host.clone(), ..EngineConfig::new(plugin.bundle(&Surface::Panel("tone".into())).unwrap()) };
    let _panel = Engine::start(config, || nsh_core::ApproxTextEngine, Discard).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(plugin.errors(), Vec::<String>::new());
}

fn inline_plugin(name: &str, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let src = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("src-{name}-{n}"));
    let _ = std::fs::remove_dir_all(&src);
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("plugin.json"), manifest).unwrap();
    for (file, body) in files {
        std::fs::write(src.join(file), body).unwrap();
    }
    built(name, &src)
}

#[test]
fn host_version_returns_running_package_version() {
    let dir = inline_plugin(
        "host-version",
        r#"{"id":"dev.test.host-version","name":"HostVersion","version":"0.1.0","api":2,"main":"main.ts","capabilities":{}}"#,
        &[(
            "main.ts",
            r#"import { Marin } from "@marin/host";
Marin.notify(Marin.hostVersion());
"#,
        )],
    );
    let plugin = Plugin::open(&dir).unwrap();
    let _engine = plugin.start_headless().unwrap();
    assert_eq!(wait_notice(&plugin), env!("CARGO_PKG_VERSION"));
}

#[test]
fn ipc_connect_is_gated_by_capabilities_ipc() {
    let dir = inline_plugin(
        "ipc-denied",
        r#"{"id":"dev.test.ipc-denied","name":"IPC","version":"0.1.0","api":2,"main":"main.ts","capabilities":{}}"#,
        &[(
            "main.ts",
            r#"import { Marin } from "@marin/host";
try {
  Marin.ipcConnect("discord-ipc-0", () => {}, () => {});
  Marin.notify("unexpected");
} catch (e: any) {
  Marin.notify(String(e.message ?? e));
}
"#,
        )],
    );
    let plugin = Plugin::open(&dir).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let msg = wait_notice(&plugin);
    assert!(msg.contains(r#"ipc "discord-ipc-0" is not allowed by capabilities.ipc"#), "{msg}");
}

#[cfg(unix)]
#[test]
fn ipc_connect_allows_matching_pattern_and_caps_open_connections() {
    let sock_name = format!("marin-cap-test-{}", std::process::id());
    let dir_path = std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    let sock_path = dir_path.join(&sock_name);
    let _ = std::fs::remove_file(&sock_path);
    let listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
    let server = std::thread::spawn(move || {
        let mut conns = Vec::new();
        for _ in 0..8 {
            conns.push(listener.accept().unwrap().0);
        }
        conns
    });

    let main_ts = format!(
        r#"import {{ Marin }} from "@marin/host";
let denied = "";
try {{
  Marin.ipcConnect("other-ipc-0", () => {{}}, () => {{}});
}} catch (e: any) {{
  denied = String(e.message ?? e);
}}
const handles: number[] = [];
for (let i = 0; i < 8; i++) {{
  handles.push(Marin.ipcConnect("{sock_name}", () => {{}}, () => {{}}));
}}
let capped = "";
try {{
  Marin.ipcConnect("{sock_name}", () => {{}}, () => {{}});
}} catch (e: any) {{
  capped = String(e.message ?? e);
}}
for (const h of handles) Marin.ipcClose(h);
Marin.notify(JSON.stringify({{ denied, opened: handles.length, capped }}));
"#
    );
    let dir = inline_plugin(
        "ipc-allowed",
        r#"{"id":"dev.test.ipc-allowed","name":"IPC","version":"0.1.0","api":2,"main":"main.ts","capabilities":{"ipc":["marin-cap-test-*"]}}"#,
        &[("main.ts", &main_ts)],
    );
    let plugin = Plugin::open(&dir).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let report: serde_json::Value = serde_json::from_str(&wait_notice(&plugin)).unwrap();
    assert!(report["denied"].as_str().unwrap_or_default().contains("not allowed by capabilities.ipc"), "{report}");
    assert_eq!(report["opened"], 8);
    assert!(report["capped"].as_str().unwrap_or_default().contains("too many open IPC connections"), "{report}");
    drop(server.join().unwrap());
    let _ = std::fs::remove_file(&sock_path);
}

#[test]
fn providers_succeed_in_main_and_throw_in_views() {
    let dir = inline_plugin(
        "provider-guard",
        r#"{"id":"dev.test.provider-guard","name":"Guard","version":"0.1.0","api":2,"main":"main.ts","panels":[{"id":"side","title":"Side","entry":"Panel.tsx"}],"capabilities":{}}"#,
        &[
            (
                "main.ts",
                r#"import { Marin } from "@marin/host";
Marin.provideEnricher(() => null);
Marin.provideTitleNormalizer(() => null);
Marin.provideChapters(() => []);
Marin.provideSink(() => {});
Marin.provideRegionProcessor({ x: 0, y: 0, width: 16, height: 16 }, (frame) => frame);
Marin.notify("main ok");
"#,
            ),
            (
                "Panel.tsx",
                r#"import { host, mount, View, Text } from "nsh";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);
const errors: string[] = [];
const attempt = (f: () => void) => {
  try {
    f();
    errors.push("unexpected");
  } catch (e: any) {
    errors.push(String(e.message ?? e));
  }
};
attempt(() => Marin.provideEnricher(() => null));
attempt(() => Marin.provideTitleNormalizer(() => null));
attempt(() => Marin.provideChapters(() => []));
attempt(() => Marin.provideSink(() => {}));
attempt(() => Marin.provideRegionProcessor({ x: 0, y: 0, width: 16, height: 16 }, (frame) => frame));
Marin.notify(JSON.stringify(errors));

mount(() => (
  <View>
    <Text>guard</Text>
  </View>
));
"#,
            ),
        ],
    );
    let plugin = Plugin::open(&dir).unwrap();
    let _main = plugin.start_headless().unwrap();
    assert_eq!(wait_notice(&plugin), "main ok");
    let provides = plugin.provides();
    assert!(provides.enricher && provides.titles && provides.chapters && provides.sink && provides.region.is_some());

    let view = plugin.open_view(Surface::Panel("side".into())).unwrap();
    let config = EngineConfig {
        ui_sets: marin_plugins::ui_sets(),
        host: view.host.clone(),
        ..EngineConfig::new(plugin.bundle(&Surface::Panel("side".into())).unwrap())
    };
    let _panel = Engine::start(config, || nsh_core::ApproxTextEngine, Discard).unwrap();
    let errors: Vec<String> = serde_json::from_str(&wait_notice(&plugin)).unwrap();
    assert_eq!(
        errors,
        [
            "provideEnricher can only be called from main",
            "provideTitleNormalizer can only be called from main",
            "provideChapters can only be called from main",
            "provideSink can only be called from main",
            "provideRegionProcessor can only be called from main",
        ]
    );
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (hi, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *hi = hi.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 { TABLE[((b1 & 0x0F) << 2) | (b2 >> 6)] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[b2 & 0x3F] as char } else { '=' });
    }
    out
}

fn spawn_ws_echo_once() -> (u16, std::thread::JoinHandle<()>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut key = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((name, value)) = trimmed.split_once(':')
                && name.eq_ignore_ascii_case("Sec-WebSocket-Key")
            {
                key = value.trim().to_owned();
            }
        }
        assert!(!key.is_empty(), "missing Sec-WebSocket-Key");
        let accept = base64_encode(&sha1_digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
        write!(
            stream,
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        )
        .unwrap();
        stream.flush().unwrap();

        // Read one masked client text frame and echo it back unmasked, then send a close frame.
        let mut header = [0u8; 2];
        reader.read_exact(&mut header).unwrap();
        let len = (header[1] & 0x7F) as usize;
        assert!(len < 126);
        let mut mask = [0u8; 4];
        reader.read_exact(&mut mask).unwrap();
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload).unwrap();
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        stream.write_all(&[0x81, payload.len() as u8]).unwrap();
        stream.write_all(&payload).unwrap();
        stream.write_all(&[0x88, 0x02, 0x03, 0xE8]).unwrap();
        stream.flush().unwrap();
    });
    (port, handle)
}

#[test]
fn websocket_connects_when_declared_and_denies_undeclared_hosts() {
    let (port, server) = spawn_ws_echo_once();
    let main_ts = format!(
        r#"import {{ Marin }} from "@marin/host";
const blocked = new WebSocket("ws://127.0.0.1:9/");
let blockedError = "";
blocked.onerror = (e: any) => {{ blockedError = String(e.message ?? ""); }};
blocked.onclose = (e: any) => {{
  const ws = new WebSocket("ws://127.0.0.1:{port}/");
  let got = "";
  ws.onopen = () => ws.send("jikkyo");
  ws.onmessage = (m: any) => {{ got = String(m.data); }};
  ws.onerror = (err: any) => Marin.notify(`ws-err:${{err.message}}`);
  ws.onclose = (c: any) => Marin.notify(JSON.stringify({{ blockedCode: e.code, blockedError, got, code: c.code, clean: c.wasClean }}));
}};
"#
    );
    let dir = inline_plugin(
        "websocket-cap",
        &format!(r#"{{"id":"dev.test.websocket-cap","name":"WS","version":"0.1.0","api":2,"main":"main.ts","capabilities":{{"network":{{"http":[{{"host":"127.0.0.1","port":{port}}}]}}}}}}"#),
        &[("main.ts", &main_ts)],
    );
    let plugin = Plugin::open(&dir).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let report: serde_json::Value = serde_json::from_str(&wait_notice(&plugin)).unwrap();
    assert_eq!(report["blockedCode"], 1006);
    assert!(report["blockedError"].as_str().unwrap_or_default().contains("capabilities.network"), "{report}");
    assert_eq!(report["got"], "jikkyo");
    assert_eq!(report["code"], 1000);
    assert_eq!(report["clean"], true);
    server.join().unwrap();
}

#[test]
fn quick_capture_and_capture_timeline_actions_and_commands_reach_host() {
    let main_ts = r#"import { Marin } from "@marin/host";
Marin.run({ type: "command", command: "quick-capture" });
Marin.run({ type: "command", command: "quick-copy" });
Marin.run({ type: "command", command: "capture-toggle-play" });
Marin.run({ type: "command", command: "capture-shuttle-back" });
Marin.run({ type: "command", command: "capture-shuttle-stop" });
Marin.run({ type: "command", command: "capture-shuttle-forward" });
Marin.run({ type: "command", command: "capture-zoom-in" });
Marin.run({ type: "command", command: "capture-zoom-out" });
Marin.run({ type: "quickCapture" });
Marin.run({ type: "quickCapture", copyOnly: true });
Marin.run({ type: "setCaptureZoom" });
Marin.run({ type: "setCaptureZoom", spanMs: null });
Marin.run({ type: "setCaptureZoom", spanMs: 5000 });
Marin.run({ type: "setCaptureZoom", spanMs: 5000, startMs: 12000 });
Marin.run({ type: "setCaptureZoom", startMs: 8000 });
Marin.run({ type: "panCapture", deltaMs: 2500 });
Marin.run({ type: "panCapture", deltaMs: -1500 });
Marin.run({ type: "setCaptureShuttle", rate: -2 });
Marin.notify("done");
"#;
    let dir = inline_plugin(
        "quick-capture-actions",
        r#"{"id":"dev.test.quick-capture-actions","name":"QuickCapture","version":"0.1.0","api":2,"main":"main.ts","capabilities":{}}"#,
        &[("main.ts", main_ts)],
    );
    let plugin = Plugin::open(&dir).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let out = wait_outgoing(&plugin, 19);
    assert_eq!(notices(out.clone()), ["done"]);
    let runs: Vec<_> = out
        .into_iter()
        .filter_map(|o| if let Outgoing::Run { action, .. } = o { Some(serde_json::to_value(action).unwrap()) } else { None })
        .collect();
    assert_eq!(
        runs,
        [
            json!({ "type": "command", "command": "quick-capture" }),
            json!({ "type": "command", "command": "quick-copy" }),
            json!({ "type": "command", "command": "capture-toggle-play" }),
            json!({ "type": "command", "command": "capture-shuttle-back" }),
            json!({ "type": "command", "command": "capture-shuttle-stop" }),
            json!({ "type": "command", "command": "capture-shuttle-forward" }),
            json!({ "type": "command", "command": "capture-zoom-in" }),
            json!({ "type": "command", "command": "capture-zoom-out" }),
            json!({ "type": "quickCapture" }),
            json!({ "type": "quickCapture", "copyOnly": true }),
            json!({ "type": "setCaptureZoom" }),
            json!({ "type": "setCaptureZoom" }),
            json!({ "type": "setCaptureZoom", "spanMs": 5000.0 }),
            json!({ "type": "setCaptureZoom", "spanMs": 5000.0, "startMs": 12000.0 }),
            json!({ "type": "setCaptureZoom", "startMs": 8000.0 }),
            json!({ "type": "panCapture", "deltaMs": 2500.0 }),
            json!({ "type": "panCapture", "deltaMs": -1500.0 }),
            json!({ "type": "setCaptureShuttle", "rate": -2.0 }),
        ]
    );
}

#[test]
fn guide_navigation_and_reservation_actions_and_commands_reach_host() {
    let main_ts = r#"import { Marin } from "@marin/host";
const bad: string[] = [];
const attempt = (f: () => void) => {
  try { f(); } catch (e: any) { bad.push(String(e.message ?? e)); }
};
Marin.run({ type: "command", command: "guide-prev-day" });
Marin.run({ type: "command", command: "guide-next-day" });
Marin.run({ type: "command", command: "open-guide-date-jump" });
Marin.run({ type: "command", command: "toggle-guide-reserved" });
Marin.run({ type: "command", command: "toggle-guide-reservations" });
Marin.run({ type: "seekGuide", atMs: 1797768000000 });
Marin.run({ type: "seekGuide", atMs: 1797768000000, networkId: 32736, serviceId: 1024 });
Marin.run({ type: "seekGuide", networkId: 32736, serviceId: 1024, eventId: 11718 });
attempt(() => Marin.run({ type: "seekGuide" } as any));
attempt(() => Marin.run({ type: "seekGuide", atMs: 1, networkId: 32736 } as any));
attempt(() => Marin.run({ type: "seekGuide", atMs: 1, eventId: 7 } as any));
attempt(() => Marin.run({ type: "seekGuide", networkId: 70000, serviceId: 1024, eventId: 7 }));
attempt(() => Marin.run({ type: "seekGuide", atMs: Number.NaN }));
Marin.notify(JSON.stringify(bad));
"#;
    let dir = inline_plugin(
        "guide-actions",
        r#"{"id":"dev.test.guide-actions","name":"GuideActions","version":"0.1.0","api":2,"main":"main.ts","capabilities":{}}"#,
        &[("main.ts", main_ts)],
    );
    let plugin = Plugin::open(&dir).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let out = wait_outgoing(&plugin, 9);
    let bad: Vec<String> = serde_json::from_str(&notices(out.clone())[0]).unwrap();
    assert_eq!(bad.len(), 5, "{bad:?}");
    let runs: Vec<_> = out
        .into_iter()
        .filter_map(|o| if let Outgoing::Run { action, .. } = o { Some(serde_json::to_value(action).unwrap()) } else { None })
        .collect();
    assert_eq!(
        runs,
        [
            json!({ "type": "command", "command": "guide-prev-day" }),
            json!({ "type": "command", "command": "guide-next-day" }),
            json!({ "type": "command", "command": "open-guide-date-jump" }),
            json!({ "type": "command", "command": "toggle-guide-reserved" }),
            json!({ "type": "command", "command": "toggle-guide-reservations" }),
            json!({ "type": "seekGuide", "atMs": 1797768000000.0 }),
            json!({ "type": "seekGuide", "atMs": 1797768000000.0, "networkId": 32736, "serviceId": 1024 }),
            json!({ "type": "seekGuide", "networkId": 32736, "serviceId": 1024, "eventId": 11718 }),
        ]
    );
}

#[test]
fn a_folder_setting_grants_files_under_the_picked_folder_and_reveal_stays_in_reach() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("folder-setting");
    let _ = std::fs::remove_dir_all(&base);
    let (picked, outside) = (base.join("picked"), base.join("outside"));
    std::fs::create_dir_all(&picked).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(picked.join("a.lgd"), "logo").unwrap();
    std::fs::write(outside.join("secret.lgd"), "secret").unwrap();
    let secret = serde_json::to_string(&outside.join("secret.lgd")).unwrap();
    let outside_dir = serde_json::to_string(&outside).unwrap();
    let main = format!(
        r#"import {{ Marin }} from "@marin/host";
import {{ readFile, writeFile }} from "fs/promises";
const logos = String(Marin.settings().logos);
const out: Record<string, string> = {{}};
const attempt = async (label: string, f: () => unknown) => {{
  try {{ await f(); out[label] = "ok"; }} catch (e: any) {{ out[label] = String(e.message ?? e); }}
}};
(async () => {{
  await attempt("read", () => readFile(logos + "/a.lgd", "utf8"));
  await attempt("write", () => writeFile(logos + "/b.lgd", "new"));
  await attempt("outside", () => readFile({secret}, "utf8"));
  await attempt("reveal", () => Marin.revealPath(logos + "/a.lgd"));
  await attempt("revealOutside", () => Marin.revealPath({secret}));
  await attempt("setFolder", () => Marin.setSettings({{ logos: {outside_dir} }}));
  await attempt("revealData", () => Marin.revealPath("${{dataDir}}"));
  await attempt("keep", () => Marin.setSettings({{ logos }}));
  await attempt("reset", () => Marin.setSettings({{ logos: "" }}));
  Marin.notify(JSON.stringify(out));
}})();
"#
    );
    let dir = inline_plugin(
        "folder-setting",
        r#"{"id":"dev.test.folder","name":"Folder","version":"0.1.0","api":2,"main":"main.ts","capabilities":{},
            "settings":[{"key":"logos","type":"folder","label":"ロゴ","default":"${dataDir}/logos"},
                        {"key":"note","type":"string","label":"メモ"}]}"#,
        &[("main.ts", &main)],
    );
    let mut plugin = Plugin::open(&dir).unwrap();
    std::fs::create_dir_all(base.join("data/data")).unwrap();
    plugin.set_data_dir(base.join("data"));
    let default_logos = json!(base.join("data/data/logos").display().to_string());
    assert_eq!(plugin.settings()["logos"], default_logos);
    plugin.set_settings(json!({ "logos": picked }).as_object().unwrap().clone()).unwrap();
    let _engine = plugin.start_headless().unwrap();

    let mut out = Vec::new();
    for _ in 0..300 {
        out.extend(plugin.take_outgoing());
        if out.iter().any(|o| matches!(o, Outgoing::Notify { .. })) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let report: serde_json::Value =
        serde_json::from_str(&notices(out.clone()).pop().unwrap_or_else(|| panic!("no notice; errors: {:?}", plugin.errors()))).unwrap();
    assert_eq!(report["read"], "ok", "{report}");
    assert_eq!(report["write"], "ok", "{report}");
    assert_eq!(std::fs::read_to_string(picked.join("b.lgd")).unwrap(), "new");
    assert!(report["outside"].as_str().unwrap().contains("not granted"), "{report}");
    assert_eq!(report["reveal"], "ok", "{report}");
    assert!(report["revealOutside"].as_str().unwrap().contains("outside what the plugin may reach"), "{report}");
    assert!(report["setFolder"].as_str().unwrap().contains("only the user picks a folder"), "{report}");
    assert_eq!(report["revealData"], "ok", "{report}");
    assert_eq!(report["keep"], "ok", "{report}");
    assert_eq!(report["reset"], "ok", "{report}");
    let revealed: Vec<_> = out.iter().filter_map(|o| if let Outgoing::RevealPath { path, .. } = o { Some(path.clone()) } else { None }).collect();
    assert_eq!(
        revealed,
        vec![std::fs::canonicalize(picked.join("a.lgd")).unwrap(), std::fs::canonicalize(base.join("data/data")).unwrap()]
    );
    let sets: Vec<_> = out.iter().filter_map(|o| if let Outgoing::SetSettings { values, .. } = o { Some(values.clone()) } else { None }).collect();
    assert_eq!(sets, vec![json!({ "logos": "" }).as_object().unwrap().clone()]);

    plugin.merge_settings(sets[0].clone()).unwrap();
    assert_eq!(plugin.settings()["logos"], default_logos);
    plugin.merge_settings(json!({ "note": "x" }).as_object().unwrap().clone()).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(base.join("data/settings.json")).unwrap()).unwrap();
    assert_eq!(saved, json!({ "logos": "", "note": "x" }));
}

#[test]
fn a_plugin_floats_marins_windows_and_its_own_and_reads_which_float() {
    let main_ts = r#"import { Marin } from "@marin/host";
const attempt = (f: () => unknown) => {
  try { return f(); } catch (e: any) { return String(e.message ?? e); }
};
const state = Marin.state();
Marin.run({ type: "setAlwaysOnTop", window: "capture", alwaysOnTop: !state.capture!.alwaysOnTop });
Marin.run({ type: "setAlwaysOnTop", window: "settings", alwaysOnTop: !state.settingsWindow!.alwaysOnTop });
Marin.run({ type: "setAlwaysOnTop", window: "player", alwaysOnTop: true });
Marin.setWindowAlwaysOnTop("plain", true);
Marin.notify(JSON.stringify([
  Marin.windowAlwaysOnTop("plain"),
  Marin.windowAlwaysOnTop("declared"),
  Marin.windowAlwaysOnTop("chosen"),
  attempt(() => Marin.windowAlwaysOnTop("nope")),
  attempt(() => Marin.setWindowAlwaysOnTop("nope", true)),
  typeof attempt(() => Marin.run({ type: "setAlwaysOnTop", window: "guide", alwaysOnTop: true } as any)),
]));
"#;
    let dir = inline_plugin(
        "on-top",
        r#"{"id":"dev.test.on-top","name":"OnTop","version":"0.1.0","api":2,"main":"main.ts","capabilities":{},"windows":[
            {"id":"plain","title":"P","entry":"W.tsx"},
            {"id":"declared","title":"D","entry":"W.tsx","alwaysOnTop":true},
            {"id":"chosen","title":"C","entry":"W.tsx","alwaysOnTop":true}]}"#,
        &[("main.ts", main_ts), ("W.tsx", "import { mount, Text } from \"nsh\";\nmount(() => <Text>W</Text>);\n")],
    );
    let plugin = Plugin::open(&dir).unwrap();
    plugin.set_host_data(std::sync::Arc::new(Data));
    plugin.set_state(State {
        capture: Some(marin_plugins::api::CaptureSelection { always_on_top: true, ..Default::default() }),
        settings_window: Some(marin_plugins::api::SettingsWindow::default()),
        ..Default::default()
    });
    let _engine = plugin.start_headless().unwrap();
    let out = wait_outgoing(&plugin, 5);
    assert_eq!(
        notices(out.clone()),
        [r#"[false,true,false,"no window `nope` in plugin.json","no window `nope` in plugin.json","string"]"#]
    );
    assert!(out.contains(&Outgoing::SetWindowAlwaysOnTop { plugin: "dev.test.on-top".into(), id: "plain".into(), always_on_top: true }));
    let runs: Vec<_> = out
        .into_iter()
        .filter_map(|o| if let Outgoing::Run { action, .. } = o { Some(serde_json::to_value(action).unwrap()) } else { None })
        .collect();
    assert_eq!(
        runs,
        [
            json!({ "type": "setAlwaysOnTop", "window": "capture", "alwaysOnTop": false }),
            json!({ "type": "setAlwaysOnTop", "window": "settings", "alwaysOnTop": true }),
            json!({ "type": "setAlwaysOnTop", "window": "player", "alwaysOnTop": true }),
        ]
    );
}
