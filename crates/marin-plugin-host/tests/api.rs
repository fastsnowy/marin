//! The plugin API as plugins see it: every world, the web helpers, each `marin.*` service
//! against real local servers, permissions, effects, lifecycle and diagnostics. Most plugins
//! here are written as one handler object per test (`{ configure, dispose, commands: {...},
//! ... }`), which [`single`] lays out as a folder plugin whose `Plugin` class registers those
//! handlers; their JavaScript asserts with `eq`, so a failed check comes back as the call's
//! error.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use marin_core::{ColorInfo, Plane, Pts90k, VideoFrame};
use marin_image::RgbImage;
use marin_plugin_host::types::{
    ChapterKind, GuideEntry, GuideSnapshot, HostEffect, LogLevel, MediaInfo, NotifyLevel,
    PlayerCommand, PlayerContext, PluginEvent, ProgramInfo, ServiceInfo,
};
use marin_plugin_host::{
    CallError, Host, HostConfig, PipelineConfig, PluginId, ResolveError, StepRef, World,
};

/// `eq(actual, expected, what)` compares JSON forms and throws on a mismatch.
const EQ: &str = r#"
function eq(actual, expected, what = "value") {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error(`${what}: got ${a}, want ${e}`);
}
"#;

fn ext(id: &str, world: &str) -> String {
    format!("[[extension]]\nid = \"{id}\"\nworld = \"{world}\"\nlabel = \"{id}\"\n")
}

fn hook(id: &str, events: &str) -> String {
    format!("{}events = {events}\n", ext(id, "hook"))
}

/// Marks a [`single`] plugin for [`load_with`].
const HANDLERS: &str = "@@handlers\n";

/// The `main.js` of a [`single`] plugin: registers the handler object of its handlers file
/// through the `Plugin` API, one registration per declared extension.
const ADAPTER: &str = r#"import def from "./__HANDLERS__";
import { Plugin } from "marin";
const EXTS = __EXTS__;
const COLL = { processor: "processors", enricher: "enrichers", sink: "sinks", overlay: "overlays",
  panel: "panels", command: "commands", hook: "hooks", chapter: "chapters" };
export default class extends Plugin {
  async onload() {
    if (def.configure) await def.configure(this.settings);
    for (const e of EXTS) {
      const h = (def[COLL[e.world]] ?? {})[e.id];
      if (!h) throw new Error(`${COLL[e.world]}["${e.id}"] is missing from the handlers`);
      const id = e.id, name = e.label;
      switch (e.world) {
        case "command": this.addCommand({ id, name, callback: (ctx) => h.run(ctx) }); break;
        case "panel": this.addPanel({ id, name, render: (ctx) => h.render(ctx),
          onAction: h.onAction ? (a, p, c) => h.onAction(a, p, c) : undefined }); break;
        case "overlay": this.addOverlay({ id, name, render: (ctx) => h.render(ctx) }); break;
        case "enricher": this.addEnricher({ id, name, enrich: (p, c) => h.enrich(p, c) }); break;
        case "sink": this.addSink({ id, name, send: (c, x) => h.send(c, x) }); break;
        case "chapter": this.addChapterProvider({ id, name, provide: (m, c) => h.provide(m, c) }); break;
        case "processor": {
          const f = await h.accepts({ extensionId: id });
          this.addProcessor({ id, name, format: f.includes("yuv420p") ? "yuv420p" : f[0],
            process: (fr, c) => h.process(fr, c) });
          break;
        }
        case "hook":
          for (const ev of e.events) this.registerEvent(ev, (event, ctx) => h.onEvent(event, ctx));
          break;
      }
    }
  }
  onSettingsChange(s) { return def.configure?.(s); }
  onunload() { return def.dispose?.(); }
}
"#;

/// A plugin given as `[permissions]` TOML (which may also hold a `[settings_schema]` table),
/// `[[extension]]` entries and `js` that `export default`s a handler object. [`load_with`]
/// writes it as a folder plugin named after its file.
fn single(id: &str, permissions: &str, extensions: &[String], js: &str) -> String {
    let mut perms: toml::Table = toml::from_str(permissions).unwrap();
    let schema = perms.remove("settings_schema");
    let exts: toml::Table = toml::from_str(&extensions.concat()).unwrap();
    let exts = exts
        .get("extension")
        .cloned()
        .unwrap_or(toml::Value::Array(Vec::new()));
    let mut manifest = serde_json::json!({
        "id": id,
        "name": id,
        "version": "0.1.0",
        "minAppVersion": "0.1.0",
        "permissions": perms,
    });
    if let Some(schema) = schema {
        manifest["settingsSchema"] = serde_json::to_value(schema).unwrap();
    }
    let spec = serde_json::json!({
        "manifest": manifest,
        "extensions": exts,
        "js": format!("{EQ}\n{js}"),
    });
    format!("{HANDLERS}{spec}")
}

/// Writes a plugin folder `<plugins>/<name>` holding `manifest.json` and `files`.
fn plugin_folder(plugins: &Path, name: &str, manifest: &serde_json::Value, files: &[(&str, &str)]) {
    let dir = plugins.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    for (rel, text) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// The line of a [`single`] plugin's handlers file that contains `needle`.
fn js_line(source: &str, needle: &str) -> usize {
    let spec: serde_json::Value =
        serde_json::from_str(source.strip_prefix(HANDLERS).unwrap()).unwrap();
    spec["js"]
        .as_str()
        .unwrap()
        .lines()
        .position(|l| l.contains(needle))
        .unwrap()
        + 1
}

fn root(test: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("api")
        .join(test);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("plugins")).unwrap();
    root
}

/// Loads `files` (each a [`single`] plugin, named by file) into a fresh plugins folder and
/// enables every plugin, ignoring start failures (tests that expect one call `warm`). The
/// handlers go to a file of that name (`crash.js`) in a folder named after it (`crash_js`).
fn load_with(
    test: &str,
    files: &[(&str, String)],
    edit: impl FnOnce(&mut HostConfig),
) -> (Host, PathBuf) {
    let root = root(test);
    for (name, text) in files {
        let spec: serde_json::Value =
            serde_json::from_str(text.strip_prefix(HANDLERS).expect("a single() plugin")).unwrap();
        let folder = name.replace('.', "_");
        let main = ADAPTER
            .replace("__EXTS__", &spec["extensions"].to_string())
            .replace("__HANDLERS__", name);
        plugin_folder(
            &root.join("plugins"),
            &folder,
            &spec["manifest"],
            &[("main.js", &main), (name, spec["js"].as_str().unwrap())],
        );
    }
    let mut config = HostConfig::new(root.join("plugins"), root.join("data"));
    edit(&mut config);
    let (host, errors) = Host::load(config).unwrap();
    assert!(errors.is_empty(), "load errors: {errors:?}");
    let ids: Vec<PluginId> = host.manifests().map(|m| m.id.clone()).collect();
    for id in &ids {
        let _ = host.enable(id);
    }
    (host, root)
}

fn load(test: &str, files: &[(&str, String)]) -> (Host, PathBuf) {
    load_with(test, files, |_| {})
}

fn id(s: &str) -> PluginId {
    s.to_string().try_into().unwrap()
}

fn step(s: &str) -> StepRef {
    s.parse().unwrap()
}

fn ctx() -> PlayerContext {
    PlayerContext::default()
}

fn program(name: &str) -> ProgramInfo {
    ProgramInfo {
        name: Some(name.into()),
        service: Some("マリンテレビ".into()),
        ..ProgramInfo::default()
    }
}

fn stored(root: &Path, plugin: &str, key: &str) -> Option<serde_json::Value> {
    let text =
        std::fs::read_to_string(root.join("data").join(plugin).join("storage").join(key)).ok()?;
    Some(serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text)))
}

fn run_ok(host: &Host, s: &str) {
    if let Err(e) = host.run_command(&step(s), &ctx()) {
        panic!("{s}: {e}");
    }
}

fn wait_for(flag: &AtomicBool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if flag.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn one_plugin_serves_several_worlds() {
    let js = r#"
export default {
  enrichers: { tag: { enrich: (program) => ({ work: program.name, tags: ["multi"] }) } },
  overlays: { badge: { render: (ctx) => [{ corner: "top-left", text: ctx.program.name }] } },
  panels: { info: { render: (ctx) => ({ title: `${ctx.extensionId} by ${ctx.plugin.id}` }) } },
  commands: { noop: { run() {} } },
};
"#;
    let (host, _) = load(
        "multi-world",
        &[(
            "multi.js",
            single(
                "dev.test.multi",
                "program = true",
                &[
                    ext("tag", "enricher"),
                    ext("badge", "overlay"),
                    ext("info", "panel"),
                    ext("noop", "command"),
                ],
                js,
            ),
        )],
    );
    let worlds: Vec<World> = host
        .extensions(&id("dev.test.multi"))
        .iter()
        .map(|e| e.world)
        .collect();
    assert_eq!(
        worlds,
        [
            World::Enricher,
            World::Overlay,
            World::Panel,
            World::Command
        ]
    );

    let config: PipelineConfig = toml::from_str(
        r#"enrichers = ["dev.test.multi/tag"]
           sinks = ["dev.test.multi/info"]"#,
    )
    .unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(
        matches!(
            &errors[..],
            [ResolveError::WrongWorld {
                listed_as: World::Sink,
                is: World::Panel,
                ..
            }]
        ),
        "{errors:?}"
    );
    let (e, failures) = pipeline.enrich(&program("作品"));
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(e.work.as_deref(), Some("作品"));

    let pc = PlayerContext {
        program: Some(program("番組")),
        ..ctx()
    };
    let (items, failures) = host.render_overlays(&[step("dev.test.multi/badge")], &pc);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(items[0].text, "番組");
    let (views, failures) = host.render_panels(&[step("dev.test.multi/info")], &pc);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(views[0].0, step("dev.test.multi/info"));
    assert_eq!(views[0].1.title, "info by dev.test.multi");
    run_ok(&host, "dev.test.multi/noop");
    assert!(
        host.run_command(&step("dev.test.multi/info"), &ctx())
            .is_err()
    );
}

#[test]
fn a_plugin_must_export_a_plugin_class_and_onload_errors_fail_the_start() {
    let root = root("plugin-class");
    let manifest = |id: &str| serde_json::json!({ "id": id, "name": id, "version": "0.1.0", "minAppVersion": "0.1.0" });
    let plugins = root.join("plugins");
    plugin_folder(
        &plugins,
        "obj",
        &manifest("dev.test.obj"),
        &[("main.js", "export default { commands: {} };")],
    );
    plugin_folder(
        &plugins,
        "none",
        &manifest("dev.test.none"),
        &[("main.js", "export const x = 1;")],
    );
    plugin_folder(
        &plugins,
        "other",
        &manifest("dev.test.other"),
        &[("main.js", "export default class { onload() {} }")],
    );
    plugin_folder(
        &plugins,
        "boom",
        &manifest("dev.test.boom"),
        &[(
            "main.js",
            "import { Plugin } from \"marin\";\nexport default class extends Plugin {\n  onload() { this.addCommand({ id: \"c\", name: \"C\", callback() {} }); throw new Error(\"boom\"); }\n}\n",
        )],
    );
    plugin_folder(
        &plugins,
        "dup",
        &manifest("dev.test.dup"),
        &[(
            "main.js",
            "import { Plugin } from \"marin\";\nexport default class extends Plugin {\n  onload() { this.addCommand({ id: \"c\", name: \"C\", callback() {} }); this.addCommand({ id: \"c\", name: \"C\", callback() {} }); }\n}\n",
        )],
    );
    let (host, errors) = Host::load(HostConfig::new(plugins, root.join("data"))).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    for (pid, want) in [
        ("dev.test.obj", "export default"),
        ("dev.test.none", "export default"),
        ("dev.test.other", "extend Plugin"),
        ("dev.test.boom", "boom (at main.js:3"),
        ("dev.test.dup", "already registered"),
    ] {
        match host.enable(&id(pid)) {
            Err(CallError::Load(m)) => assert!(m.contains(want), "{pid}: {m}"),
            other => panic!("{pid}: {other:?}"),
        }
        assert!(!host.is_running(&id(pid)), "{pid}");
        assert!(
            host.extensions(&id(pid)).is_empty(),
            "{pid}: a failed start registers nothing"
        );
    }
}

#[test]
fn registrations_follow_onload_unregister_and_onunload() {
    let root = root("registry");
    let js = r#"import { Plugin } from "marin";
export default class extends Plugin {
  onload() {
    this.cmd = this.addCommand({ id: "a", name: "A", hotkeys: ["mod+k"], callback: () => this.cmd.unregister() });
    this.addProcessor({ id: "p", name: "P", format: "rgb8", process() {} });
    this.addCommand({ id: "late", name: "Late", callback: () => {
      setTimeout(() => this.addCommand({ id: "added", name: "Added", callback() {} }), 0);
    } });
    this.registerInterval(setInterval(() => {}, 1000));
    this.register(() => this.saveData({ unloaded: true }));
  }
  onunload() { marin.ui.notify("bye"); }
}
"#;
    plugin_folder(
        &root.join("plugins"),
        "reg",
        &serde_json::json!({ "id": "dev.test.reg", "name": "Reg", "version": "0.1.0",
                             "minAppVersion": "0.1.0", "permissions": { "notify": true } }),
        &[("main.js", js)],
    );
    let (host, errors) =
        Host::load(HostConfig::new(root.join("plugins"), root.join("data"))).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let pid = id("dev.test.reg");
    assert!(
        host.extensions(&pid).is_empty(),
        "nothing runs before enable"
    );
    let g0 = host.generation();
    host.enable(&pid).unwrap();
    assert!(host.generation() > g0);
    let exts = host.extensions(&pid);
    let ids: Vec<&str> = exts.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["a", "p", "late"]);
    assert_eq!(exts[0].hotkeys, ["mod+k"]);
    assert_eq!(
        exts[1].format,
        Some(marin_plugin_host::types::PixelFormat::Rgb8)
    );
    run_ok(&host, "dev.test.reg/a");
    assert!(
        host.extension(&step("dev.test.reg/a")).is_none(),
        "unregistered itself"
    );
    run_ok(&host, "dev.test.reg/late");
    let start = Instant::now();
    while host.extension(&step("dev.test.reg/added")).is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "the timer registered nothing"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    host.disable(&pid);
    assert!(host.extensions(&pid).is_empty());
    assert!(!host.is_enabled(&pid));
    assert!(
        matches!(&host.drain_effects()[..], [HostEffect::Notify { message, .. }] if message == "bye")
    );
    let data = std::fs::read_to_string(root.join("data/dev.test.reg/data.json")).unwrap();
    assert_eq!(data, r#"{"unloaded":true}"#);
}

#[test]
fn a_crashed_plugin_restarts_and_three_crashes_stop_it() {
    let js = r#"
export default {
  commands: {
    spin: { run() { for (;;) {} } },
    ok: { run() {} },
  },
};
"#;
    let (host, _) = load_with(
        "crash-restart",
        &[(
            "c.js",
            single(
                "dev.test.crash",
                "",
                &[ext("spin", "command"), ext("ok", "command")],
                js,
            ),
        )],
        |c| c.limits.sink_time = Duration::from_millis(100),
    );
    let pid = id("dev.test.crash");
    assert!(matches!(
        host.run_command(&step("dev.test.crash/spin"), &ctx()),
        Err(CallError::Timeout)
    ));
    assert!(!host.is_running(&pid));
    // A call restarts it at once.
    run_ok(&host, "dev.test.crash/ok");
    assert!(host.is_running(&pid));
    assert!(
        host.run_command(&step("dev.test.crash/spin"), &ctx())
            .is_err()
    );
    assert!(
        host.run_command(&step("dev.test.crash/spin"), &ctx())
            .is_err()
    );
    // Third crash within a minute: it stays stopped until enabled again.
    assert!(
        host.run_command(&step("dev.test.crash/ok"), &ctx())
            .is_err()
    );
    assert!(!host.is_running(&pid));
    assert!(
        host.logs(&pid)
            .iter()
            .any(|l| l.message.contains("stopped after crashing 3 times"))
    );
    host.enable(&pid).unwrap();
    run_ok(&host, "dev.test.crash/ok");
}

#[test]
fn settings_are_checked_against_the_schema_file_and_an_inline_schema() {
    let root = root("settings-schema");
    let plugins = root.join("plugins");
    plugin_folder(
        &plugins,
        "folder",
        &serde_json::json!({ "id": "dev.test.folder", "name": "Folder", "version": "0.1.0",
                             "minAppVersion": "0.1.0", "settingsSchema": "settings.schema.json" }),
        &[
            (
                "settings.schema.json",
                r#"{ "type": "object", "additionalProperties": false,
                     "properties": { "n": { "type": "integer", "maximum": 5 } } }"#,
            ),
            (
                "main.js",
                "import { Plugin } from \"marin\";\nexport default class extends Plugin {}\n",
            ),
        ],
    );
    plugin_folder(
        &plugins,
        "inline",
        &serde_json::json!({ "id": "dev.test.inline", "name": "Inline", "version": "0.1.0",
                             "minAppVersion": "0.1.0",
                             "settingsSchema": { "type": "object", "required": ["mode"],
                               "properties": { "mode": { "type": "string", "enum": ["fast", "slow"] } } } }),
        &[(
            "main.js",
            &format!(
                "{EQ}\nimport {{ Plugin }} from \"marin\";\nlet changes = 0;\nexport default class extends Plugin {{\n  onload() {{ this.addCommand({{ id: \"c\", name: \"C\", callback: () => {{ eq([this.settings.mode, changes], [\"slow\", 1], \"mode\"); }} }}); }}\n  onSettingsChange(s) {{ changes += 1; eq(s, this.settings, \"settings\"); }}\n}}\n"
            ),
        )],
    );
    let (host, errors) = Host::load(HostConfig::new(plugins, root.join("data"))).unwrap();
    assert!(errors.is_empty(), "{errors:?}");

    let folder_id = id("dev.test.folder");
    let e = host
        .set_settings(&folder_id, serde_json::json!({ "n": 9, "x": 1 }))
        .unwrap_err();
    assert!(e.contains("settings.n must be at most 5"), "{e}");
    assert!(e.contains("settings.x is not a known setting"), "{e}");
    assert!(!root.join("data/dev.test.folder/settings.json").exists());
    host.set_settings(&folder_id, serde_json::json!({ "n": 3 }))
        .unwrap();

    let inline_id = id("dev.test.inline");
    host.enable(&inline_id).unwrap();
    let schema = host.manifest(&inline_id).unwrap().settings_schema.clone();
    assert_eq!(schema.unwrap()["required"], serde_json::json!(["mode"]));
    let errors = host
        .validate_plugin_settings(&inline_id, &serde_json::json!({ "mode": "warp" }))
        .unwrap_err();
    assert!(errors[0].contains("must be one of"), "{errors:?}");
    assert!(
        host.set_settings(&inline_id, serde_json::json!({}))
            .is_err()
    );
    host.set_settings(&inline_id, serde_json::json!({ "mode": "slow" }))
        .unwrap();
    run_ok(&host, "dev.test.inline/c");
}

#[test]
fn storage_supports_the_full_crud_set() {
    let js = r#"
export default {
  commands: {
    crud: {
      run() {
        const s = marin.storage;
        eq(s.list(), [], "empty list");
        eq(s.get("nope"), null, "missing get");
        eq(s.getJson("nope"), null, "missing json");
        s.set("text", "マリン");
        eq(s.getText("text"), "マリン", "text");
        s.set("bytes", new Uint8Array([1, 2, 3]));
        eq([...s.get("bytes")], [1, 2, 3], "bytes");
        s.setJson("cache-a", { n: 1, list: ["x"] });
        s.setJson("cache-b", 2);
        eq(s.getJson("cache-a"), { n: 1, list: ["x"] }, "json");
        eq(s.list("cache-"), ["cache-a", "cache-b"], "prefix list");
        eq(s.delete("cache-b"), true, "delete");
        eq(s.delete("cache-b"), false, "delete again");
        eq(s.list(), ["bytes", "cache-a", "text"], "list");
        let threw = "";
        try { s.set("../escape", "x"); } catch (e) { threw = String(e.message); }
        eq(threw.includes("invalid storage argument"), true, "bad key");
        eq(s.clear(), 3, "clear");
        eq(s.list(), [], "after clear");
        s.setJson("kept", true);
      },
    },
  },
};
"#;
    let (host, root) = load(
        "storage",
        &[(
            "s.js",
            single(
                "dev.test.storage",
                "storage = true",
                &[ext("crud", "command")],
                js,
            ),
        )],
    );
    run_ok(&host, "dev.test.storage/crud");
    assert_eq!(
        stored(&root, "dev.test.storage", "kept"),
        Some(serde_json::json!(true))
    );
}

#[test]
fn web_helpers_work_inside_a_processor() {
    let js = r##"
function check() {
  const u = new URL("https://user:pw@example.com:8443/a/b?x=1&y=2#frag");
  eq([u.protocol, u.host, u.hostname, u.port, u.pathname, u.search, u.hash],
     ["https:", "example.com:8443", "example.com", "8443", "/a/b", "?x=1&y=2", "#frag"], "parts");
  eq([u.origin, u.username, u.password], ["https://example.com:8443", "user", "pw"], "origin");
  eq(u.searchParams.get("y"), "2", "param");
  u.searchParams.append("z", "a b&c");
  eq(u.search, "?x=1&y=2&z=a+b%26c", "append updates search");
  u.searchParams.delete("x");
  eq(u.href, "https://user:pw@example.com:8443/a/b?y=2&z=a+b%26c#frag", "delete updates href");
  u.pathname = "/c d";
  eq(u.pathname, "/c%20d", "pathname setter");
  u.search = "?k=v";
  eq([u.searchParams.get("k"), u.searchParams.get("y")], ["v", null], "search setter resets params");
  eq(new URL("../x", "https://e.com/a/b/c").href, "https://e.com/a/x", "relative");
  eq(String(new URL("http://e.com")), "http://e.com/", "toString");
  let invalid = false;
  try { new URL("not a url"); } catch (e) { invalid = e instanceof TypeError; }
  eq(invalid, true, "invalid URL throws TypeError");
  eq([URL.canParse("http://x"), URL.canParse("nope")], [true, false], "canParse");

  const sp = new URLSearchParams({ b: "two words", a: "1" });
  sp.set("a", "3");
  sp.sort();
  eq(sp.toString(), "a=3&b=two+words", "params");
  eq([...sp.keys()], ["a", "b"], "keys");
  eq(new URLSearchParams("?a=1&a=2").getAll("a"), ["1", "2"], "getAll");
  eq(new URLSearchParams([["x", "1"]]).has("x"), true, "pairs");
  eq(Object.fromEntries(new URLSearchParams("p=%E3%83%9E&q=+")), { p: "マ", q: " " }, "decode");

  const src = { d: new Date(5), m: new Map([[1, { z: 1 }]]), s: new Set([1]),
                u: new Uint8Array([1, 2]), arr: [1, { k: 2 }] };
  src.self = src;
  const c = structuredClone(src);
  eq([c.d.getTime(), c.d !== src.d], [5, true], "date");
  eq([c.m.get(1).z, c.m.get(1) !== src.m.get(1)], [1, true], "map");
  eq([c.s.has(1), [...c.u], c.self === c, c.arr[1].k], [true, [1, 2], true, 2], "rest");
  let dce = "";
  try { structuredClone({ f() {} }); } catch (e) { dce = e.name; }
  eq(dce, "DataCloneError", "functions do not clone");

  eq(new TextDecoder().decode(new TextEncoder().encode("マリン")), "マリン", "utf-8");
  eq(atob(btoa("hi")), "hi", "base64");
  eq([marin.apiVersion, marin.plugin.id, marin.plugin.version], [2, "dev.test.web", "0.1.0"], "marin");
  eq([typeof marin.app.version, typeof marin.app.platform, typeof marin.app.pid],
     ["string", "string", "number"], "app");
  console.info("web helpers ok");
}
export default {
  processors: { web: { accepts: () => ["rgb8"], process(frame) { check(); } } },
};
"##;
    let (host, _) = load(
        "web",
        &[(
            "web.js",
            single("dev.test.web", "", &[ext("web", "processor")], js),
        )],
    );
    let config: PipelineConfig = toml::from_str(r#"processors = ["dev.test.web/web"]"#).unwrap();
    let (p, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let mut img = RgbImage {
        width: 2,
        height: 1,
        data: vec![9; 6],
    };
    let failures = p.process_rgb(&mut img, None);
    assert!(failures.is_empty(), "{failures:?}");
    let logs = host.logs(&id("dev.test.web"));
    assert!(
        logs.iter()
            .any(|l| l.level == LogLevel::Info && l.message == "web helpers ok"),
        "{logs:?}"
    );
}

/// An HTTP server that answers every request with a JSON echo of it. `/missing` answers 404,
/// POST answers 201, and every answer carries `x-multi: a` and `x-multi: b`.
fn echo_server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let seen = lines.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut headers = serde_json::Map::new();
            let mut length = 0;
            loop {
                let mut h = String::new();
                reader.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = h.split_once(':') {
                    let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                    if k == "content-length" {
                        length = v.parse().unwrap();
                    }
                    headers.insert(k, v.into());
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.lock().unwrap().push(line.trim().to_string());
            let mut parts = line.split_whitespace();
            let (method, target) = (parts.next().unwrap(), parts.next().unwrap());
            let status = if target.starts_with("/missing") {
                "404 Not Found"
            } else if method == "POST" {
                "201 Created"
            } else {
                "200 OK"
            };
            let reply = serde_json::json!({
                "method": method,
                "target": target,
                "headers": headers,
                "body": String::from_utf8_lossy(&body),
            })
            .to_string();
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-multi: a\r\nx-multi: b\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    (port, lines)
}

#[test]
fn fetch_sends_headers_and_bodies_and_reads_responses() {
    let (port, lines) = echo_server();
    let js = r#"
let base;
export default {
  configure(s) { base = `http://127.0.0.1:${s.port}`; },
  commands: {
    http: {
      async run() {
        const u = new URL(`${base}/echo?x=1`);
        u.searchParams.append("q", "a b");
        const g = await fetch(u, { headers: { "x-test": "yes" } });
        eq([g.status, g.ok], [200, true], "get status");
        const e = await g.json();
        eq([e.method, e.target, e.headers["x-test"]], ["GET", "/echo?x=1&q=a+b", "yes"], "get echo");
        eq(g.headers.get("x-multi"), "a, b", "merged headers");

        const p = await fetch(`${base}/items`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ n: 1 }),
        });
        eq([p.status, p.ok], [201, true], "post status");
        const pe = await p.json();
        eq([pe.method, JSON.parse(pe.body), pe.headers["content-type"]],
           ["POST", { n: 1 }, "application/json"], "post echo");

        eq((await (await fetch(`${base}/m`, { method: "PUT", body: "x" })).json()).method, "PUT", "put");
        eq((await (await fetch(`${base}/m`, { method: "PATCH", body: new Uint8Array([65]) })).json()).body, "A", "patch");
        const [d1, d2] = await Promise.all([
          fetch(`${base}/m`, { method: "DELETE" }).then((r) => r.json()),
          fetch(`${base}/missing`, { timeoutMs: 2000 }),
        ]);
        eq(d1.method, "DELETE", "delete");
        eq([d2.status, d2.ok, (await d2.json()).target], [404, false, "/missing"], "404");
      },
    },
  },
};
"#;
    let (host, _) = load(
        "http",
        &[(
            "h.js",
            single(
                "dev.test.http",
                "hosts = [\"127.0.0.1\"]",
                &[ext("http", "command")],
                js,
            ),
        )],
    );
    host.set_settings(&id("dev.test.http"), serde_json::json!({ "port": port }))
        .unwrap();
    run_ok(&host, "dev.test.http/http");
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 6, "{lines:?}");
    assert_eq!(lines[0], "GET /echo?x=1&q=a+b HTTP/1.1");
}

#[test]
fn fetch_to_an_unlisted_host_is_denied_and_abort_rejects() {
    let (port, _) = echo_server();
    let js = r#"
let base;
export default {
  configure(s) { base = `http://127.0.0.1:${s.port}`; },
  commands: {
    denied: { async run() { await fetch("http://example.invalid/"); } },
    abort: {
      async run() {
        const c = new AbortController();
        const p = fetch(`${base}/slow`, { signal: c.signal });
        c.abort();
        try { await p; throw new Error("not aborted"); }
        catch (e) { eq(e.name, "AbortError", "abort error"); }
        try { await fetch(`${base}/x`, { signal: AbortSignal.abort() }); throw new Error("not aborted"); }
        catch (e) { eq(e.name, "AbortError", "pre-aborted"); }
      },
    },
  },
};
"#;
    let (host, _) = load(
        "fetch-denied",
        &[(
            "f.js",
            single(
                "dev.test.fetchdeny",
                "hosts = [\"127.0.0.1\"]",
                &[ext("denied", "command"), ext("abort", "command")],
                js,
            ),
        )],
    );
    host.set_settings(
        &id("dev.test.fetchdeny"),
        serde_json::json!({ "port": port }),
    )
    .unwrap();
    match host.run_command(&step("dev.test.fetchdeny/denied"), &ctx()) {
        Err(CallError::Denied(m)) => assert!(m.contains("example.invalid"), "{m}"),
        other => panic!("{other:?}"),
    }
    run_ok(&host, "dev.test.fetchdeny/abort");
}

#[test]
fn timers_run_in_order_inside_a_call_and_between_calls() {
    let js = r#"
let ticks = 0;
let handle = null;
export default {
  commands: {
    order: {
      async run() {
        const seen = [];
        setTimeout(() => seen.push("t20"), 20);
        setTimeout(() => seen.push("t0"), 0);
        const cleared = setTimeout(() => seen.push("cleared"), 5);
        clearTimeout(cleared);
        queueMicrotask(() => seen.push("micro"));
        await new Promise((r) => setTimeout(r, 40));
        eq(seen, ["micro", "t0", "t20"], "order");
      },
    },
    start: { run() { handle = setInterval(() => { ticks += 1; }, 10); } },
    stop: { run() { clearInterval(handle); marin.ui.notify(String(ticks)); } },
  },
};
"#;
    let (host, _) = load(
        "timers",
        &[(
            "t.js",
            single(
                "dev.test.timers",
                "notify = true",
                &[
                    ext("order", "command"),
                    ext("start", "command"),
                    ext("stop", "command"),
                ],
                js,
            ),
        )],
    );
    run_ok(&host, "dev.test.timers/order");
    run_ok(&host, "dev.test.timers/start");
    std::thread::sleep(Duration::from_millis(200));
    run_ok(&host, "dev.test.timers/stop");
    let ticks: u32 = match &host.drain_effects()[..] {
        [HostEffect::Notify { message, .. }] => message.parse().unwrap(),
        other => panic!("{other:?}"),
    };
    assert!(ticks >= 5, "the interval ran {ticks} times between calls");
}

#[test]
fn a_promise_nothing_can_settle_fails_fast_and_a_slow_one_hits_the_deadline() {
    let js = r#"
export default {
  commands: {
    never: { run() { return new Promise(() => {}); } },
    slow: { run() { return new Promise((r) => setTimeout(r, 60_000)); } },
  },
};
"#;
    let (host, _) = load_with(
        "unsettled",
        &[(
            "u.js",
            single(
                "dev.test.unsettled",
                "",
                &[ext("never", "command"), ext("slow", "command")],
                js,
            ),
        )],
        |c| c.limits.sink_time = Duration::from_millis(300),
    );
    let start = Instant::now();
    match host.run_command(&step("dev.test.unsettled/never"), &ctx()) {
        Err(e) => assert!(e.to_string().contains("never settled"), "{e}"),
        Ok(()) => panic!("settled"),
    }
    assert!(start.elapsed() < Duration::from_millis(200));
    let start = Instant::now();
    match host.run_command(&step("dev.test.unsettled/slow"), &ctx()) {
        Err(CallError::Timeout) => {}
        other => panic!("{other:?}"),
    }
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_timer_that_spins_is_cut_off_and_the_plugin_recovers() {
    let js = r#"
export default {
  commands: {
    spin: { run() { setTimeout(() => { for (;;) {} }, 0); } },
    ok: { run() {} },
  },
};
"#;
    let (host, _) = load_with(
        "timer-spin",
        &[(
            "s.js",
            single(
                "dev.test.spin",
                "",
                &[ext("spin", "command"), ext("ok", "command")],
                js,
            ),
        )],
        |c| c.limits.call_time = Duration::from_millis(200),
    );
    run_ok(&host, "dev.test.spin/spin");
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        host.logs(&id("dev.test.spin"))
            .iter()
            .any(|l| l.message.contains("timer")),
        "{:?}",
        host.logs(&id("dev.test.spin"))
    );
    run_ok(&host, "dev.test.spin/ok");
}

#[cfg(unix)]
#[test]
fn ipc_talks_to_a_local_socket_is_permission_checked_and_closes_on_dispose() {
    use std::collections::BTreeMap;
    use std::os::unix::net::UnixListener;
    let dir = root("ipc-sock");
    let sock = dir.join("echo.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let eof = Arc::new(AtomicBool::new(false));
    let saw_eof = eof.clone();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0; 64];
        loop {
            match s.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => s.write_all(&buf[..n]).unwrap(),
            }
        }
        saw_eof.store(true, Ordering::SeqCst);
    });
    let js = r#"
let handle = null;
export default {
  commands: {
    open: {
      run() {
        handle = marin.ipc.connect("echo", { timeoutMs: 1000 });
        eq(marin.ipc.isOpen(handle), true, "open");
        eq(marin.ipc.write(handle, "ping"), 4, "write");
        let got = null;
        for (let i = 0; i < 50 && got === null; i++) got = marin.ipc.read(handle, 64, 100);
        eq(new TextDecoder().decode(got), "ping", "echo");
        eq(marin.ipc.read(handle, 64, 10), null, "nothing more");
      },
    },
    denied: { run() { marin.ipc.connect("discord-ipc"); } },
  },
};
"#;
    let sock_for_config = sock.clone();
    let (host, _) = load_with(
        "ipc",
        &[(
            "i.js",
            single(
                "dev.test.ipc",
                "ipc = [\"echo\"]",
                &[ext("open", "command"), ext("denied", "command")],
                js,
            ),
        )],
        |c| {
            c.ipc_overrides = BTreeMap::from([("echo".to_string(), sock_for_config)]);
        },
    );
    run_ok(&host, "dev.test.ipc/open");
    match host.run_command(&step("dev.test.ipc/denied"), &ctx()) {
        Err(CallError::Denied(m)) => assert!(m.contains("ipc access to discord-ipc"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(!eof.load(Ordering::SeqCst), "still connected");
    host.dispose_plugin(&id("dev.test.ipc"));
    assert!(wait_for(&eof), "dispose closed the socket");
}

#[test]
fn websockets_echo_are_allowlisted_and_close_on_dispose() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let closed = Arc::new(AtomicBool::new(false));
    let saw_close = closed.clone();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut ws = tungstenite::accept(stream).unwrap();
        loop {
            match ws.read() {
                Ok(m) if m.is_text() || m.is_binary() => ws.send(m).unwrap(),
                Ok(m) if m.is_close() => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        saw_close.store(true, Ordering::SeqCst);
    });
    let js = r#"
let port;
let handle = null;
export default {
  configure(s) { port = s.port; },
  commands: {
    open: {
      run() {
        handle = marin.ws.connect(`ws://127.0.0.1:${port}/socket`, { timeoutMs: 2000, headers: { "x-hello": "1" } });
        eq(marin.ws.isOpen(handle), true, "open");
        marin.ws.send(handle, "hello");
        eq(marin.ws.recv(handle, 2000), { type: "text", data: "hello" }, "text echo");
        marin.ws.send(handle, new Uint8Array([7, 8]));
        const b = marin.ws.recv(handle, 2000);
        eq([b.type, [...b.data]], ["binary", [7, 8]], "binary echo");
        eq(marin.ws.recv(handle, 20), null, "nothing more");
      },
    },
    denied: { run() { marin.ws.connect(`ws://localhost:${port}/`); } },
  },
};
"#;
    let (host, _) = load(
        "ws",
        &[(
            "w.js",
            single(
                "dev.test.ws",
                "hosts = [\"127.0.0.1\"]",
                &[ext("open", "command"), ext("denied", "command")],
                js,
            ),
        )],
    );
    host.set_settings(&id("dev.test.ws"), serde_json::json!({ "port": port }))
        .unwrap();
    run_ok(&host, "dev.test.ws/open");
    match host.run_command(&step("dev.test.ws/denied"), &ctx()) {
        Err(CallError::Denied(m)) => assert!(m.contains("localhost"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(!closed.load(Ordering::SeqCst), "still connected");
    host.dispose_plugin(&id("dev.test.ws"));
    assert!(wait_for(&closed), "dispose closed the websocket");
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[test]
fn the_guide_answers_from_the_snapshot_and_needs_the_program_permission() {
    let js = r#"
export default {
  commands: {
    guide: {
      run() {
        eq(marin.guide.services().map((s) => s.name), ["A", "B"], "services");
        const nn = marin.guide.nowNext();
        eq([nn[0].now.program.name, nn[0].next.program.name, nn[1].now], ["A now", "A next", null], "now/next");
        eq(marin.guide.programs(1, { limit: 1 }).map((e) => e.program.name), ["A now"], "programs");
        eq(marin.guide.search("NEXT").map((e) => e.serviceItemId), [1], "search");
      },
    },
  },
};
"#;
    let blind = r#"export default { commands: { guide: { run() { marin.guide.services(); } } } };"#;
    let (host, _) = load(
        "guide",
        &[
            (
                "g.js",
                single(
                    "dev.test.guide",
                    "program = true",
                    &[ext("guide", "command")],
                    js,
                ),
            ),
            (
                "b.js",
                single("dev.test.blind", "", &[ext("guide", "command")], blind),
            ),
        ],
    );
    let now = now_ms();
    let entry = |start: i64, name: &str| GuideEntry {
        service_item_id: 1,
        start_ms: start,
        duration_ms: 600_000,
        program: ProgramInfo {
            name: Some(name.into()),
            ..ProgramInfo::default()
        },
    };
    let service = |id: u64, name: &str| ServiceInfo {
        id,
        name: name.into(),
        ..ServiceInfo::default()
    };
    host.update_guide_snapshot(GuideSnapshot {
        services: vec![service(1, "A"), service(2, "B")],
        entries: vec![
            entry(now + 300_000, "A next"),
            entry(now - 300_000, "A now"),
        ],
    });
    run_ok(&host, "dev.test.guide/guide");
    match host.run_command(&step("dev.test.blind/guide"), &ctx()) {
        Err(CallError::Denied(m)) => assert!(m.contains("permissions.program"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn effects_queue_notifications_clipboard_files_and_player_commands() {
    let js = r#"
export default {
  commands: {
    all: {
      run() {
        marin.ui.notify("hello", "warn");
        marin.clipboard.writeText("copied");
        marin.ui.saveFile({ suggestedName: "list.csv", content: "a,b\n", mime: "text/csv" });
        marin.player.pause();
        marin.player.tune(3273601024);
        marin.player.seekMs(1500);
        marin.player.seekRelativeMs(-5000);
        marin.player.openUrl("https://example.com/a");
        let refused = "";
        try { marin.player.openUrl("file:///etc/passwd"); } catch (e) { refused = e.message; }
        eq(refused.includes("not an http or https URL"), true, "openUrl scheme");
        let bad = "";
        try { marin.ui.saveFile({ suggestedName: "../x", content: "" }); } catch (e) { bad = e.message; }
        eq(bad.includes("plain file name"), true, "saveFile name");
      },
    },
  },
};
"#;
    let none =
        r#"export default { commands: { copy: { run() { marin.clipboard.writeText("x"); } } } };"#;
    let (host, _) = load(
        "effects",
        &[
            (
                "e.js",
                single(
                    "dev.test.effects",
                    "notify = true\nclipboard = true\nexport = true\ncontrol = true",
                    &[ext("all", "command")],
                    js,
                ),
            ),
            (
                "n.js",
                single("dev.test.noperm", "", &[ext("copy", "command")], none),
            ),
        ],
    );
    run_ok(&host, "dev.test.effects/all");
    let p = id("dev.test.effects");
    let player = |command| HostEffect::Player {
        plugin: p.clone(),
        command,
    };
    assert_eq!(
        host.drain_effects(),
        [
            HostEffect::Notify {
                plugin: p.clone(),
                level: NotifyLevel::Warn,
                message: "hello".into()
            },
            HostEffect::CopyText {
                plugin: p.clone(),
                text: "copied".into()
            },
            HostEffect::SaveFile {
                plugin: p.clone(),
                suggested_name: "list.csv".into(),
                content: b"a,b\n".to_vec(),
                mime: Some("text/csv".into())
            },
            player(PlayerCommand::Pause),
            player(PlayerCommand::TuneService(3_273_601_024)),
            player(PlayerCommand::SeekMs(1500)),
            player(PlayerCommand::SeekRelativeMs(-5000)),
            player(PlayerCommand::OpenUrl("https://example.com/a".into())),
        ]
    );
    assert!(host.drain_effects().is_empty(), "drained");
    match host.run_command(&step("dev.test.noperm/copy"), &ctx()) {
        Err(CallError::Denied(m)) => assert!(m.contains("permissions.clipboard"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(host.drain_effects().is_empty());
}

#[test]
fn processors_log_see_the_program_only_with_permission_and_have_no_side_effects() {
    let proc_js = r#"
export default {
  processors: {
    p: {
      accepts: () => ["rgb8"],
      process(frame, ctx) {
        console.log("seen", ctx.program ? ctx.program.name : null, ctx.extensionId);
        if (ctx.program) frame.planes[0].data[0] = 7;
      },
    },
  },
};
"#;
    let effect_js = r#"
export default {
  processors: { p: { accepts: () => ["rgb8"], process() { marin.storage.get("x"); } } },
  commands: { c: { run() { marin.storage.set("x", "ok"); } } },
};
"#;
    let (host, root) = load(
        "processor",
        &[
            (
                "sees.js",
                single(
                    "dev.test.sees",
                    "program = true",
                    &[ext("p", "processor")],
                    proc_js,
                ),
            ),
            (
                "blind.js",
                single("dev.test.blind", "", &[ext("p", "processor")], proc_js),
            ),
            (
                "fx.js",
                single(
                    "dev.test.fx",
                    "storage = true",
                    &[ext("p", "processor"), ext("c", "command")],
                    effect_js,
                ),
            ),
        ],
    );
    let config: PipelineConfig =
        toml::from_str(r#"processors = ["dev.test.blind/p", "dev.test.sees/p", "dev.test.fx/p"]"#)
            .unwrap();
    let (p, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let mut img = RgbImage {
        width: 1,
        height: 1,
        data: vec![0, 0, 0],
    };
    let failures = p.process_rgb(&mut img, Some(&program("灯台守のマリン")));
    assert_eq!(img.data[0], 7, "the permitted processor saw the program");
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].step, step("dev.test.fx/p"));
    match &failures[0].error {
        CallError::Denied(m) => assert!(m.contains("while a processor runs"), "{m}"),
        other => panic!("{other:?}"),
    }
    let messages =
        |p: &str| -> Vec<String> { host.logs(&id(p)).into_iter().map(|l| l.message).collect() };
    assert_eq!(messages("dev.test.sees"), ["seen 灯台守のマリン p"]);
    assert_eq!(messages("dev.test.blind"), ["seen null p"]);
    run_ok(&host, "dev.test.fx/c");
    assert_eq!(
        stored(&root, "dev.test.fx", "x"),
        Some(serde_json::json!("ok"))
    );
}

#[test]
fn hooks_receive_only_their_events_and_programs_only_with_permission() {
    let js = r#"
const record = (key, value) => {
  const list = marin.storage.getJson(key) ?? [];
  list.push(value);
  marin.storage.setJson(key, list);
};
export default {
  hooks: {
    ticks: { onEvent: (event) => record("ticks", event) },
    programs: {
      onEvent: (event, ctx) => record("programs", [event.program && event.program.name, ctx.extensionId]),
    },
  },
};
"#;
    let blind =
        r#"export default { hooks: { h: { onEvent: (e) => marin.storage.setJson("seen", e) } } };"#;
    let (host, root) = load(
        "hooks",
        &[
            (
                "h.js",
                single(
                    "dev.test.hooks",
                    "storage = true\nprogram = true",
                    &[
                        hook("ticks", "[\"recording-started\"]"),
                        hook("programs", "[\"program-changed\", \"caption\"]"),
                    ],
                    js,
                ),
            ),
            (
                "b.js",
                single(
                    "dev.test.blindhook",
                    "storage = true",
                    &[hook("h", "[\"program-changed\"]")],
                    blind,
                ),
            ),
        ],
    );
    let started = PluginEvent::RecordingStarted {
        path: "/r.ts".into(),
    };
    let failures = host.dispatch_event(&started, &ctx());
    assert!(failures.is_empty(), "{failures:?}");
    let event = PluginEvent::ProgramChanged {
        program: Some(program("新番組")),
    };
    let failures = host.dispatch_event(&event, &ctx());
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(
        stored(&root, "dev.test.hooks", "ticks"),
        Some(serde_json::json!([{ "type": "recording-started", "path": "/r.ts" }]))
    );
    assert_eq!(
        stored(&root, "dev.test.hooks", "programs"),
        Some(serde_json::json!([["新番組", ""]]))
    );
    assert_eq!(
        stored(&root, "dev.test.blindhook", "seen"),
        Some(serde_json::json!({ "type": "program-changed", "program": null }))
    );
}

#[test]
fn chapters_merge_sorted_and_commands_run() {
    let js = r#"
let ran = 0;
export default {
  chapters: {
    cm: {
      provide: (media) => [
        { startMs: 60000, endMs: 90000, kind: "commercial" },
        { startMs: 0, kind: "main", title: media.program ? media.program.name : null },
      ],
    },
    marks: { provide: (media) => [{ startMs: 30000, kind: "marker", title: media.title }] },
  },
  commands: { count: { run(ctx) { ran += 1; eq(ctx.playback.mode, "live", "mode"); marin.ui.notify(String(ran)); } } },
};
"#;
    let (host, _) = load(
        "chapters",
        &[(
            "c.js",
            single(
                "dev.test.chapters",
                "program = true\nnotify = true",
                &[
                    ext("cm", "chapter"),
                    ext("marks", "chapter"),
                    ext("count", "command"),
                ],
                js,
            ),
        )],
    );
    let media = MediaInfo {
        source: "/rec.ts".into(),
        title: Some("rec".into()),
        duration_ms: Some(120_000),
        program: Some(program("番組")),
    };
    let (chapters, failures) = host.provide_chapters(
        &[
            step("dev.test.chapters/cm"),
            step("dev.test.chapters/marks"),
        ],
        &media,
    );
    assert!(failures.is_empty(), "{failures:?}");
    let starts: Vec<u64> = chapters.iter().map(|c| c.start_ms).collect();
    assert_eq!(starts, [0, 30_000, 60_000]);
    assert_eq!(chapters[0].title.as_deref(), Some("番組"));
    assert_eq!(chapters[1].kind, ChapterKind::Marker);
    assert_eq!(chapters[2].end_ms, Some(90_000));

    let mut live = ctx();
    live.playback.mode = marin_plugin_host::types::PlaybackMode::Live;
    host.run_command(&step("dev.test.chapters/count"), &live)
        .unwrap();
    host.run_command(&step("dev.test.chapters/count"), &live)
        .unwrap();
    let notes: Vec<String> = host
        .drain_effects()
        .into_iter()
        .map(|e| match e {
            HostEffect::Notify { message, .. } => message,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(notes, ["1", "2"], "module state survives between calls");
}

#[test]
fn panels_render_interactive_views_and_handle_actions() {
    let js = r#"
let last = null;
export default {
  panels: {
    p: {
      render(ctx) {
        return {
          title: `Now: ${ctx.program ? ctx.program.name : "?"}`,
          badges: [{ text: "LIVE", accentRgba: 4278190335 }],
          progress: { value: 0.5, label: "half" },
          rows: [{ label: "last", value: String(last) }],
          inputs: [{ id: "q", label: "Search", placeholder: "title", actionId: "search", submitLabel: "Go" }],
          items: [{ title: "Item 1", subtitle: "s", badge: "new", action: { id: "open", payload: { n: 1 } } }],
          actions: [{ id: "refresh", label: "Refresh", primary: true }],
          links: [{ label: "Site", url: "https://example.com" }],
          body: "hello",
        };
      },
      onAction(actionId, payload, ctx) {
        last = `${actionId}:${JSON.stringify(payload)}:${ctx.extensionId}`;
      },
    },
    bare: { render: () => ({ title: "Bare" }) },
  },
};
"#;
    let (host, _) = load(
        "panels",
        &[(
            "p.js",
            single(
                "dev.test.panel",
                "program = true",
                &[ext("p", "panel"), ext("bare", "panel")],
                js,
            ),
        )],
    );
    let pc = PlayerContext {
        program: Some(program("番組")),
        ..ctx()
    };
    let steps = [step("dev.test.panel/p"), step("dev.test.panel/bare")];
    let (views, failures) = host.render_panels(&steps, &pc);
    assert!(failures.is_empty(), "{failures:?}");
    let v = &views[0].1;
    assert_eq!(v.title, "Now: 番組");
    assert_eq!(v.badges[0].accent_rgba, Some(0xff0000ff));
    assert_eq!(v.progress.as_ref().unwrap().value, 0.5);
    assert_eq!(v.inputs[0].action_id, "search");
    assert_eq!(v.inputs[0].submit_label.as_deref(), Some("Go"));
    let action = v.items[0].action.as_ref().unwrap();
    assert_eq!(
        (action.id.as_str(), action.payload.clone()),
        ("open", Some(serde_json::json!({ "n": 1 })))
    );
    assert!(v.actions[0].primary);
    assert_eq!(v.links[0].url, "https://example.com");
    assert_eq!(v.body.as_deref(), Some("hello"));
    assert_eq!(views[1].1.title, "Bare");
    assert!(views[1].1.rows.is_empty());

    host.invoke_panel_action(&steps[0], "open", Some(serde_json::json!({ "n": 1 })), &pc)
        .unwrap();
    let (views, _) = host.render_panels(&steps[..1], &pc);
    assert_eq!(views[0].1.rows[0].value, r#"open:{"n":1}:p"#);
    match host.invoke_panel_action(&steps[1], "x", None, &pc) {
        Err(CallError::Plugin(m)) => assert!(m.contains("no onAction"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn onunload_runs_on_disposal_and_host_drop_but_not_on_settings_changes() {
    let js = r#"
export default {
  configure(s) { marin.storage.setJson("configured", s); },
  dispose() {
    const n = marin.storage.getJson("disposed") ?? 0;
    marin.storage.setJson("disposed", n + 1);
  },
  commands: { c: { run() {} } },
};
"#;
    let (host, root) = load(
        "dispose",
        &[(
            "d.js",
            single(
                "dev.test.dispose",
                "storage = true",
                &[ext("c", "command")],
                js,
            ),
        )],
    );
    let count = || stored(&root, "dev.test.dispose", "disposed");
    let pid = id("dev.test.dispose");
    host.set_settings(&pid, serde_json::json!({ "a": 1 }))
        .unwrap();
    assert_eq!(count(), None, "a settings change keeps the instance");
    assert_eq!(
        stored(&root, "dev.test.dispose", "configured"),
        Some(serde_json::json!({ "a": 1 }))
    );
    host.dispose_plugin(&pid);
    assert_eq!(count(), Some(serde_json::json!(1)));
    host.dispose_plugin(&pid);
    assert_eq!(
        count(),
        Some(serde_json::json!(1)),
        "nothing live, nothing to unload"
    );
    run_ok(&host, "dev.test.dispose/c");
    drop(host);
    assert_eq!(count(), Some(serde_json::json!(2)));
}

#[test]
fn errors_name_the_line_and_logs_keep_the_newest_entries() {
    let js = r#"
export default {
  commands: {
    boom: {
      run() {
        console.warn("before boom", { n: 1 });
        throw new Error("boom");
      },
    },
    chatty: { run() { for (let i = 0; i < 250; i++) marin.log("debug", "line", i); } },
  },
};
"#;
    let source = single(
        "dev.test.crash",
        "",
        &[ext("boom", "command"), ext("chatty", "command")],
        js,
    );
    let line = js_line(&source, "throw new Error(\"boom\")");
    let (host, _) = load("crash", &[("crash.js", source)]);
    let pid = id("dev.test.crash");
    match host.run_command(&step("dev.test.crash/boom"), &ctx()) {
        Err(CallError::Trap(m)) => {
            assert!(m.starts_with("boom"), "{m}");
            assert!(m.contains(&format!("crash.js:{line}")), "line {line}: {m}");
        }
        other => panic!("{other:?}"),
    }
    let logs = host.logs(&pid);
    assert_eq!(logs.len(), 2, "{logs:?}");
    assert_eq!(logs[0].level, LogLevel::Warn);
    assert_eq!(logs[0].message, r#"before boom {"n":1}"#);
    assert_eq!(logs[1].level, LogLevel::Error);
    assert!(
        logs[1].message.contains("command boom: run"),
        "{}",
        logs[1].message
    );
    assert!(logs[1].message.contains("boom"), "{}", logs[1].message);
    assert!(logs[1].timestamp_ms > 0);

    run_ok(&host, "dev.test.crash/chatty");
    let logs = host.logs(&pid);
    assert_eq!(logs.len(), 200);
    assert_eq!(logs.last().unwrap().message, "line 249");
    assert_eq!(logs.first().unwrap().message, "line 50");
    host.clear_logs(&pid);
    assert!(host.logs(&pid).is_empty());
}

/// 16x16 grey yuv420p, for the async test below.
fn small_yuv() -> VideoFrame {
    let plane = |w: usize, h: usize| Plane {
        data: vec![100; w * h],
        stride: w,
    };
    VideoFrame {
        pts: Pts90k::new(0),
        width: 16,
        height: 16,
        sar: (1, 1),
        color: ColorInfo::BROADCAST_HD,
        planes: [plane(16, 16), plane(8, 8), plane(8, 8)],
    }
}

#[test]
fn async_functions_settle_within_the_call() {
    let js = r#"
export default {
  async configure() { await null; },
  processors: {
    p: {
      accepts: async () => ["yuv420p"],
      async process(frame) {
        await Promise.resolve();
        frame.planes[0].data[0] = 1;
        return frame;
      },
    },
  },
  enrichers: { e: { enrich: async () => ({ work: "async" }) } },
  commands: { stuck: { run: () => new Promise(() => {}) } },
};
"#;
    let (host, _) = load(
        "async",
        &[(
            "a.js",
            single(
                "dev.test.async",
                "program = true",
                &[
                    ext("p", "processor"),
                    ext("e", "enricher"),
                    ext("stuck", "command"),
                ],
                js,
            ),
        )],
    );
    let config: PipelineConfig = toml::from_str(
        r#"processors = ["dev.test.async/p"]
           enrichers = ["dev.test.async/e"]"#,
    )
    .unwrap();
    let (p, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let mut frame = small_yuv();
    assert!(p.process_yuv(&mut frame, None).is_empty());
    assert_eq!(frame.planes[0].data[0], 1);
    assert_eq!(
        p.enrich(&ProgramInfo::default()).0.work.as_deref(),
        Some("async")
    );
    match host.run_command(&step("dev.test.async/stuck"), &ctx()) {
        Err(CallError::Trap(m)) => assert!(m.contains("never settled"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn crypto_hashes_strings_and_bytes_inside_a_processor_without_permissions() {
    let js = r##"
function check() {
  const empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
  eq(marin.crypto.sha256Hex(""), empty, "empty string");
  eq(marin.crypto.sha256Hex(new Uint8Array(0)), empty, "empty bytes");
  const abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
  eq(marin.crypto.sha256Hex("abc"), abc, "abc");
  eq(marin.crypto.sha256Hex(new TextEncoder().encode("abc")), abc, "abc bytes");
  const d = marin.crypto.sha256("abc");
  eq([d instanceof Uint8Array, d.length, d[0], d[31]], [true, 32, 0xba, 0xad], "raw digest");
  eq(marin.crypto.sha256Base64("abc"), "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=", "base64");
  eq(marin.crypto.sha256Hex("マリン"), marin.crypto.sha256Hex(new TextEncoder().encode("マリン")), "utf-8");
  let bad = "";
  try { marin.crypto.sha256(42); } catch (e) { bad = e instanceof TypeError ? e.message : String(e); }
  eq(bad, "marin.crypto.sha256 expects a string or Uint8Array", "wrong input");
  console.info("crypto ok");
}
export default {
  processors: { hash: { accepts: () => ["rgb8"], process() { check(); } } },
};
"##;
    let (host, _) = load(
        "crypto",
        &[(
            "c.js",
            single("dev.test.crypto", "", &[ext("hash", "processor")], js),
        )],
    );
    let config: PipelineConfig =
        toml::from_str(r#"processors = ["dev.test.crypto/hash"]"#).unwrap();
    let (p, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");
    let mut img = RgbImage {
        width: 1,
        height: 1,
        data: vec![0; 3],
    };
    let failures = p.process_rgb(&mut img, None);
    assert!(failures.is_empty(), "{failures:?}");
    let logs = host.logs(&id("dev.test.crypto"));
    assert!(logs.iter().any(|l| l.message == "crypto ok"), "{logs:?}");
}

#[test]
fn errors_thrown_inside_marin_helpers_name_the_plugin_line() {
    let ts = r#"
type Note = { at: number };
export default {
  commands: {
    json: {
      run(): void {
        const note: Note | undefined = undefined;
        marin.storage.setJson("note", note);
      },
    },
    hash: { run(): void { marin.crypto.sha256(7 as unknown as string); } },
  },
};
"#;
    let source = single(
        "dev.test.preludeerr",
        "storage = true",
        &[ext("json", "command"), ext("hash", "command")],
        ts,
    );
    let line_of = |needle: &str| js_line(&source, needle);
    let (json_line, hash_line) = (
        line_of("marin.storage.setJson(\"note\""),
        line_of("marin.crypto.sha256(7"),
    );
    let (host, _) = load("preludeerr", &[("prelude-err.ts", source.clone())]);
    for (s, line, message) in [
        ("dev.test.preludeerr/json", json_line, "no JSON form"),
        ("dev.test.preludeerr/hash", hash_line, "expects a string"),
    ] {
        match host.run_command(&step(s), &ctx()) {
            Err(CallError::Trap(m)) => {
                assert!(m.contains(message), "{m}");
                assert!(
                    m.contains(&format!("(at prelude-err.ts:{line}:")),
                    "line {line}: {m}"
                );
                assert!(!m.contains("__marin_") && !m.contains("eval_script"), "{m}");
            }
            other => panic!("{s}: {other:?}"),
        }
    }
}

#[test]
fn captions_carry_their_pts_and_the_playback_source_needs_the_program_permission() {
    let js = r#"
export default {
  hooks: { h: { onEvent: (e, ctx) => marin.storage.setJson("seen", [e, ctx.playback.source]) } },
};
"#;
    let hooks =
        |pid: &str, permissions: &str| single(pid, permissions, &[hook("h", "[\"caption\"]")], js);
    let (host, root) = load(
        "captionpts",
        &[
            (
                "a.js",
                hooks("dev.test.capsees", "storage = true\nprogram = true"),
            ),
            ("b.js", hooks("dev.test.capblind", "storage = true")),
        ],
    );
    let pc = PlayerContext {
        playback: marin_plugin_host::types::PlaybackState {
            source: Some("/rec/a.ts".into()),
            ..Default::default()
        },
        ..ctx()
    };
    let event = PluginEvent::Caption {
        text: "こんにちは".into(),
        pts90k: Some(123_456),
    };
    let failures = host.dispatch_event(&event, &pc);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(
        stored(&root, "dev.test.capsees", "seen"),
        Some(serde_json::json!([
            { "type": "caption", "text": "こんにちは", "pts90k": 123_456 },
            "/rec/a.ts"
        ]))
    );
    assert_eq!(
        stored(&root, "dev.test.capblind", "seen"),
        Some(serde_json::json!([
            { "type": "caption", "text": "", "pts90k": 123_456 },
            null
        ]))
    );
}

#[test]
fn panel_items_take_a_secondary_action() {
    let js = r#"
export default {
  panels: {
    p: {
      render: () => ({
        title: "Memos",
        items: [
          {
            title: "memo 1",
            action: { id: "seek", payload: { ms: 1000 } },
            secondaryAction: { id: "delete", label: "削除", payload: { n: 1 } },
          },
          { title: "memo 2" },
        ],
      }),
    },
  },
};
"#;
    let (host, _) = load(
        "panelsecondary",
        &[(
            "p.js",
            single("dev.test.panel2", "", &[ext("p", "panel")], js),
        )],
    );
    let (views, failures) = host.render_panels(&[step("dev.test.panel2/p")], &ctx());
    assert!(failures.is_empty(), "{failures:?}");
    let items = &views[0].1.items;
    let secondary = items[0].secondary_action.as_ref().unwrap();
    assert_eq!(
        (
            secondary.id.as_str(),
            secondary.label.as_str(),
            secondary.payload.clone()
        ),
        ("delete", "削除", Some(serde_json::json!({ "n": 1 })))
    );
    assert_eq!(items[0].action.as_ref().unwrap().id, "seek");
    assert!(items[1].secondary_action.is_none());
}

#[test]
fn typescript_and_js_plugins_import_the_builtin_marin_module_without_bundling() {
    let ts = r#"
import {
  DiscordIpcOpcode,
  buildMultipartFormData,
  createJsonCache,
  decodeDiscordIpcFrame,
  encodeDiscordIpcFrame,
  stripAribMarkers,
  type PlayerContext,
} from "marin";

interface Settings {
  prefix?: string;
}

const cache = createJsonCache<string>("sdk", 300);

export default ({
  commands: {
    check: {
      run(_ctx: PlayerContext) {
        eq(stripAribMarkers("[新]🈟灯台守のマリン"), "灯台守のマリン", "stripAribMarkers");

        const mp = buildMultipartFormData(
          [
            { name: "payload_json", value: "{\"ok\":true}" },
            { name: "file", value: new Uint8Array([1, 2, 3]), filename: "a.bin", contentType: "application/octet-stream" },
          ],
          "boundary123",
        );
        eq(mp.contentType, "multipart/form-data; boundary=boundary123", "contentType");
        eq(mp.body.byteLength > 40, true, "multipart body");

        const frame = encodeDiscordIpcFrame(DiscordIpcOpcode.FRAME, { cmd: "SET_ACTIVITY" });
        const decoded = decodeDiscordIpcFrame(frame);
        eq(decoded?.opcode, DiscordIpcOpcode.FRAME, "ipc opcode");
        eq(decoded?.payload, { cmd: "SET_ACTIVITY" }, "ipc payload");

        eq(cache.set("greeting", "hello", 100), true, "cache set");
        eq(cache.get("greeting", 120), "hello", "cache get");
      },
    },
  },
});
"#;
    let js = r#"
import { foldFullwidth } from "marin";

export default ({
  commands: {
    check: {
      run() {
        eq(foldFullwidth("ＡＢＣ　１２３"), "ABC 123", "foldFullwidth");
      },
    },
  },
});
"#;
    let (host, _) = load(
        "builtin-sdk",
        &[
            (
                "sdk_plugin.ts",
                single(
                    "dev.test.sdkts",
                    "storage = true",
                    &[ext("check", "command")],
                    ts,
                ),
            ),
            (
                "sdk_plugin.js",
                single("dev.test.sdkjs", "", &[ext("check", "command")], js),
            ),
        ],
    );
    run_ok(&host, "dev.test.sdkts/check");
    run_ok(&host, "dev.test.sdkjs/check");
}

#[test]
fn processor_plugin_uses_sdk_helpers_and_denies_storage_cache() {
    let pure_proc_ts = r#"
import { bytesToBase64 } from "marin";

export default ({
  processors: {
    p: ({
      accepts: () => ["rgb8"],
      process(frame) {
        const encoded = bytesToBase64(new Uint8Array([1, 2, 3]));
        eq(encoded, "AQID", "bytesToBase64");
        frame.planes[0].data[0] = encoded.length;
      },
    }),
  },
});
"#;
    let denied_proc_ts = r#"
import { createJsonCache } from "marin";

const cache = createJsonCache<number>("proc", 60);

export default ({
  processors: {
    p: {
      accepts: () => ["rgb8"],
      process() {
        cache.get("x");
      },
    },
  },
  commands: {
    c: { run() {} },
  },
});
"#;
    let (host, _) = load(
        "sdk-processor",
        &[
            (
                "pure.ts",
                single(
                    "dev.test.pureproc",
                    "",
                    &[ext("p", "processor")],
                    pure_proc_ts,
                ),
            ),
            (
                "denied.ts",
                single(
                    "dev.test.deniedproc",
                    "storage = true",
                    &[ext("p", "processor"), ext("c", "command")],
                    denied_proc_ts,
                ),
            ),
        ],
    );
    let config: PipelineConfig =
        toml::from_str(r#"processors = ["dev.test.pureproc/p", "dev.test.deniedproc/p"]"#).unwrap();
    let (pipeline, errors) = host.pipeline(&config);
    assert!(errors.is_empty(), "{errors:?}");

    let mut img = RgbImage {
        width: 1,
        height: 1,
        data: vec![0, 0, 0],
    };
    let failures = pipeline.process_rgb(&mut img, None);
    assert_eq!(img.data[0], 4);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].step, step("dev.test.deniedproc/p"));
    match &failures[0].error {
        CallError::Denied(m) => assert!(m.contains("while a processor runs"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bare_imports_fail_load_with_a_bundling_hint() {
    let (host, _) = load(
        "bad-imports",
        &[(
            "npm.ts",
            single(
                "dev.test.badnpm",
                "",
                &[ext("c", "command")],
                r#"import x from "left-pad"; export default { commands: { c: { run() { void x; } } } };"#,
            ),
        )],
    );
    match host.warm(&id("dev.test.badnpm")) {
        Err(CallError::Load(m)) => {
            assert!(m.contains("left-pad"), "{m}");
            assert!(m.contains("esbuild"), "{m}");
        }
        other => panic!("expected CallError::Load, got {other:?}"),
    }
}

#[test]
fn a_folder_plugin_imports_its_own_modules() {
    let root = root("relative-imports");
    let dir = root.join("plugins").join("multi");
    let write = |rel: &str, text: &str| {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write(
        "manifest.json",
        r#"{"id": "dev.test.multi", "name": "m", "version": "0.1.0", "minAppVersion": "0.1.0",
            "main": "main.ts", "permissions": {"notify": true}}"#,
    );
    write(
        "main.ts",
        "import { greet } from \"./src/greet\";\nimport data from \"./data.json\";\nimport { Plugin, foldFullwidth } from \"marin\";\nexport default class extends Plugin {\n  onload(): void { this.addCommand({ id: \"c\", name: \"C\", callback: async () => { const m = await import(\"./src/late.js\"); marin.ui.notify(greet(data.name) + m.late + foldFullwidth(\"\\uff21\")); } }); }\n}\n",
    );
    write(
        "src/greet.ts",
        "import { suffix } from \"./util/index\";\nexport function greet(n: string): string { return `hi ${n}${suffix}`; }\n",
    );
    write(
        "src/util/index.ts",
        "export const suffix: string = \"!\";\n",
    );
    write("src/late.js", "export const late = \"+late\";\n");
    write("data.json", "{\"name\": \"marin\"}");
    let (host, errors) = Host::load(HostConfig {
        app_version: semver::Version::new(0, 1, 0),
        ..HostConfig::new(root.join("plugins"), root.join("data"))
    })
    .unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    host.enable(&id("dev.test.multi")).unwrap();
    host.run_command(&step("dev.test.multi/c"), &PlayerContext::default())
        .unwrap();
    let effects = host.drain_effects();
    assert!(
        matches!(&effects[..], [HostEffect::Notify { message, .. }] if message == "hi marin!+lateA"),
        "{effects:?}"
    );
}

#[test]
fn a_changed_module_is_noticed_and_reloading_runs_the_new_code() {
    let root = root("dev-reload");
    let main = |n: u32| {
        format!(
            "import {{ Plugin }} from \"marin\";\nimport {{ n }} from \"./src/n.js\";\nexport default class extends Plugin {{ onload() {{ this.addCommand({{ id: \"c{n}\", name: \"C\", callback: () => marin.ui.notify(String(n)) }}); }} }}\n"
        )
    };
    plugin_folder(
        &root.join("plugins"),
        "dev",
        &serde_json::json!({ "id": "dev.test.dev", "name": "Dev", "version": "0.1.0",
                             "minAppVersion": "0.1.0", "permissions": { "notify": true } }),
        &[("main.js", &main(1)), ("src/n.js", "export const n = 1;\n")],
    );
    let (host, errors) =
        Host::load(HostConfig::new(root.join("plugins"), root.join("data"))).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let pid = id("dev.test.dev");
    host.enable(&pid).unwrap();
    assert!(!host.sources_changed(&pid));
    // A change to an imported module, with a different size so it shows even on coarse clocks.
    std::fs::write(
        root.join("plugins/dev/src/n.js"),
        "export const n = 22; // changed\n",
    )
    .unwrap();
    std::fs::write(root.join("plugins/dev/main.js"), main(2)).unwrap();
    assert!(host.sources_changed(&pid));
    host.reload_plugin(&pid).unwrap();
    assert!(!host.sources_changed(&pid));
    let ids: Vec<String> = host
        .extensions(&pid)
        .iter()
        .map(|e| e.id.to_string())
        .collect();
    assert_eq!(ids, ["c2"]);
    run_ok(&host, "dev.test.dev/c2");
    assert!(
        matches!(&host.drain_effects()[..], [HostEffect::Notify { message, .. }] if message == "22")
    );
    // A disabled plugin reloads into nothing.
    host.disable(&pid);
    host.reload_plugin(&pid).unwrap();
    assert!(!host.is_running(&pid));
}

#[test]
fn sinks_need_capture_and_enrichers_need_program() {
    let root = root("world-permissions");
    for (name, perms, add) in [
        (
            "sink",
            serde_json::json!({}),
            "this.addSink({ id: \"s\", name: \"S\", send() {} })",
        ),
        (
            "enricher",
            serde_json::json!({}),
            "this.addEnricher({ id: \"e\", name: \"E\", enrich() {} })",
        ),
        (
            "ok",
            serde_json::json!({ "capture": true, "program": true }),
            "this.addSink({ id: \"s\", name: \"S\", send() {} }); this.addEnricher({ id: \"e\", name: \"E\", enrich() {} })",
        ),
    ] {
        plugin_folder(
            &root.join("plugins"),
            name,
            &serde_json::json!({ "id": format!("dev.test.{name}"), "name": name, "version": "0.1.0",
                                 "minAppVersion": "0.1.0", "permissions": perms }),
            &[(
                "main.js",
                &format!(
                    "import {{ Plugin }} from \"marin\";\nexport default class extends Plugin {{ onload() {{ {add}; }} }}\n"
                ),
            )],
        );
    }
    let (host, errors) =
        Host::load(HostConfig::new(root.join("plugins"), root.join("data"))).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    for (pid, want) in [
        ("dev.test.sink", "permissions.capture"),
        ("dev.test.enricher", "permissions.program"),
    ] {
        match host.enable(&id(pid)) {
            Err(CallError::Load(m)) => assert!(m.contains(want), "{m}"),
            other => panic!("{pid}: {other:?}"),
        }
    }
    host.enable(&id("dev.test.ok")).unwrap();
    assert_eq!(host.extensions(&id("dev.test.ok")).len(), 2);
}

#[test]
fn huge_timer_delays_do_not_panic() {
    let js = r#"
export default {
  commands: {
    run: {
      run() {
        const t1 = setTimeout(() => {}, Number.MAX_VALUE);
        const t2 = setTimeout(() => {}, 1e20);
        const t3 = setInterval(() => {}, Number.MAX_VALUE);
        clearTimeout(t1);
        clearTimeout(t2);
        clearInterval(t3);
      },
    },
  },
};
"#;
    let (host, _) = load(
        "huge-timer-delays",
        &[(
            "timers.js",
            single("dev.test.timers", "", &[ext("run", "command")], js),
        )],
    );
    run_ok(&host, "dev.test.timers/run");
}

#[test]
fn crashed_plugin_restarts_automatically_via_scheduler() {
    let root = root("auto-restart");
    plugin_folder(
        &root.join("plugins"),
        "crasher",
        &serde_json::json!({
            "id": "dev.test.crasher",
            "name": "Crasher",
            "version": "0.1.0",
            "minAppVersion": "0.1.0",
            "permissions": { "notify": true }
        }),
        &[(
            "main.js",
            r#"import { Plugin } from "marin";
export default class extends Plugin {
  onload() {
    marin.ui.notify("loaded");
    this.addCommand({
      id: "crash",
      name: "Crash",
      callback() { throw new Error("boom"); },
    });
  }
}
"#,
        )],
    );
    let (host, errors) =
        Host::load(HostConfig::new(root.join("plugins"), root.join("data"))).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let pid = id("dev.test.crasher");
    host.enable(&pid).unwrap();
    assert!(
        matches!(&host.drain_effects()[..], [HostEffect::Notify { message, .. }] if message == "loaded")
    );

    let err = host
        .run_command(&step("dev.test.crasher/crash"), &ctx())
        .unwrap_err();
    assert!(matches!(err, CallError::Trap(_)), "{err:?}");
    assert!(!host.is_running(&pid));

    // Without any external call into the plugin, the scheduler should restart it after RESTART_AFTER[0] (1s).
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if host.is_running(&pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        host.is_running(&pid),
        "plugin did not restart automatically via scheduler"
    );
    let effects = host.drain_effects();
    assert!(
        matches!(&effects[..], [HostEffect::Notify { message, .. }] if message == "loaded"),
        "{effects:?}"
    );
}

#[test]
fn panel_action_errors_without_crashing_plugin() {
    let js = r#"
let counter = 0;
export default {
  panels: {
    view: {
      render() { return { title: "View" }; },
    },
  },
  commands: {
    bump: {
      run() {
        counter += 1;
        marin.ui.notify(String(counter));
      },
    },
  },
};
"#;
    let (host, _) = load(
        "panel-action-no-crash",
        &[(
            "panel.js",
            single(
                "dev.test.panel",
                "notify = true",
                &[ext("view", "panel"), ext("bump", "command")],
                js,
            ),
        )],
    );
    let pid = id("dev.test.panel");
    run_ok(&host, "dev.test.panel/bump");
    assert!(
        matches!(&host.drain_effects()[..], [HostEffect::Notify { message, .. }] if message == "1")
    );

    // Unregistered panel ID should return an error without dropping the instance.
    let err = host
        .invoke_panel_action(&step("dev.test.panel/missing"), "click", None, &ctx())
        .unwrap_err();
    assert!(matches!(err, CallError::Load(_)), "{err:?}");
    assert!(host.is_running(&pid));

    // Registered panel without onAction should return CallError::Plugin without dropping the instance.
    let err = host
        .invoke_panel_action(&step("dev.test.panel/view"), "click", None, &ctx())
        .unwrap_err();
    assert!(matches!(err, CallError::Plugin(_)), "{err:?}");
    assert!(host.is_running(&pid));

    // Instance state is still intact (not restarted).
    run_ok(&host, "dev.test.panel/bump");
    assert!(
        matches!(&host.drain_effects()[..], [HostEffect::Notify { message, .. }] if message == "2")
    );
}

#[test]
fn nested_main_can_import_from_plugin_root() {
    let root = root("nested-main");
    plugin_folder(
        &root.join("plugins"),
        "nested",
        &serde_json::json!({
            "id": "dev.test.nested",
            "name": "Nested",
            "version": "0.1.0",
            "minAppVersion": "0.1.0",
            "main": "src/main.js",
            "permissions": { "notify": true }
        }),
        &[
            (
                "src/main.js",
                r#"import { Plugin } from "marin";
import { value } from "../shared.js";
export default class extends Plugin {
  onload() {
    this.addCommand({
      id: "go",
      name: "Go",
      callback() { marin.ui.notify(value); },
    });
  }
}
"#,
            ),
            ("shared.js", "export const value = \"from-root\";\n"),
        ],
    );
    let (host, errors) =
        Host::load(HostConfig::new(root.join("plugins"), root.join("data"))).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let pid = id("dev.test.nested");
    host.enable(&pid).unwrap();
    run_ok(&host, "dev.test.nested/go");
    assert!(
        matches!(&host.drain_effects()[..], [HostEffect::Notify { message, .. }] if message == "from-root")
    );
}

#[test]
fn cloned_get_request_stays_bodyless() {
    let (port, _) = echo_server();
    let js = format!(
        r#"
export default {{
  commands: {{
    check: {{
      async run() {{
        const req = new Request("http://127.0.0.1:{port}/ok");
        eq(req.__hasBody, false, "orig __hasBody");

        const copy = new Request(req);
        eq(copy.__hasBody, false, "new Request(req) __hasBody");

        const cloned = req.clone();
        eq(cloned.__hasBody, false, "req.clone() __hasBody");

        const r1 = await (await fetch(copy)).json();
        eq(r1.method, "GET", "copy method");
        eq(r1.body, "", "copy body");
        eq(r1.headers["content-length"] ?? null, null, "copy content-length");

        const r2 = await (await fetch(cloned)).json();
        eq(r2.method, "GET", "cloned method");
        eq(r2.body, "", "cloned body");
        eq(r2.headers["content-length"] ?? null, null, "cloned content-length");

        const post = new Request("http://127.0.0.1:{port}/post", {{ method: "POST", body: "hello" }});
        const postClone = post.clone();
        eq(postClone.__hasBody, true, "post clone __hasBody");
        const r3 = await (await fetch(postClone)).json();
        eq(r3.method, "POST", "post clone method");
        eq(r3.body, "hello", "post clone body");
      }},
    }},
  }},
}};
"#
    );
    let (host, _) = load(
        "cloned-get-request",
        &[(
            "req.js",
            single(
                "dev.test.req",
                "hosts = [\"127.0.0.1\"]",
                &[ext("check", "command")],
                &js,
            ),
        )],
    );
    run_ok(&host, "dev.test.req/check");
}
