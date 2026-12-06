//! Drives the built `marin-plugin` binary end to end: scaffold → validate → run for every
//! world, the bundled example plugins, pack → installer round trips and dev installs.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use marin_plugin_host::HostConfig;
use marin_plugin_host::install::Installer;
use serde_json::{Value, json};

const WORLDS: [&str; 8] = [
    "processor",
    "enricher",
    "sink",
    "overlay",
    "panel",
    "command",
    "hook",
    "chapter",
];

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_marin-plugin"));
    c.env_remove("MARIN_STATE_DIR");
    c
}

fn cli(args: &[&str]) -> Output {
    bin().args(args).output().expect("marin-plugin runs")
}

fn text(o: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn ok(args: &[&str]) -> String {
    let o = cli(args);
    assert!(o.status.success(), "{args:?}\n{}", text(&o));
    String::from_utf8(o.stdout).unwrap()
}

/// Runs with `--json` appended and returns the parsed report, whatever the exit code.
fn json(args: &[&str]) -> (bool, Value) {
    let mut all = args.to_vec();
    all.push("--json");
    let o = cli(&all);
    let v: Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("{all:?}: not JSON ({e})\n{}", text(&o)));
    (o.status.success(), v)
}

fn ok_json(args: &[&str]) -> Value {
    let (success, v) = json(args);
    assert!(success && v["ok"] == true, "{args:?}\n{v:#}");
    v
}

fn root(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn repo(rel: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
        .display()
        .to_string()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// `marin-plugin init` and returns the created path.
fn init(out: &Path, id: &str, extra: &[&str]) -> PathBuf {
    let mut args = vec!["init", id, "--out", s(out)];
    args.extend_from_slice(extra);
    ok(&args);
    let folder = out.join(id);
    if folder.is_dir() {
        return folder;
    }
    let ext = if extra.contains(&"--js") { "js" } else { "ts" };
    out.join(format!("{id}.{ext}"))
}

#[test]
fn help_and_version() {
    assert!(ok(&["--help"]).contains("install-dev"));
    assert!(ok(&["run", "--help"]).contains("--ipc-override"));
    for sub in ["init", "validate", "pack", "install-dev"] {
        assert!(ok(&[sub, "-h"]).contains(&format!("marin-plugin {sub}")));
    }
    assert!(ok(&["--version"]).starts_with("marin-plugin "));
    assert_eq!(cli(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(cli(&["validate"]).status.code(), Some(2));
    assert_eq!(cli(&["run", "x", "--bogus"]).status.code(), Some(2));
    assert_eq!(cli(&["init", "Bad Id"]).status.code(), Some(2));
}

#[test]
fn every_world_scaffolds_validates_and_runs_as_folder_and_single_file() {
    let dir = root("scaffold");
    let layouts: [&[&str]; 4] = [
        &[],
        &["--js"],
        &["--single-file"],
        &["--single-file", "--js"],
    ];
    for (i, world) in WORLDS.iter().enumerate() {
        // Every world in two layouts, and every layout across the worlds.
        for layout in [layouts[i % 4], layouts[(i + 1) % 4]] {
            let tag = layout.join("").replace("--", "-");
            let id = format!("dev.t.{world}{tag}");
            let mut extra = vec!["--world", world];
            extra.extend_from_slice(layout);
            let path = init(&dir, &id, &extra);
            assert!(path.exists(), "{}", path.display());
            if layout.contains(&"--single-file") {
                let src = std::fs::read_to_string(&path).unwrap();
                assert!(src.starts_with("/* @marin-plugin"), "{src}");
                assert!(src.contains("[settings_schema]"), "{src}");
                assert!(
                    src.contains("import { definePlugin } from \"marin-plugin-sdk\";"),
                    "{src}"
                );
            } else {
                for f in ["plugin.toml", "settings.schema.json"] {
                    assert!(path.join(f).is_file(), "{f}");
                }
                let entry = if layout.contains(&"--js") {
                    "main.js"
                } else {
                    "main.ts"
                };
                assert!(path.join(entry).is_file(), "{entry}");
                let src = std::fs::read_to_string(path.join(entry)).unwrap();
                assert!(
                    src.contains("import { definePlugin } from \"marin-plugin-sdk\";"),
                    "{src}"
                );
            }
            let v = ok_json(&["validate", s(&path)]);
            let p = &v["plugins"][0];
            assert_eq!(p["id"], id.as_str());
            assert_eq!(p["extensions"][0]["world"], *world);
            assert_eq!(p["typescript"], !layout.contains(&"--js"));
            assert_eq!(p["settings"]["defaults"], json!({ "greeting": "Hello" }));
            let r = ok_json(&["run", s(&path)]);
            assert_eq!(r["world"], *world);
            assert_eq!(r["extension"], format!("{id}/main"));
            assert!(r["durationMs"].as_f64().unwrap() >= 0.0);
        }
    }
    let again = cli(&["init", "dev.t.panel", "--out", s(&dir)]);
    assert_eq!(again.status.code(), Some(1), "refuses to overwrite");
}

#[test]
fn bundled_plugins_validate() {
    for (dir, id, world) in [
        ("plugins/eagle-sink", "dev.marin.eagle-sink", "sink"),
        (
            "plugins/syobocal-enricher",
            "dev.marin.syobocal-enricher",
            "enricher",
        ),
        ("plugins/lgd-delogo", "dev.marin.lgd-delogo", "processor"),
    ] {
        let v = ok_json(&["validate", &repo(dir)]);
        let p = &v["plugins"][0];
        assert_eq!(p["id"], id);
        assert_eq!(p["extensions"][0]["world"], world);
        assert!(p["entry"].as_str().unwrap().ends_with("main.js"), "{p}");
        assert!(p["permissions"]["hosts"].is_array());
    }
    let human = ok(&["validate", &repo("plugins/eagle-sink")]);
    assert!(human.contains("hosts: localhost:41595"), "{human}");
    assert!(human.contains("granted: capture, program"), "{human}");
    // Settings are checked against the schema.
    let (success, v) = json(&[
        "validate",
        &repo("plugins/eagle-sink"),
        "--settings",
        r#"{"nope":1}"#,
    ]);
    assert!(!success && v["ok"] == false, "{v}");
    assert!(v["error"].as_str().unwrap().contains("nope"), "{v}");
}

#[test]
fn validate_reports_load_failures() {
    let dir = root("broken");
    let file = dir.join("broken.js");
    std::fs::write(
        &file,
        "/* @marin-plugin\nid = \"dev.t.broken\"\nname = \"b\"\nversion = \"0.1.0\"\napp_min_version = \"0.1.0\"\n\n[[extension]]\nid = \"gone\"\nworld = \"command\"\nlabel = \"g\"\n*/\nexport default { configure() { console.log(\"configuring\"); }, commands: {} };\n",
    )
    .unwrap();
    let (success, v) = json(&["validate", s(&file)]);
    assert!(!success, "{v}");
    let e = v["error"].as_str().unwrap();
    assert!(e.contains("gone"), "{e}");
    assert!(e.contains(s(&file)) || e.contains("dev.t.broken"), "{e}");
    let o = cli(&["validate", s(&dir.join("missing"))]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn command_effects_come_back_as_json() {
    let dir = root("command");
    let p = init(&dir, "dev.t.cmd", &["--world", "command"]);
    let v = ok_json(&[
        "run",
        s(&p),
        "--ext",
        "main",
        "--settings",
        r#"{"greeting":"Hi"}"#,
        "--input",
        r#"{"playback":{"mode":"live"}}"#,
    ]);
    assert_eq!(
        v["effects"],
        json!([{ "type": "notify", "plugin": "dev.t.cmd", "level": "info", "message": "Hi (live)" }])
    );
    assert_eq!(v["output"], Value::Null);
    // Settings that break the schema are refused before the plugin runs.
    let o = cli(&["run", s(&p), "--settings", r#"{"greeting":3}"#]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    // An unknown extension names the ones that exist.
    let o = cli(&["run", s(&p), "--ext", "nope"]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("main (command)"),
        "{}",
        text(&o)
    );
}

#[test]
fn panels_render_after_an_action() {
    let dir = root("panel");
    let p = init(&dir, "dev.t.panel", &[]);
    let plain = ok_json(&["run", s(&p)]);
    assert_eq!(plain["output"]["action"], Value::Null);
    assert_eq!(plain["output"]["view"]["title"], "Hello");
    let v = ok_json(&["run", s(&p), "--action", "press", "--payload", r#"{"n":1}"#]);
    let view = &v["output"]["view"];
    assert_eq!(
        v["output"]["action"],
        json!({ "id": "press", "payload": { "n": 1 } })
    );
    assert_eq!(view["rows"][1], json!({ "label": "Pressed", "value": "1" }));
    assert_eq!(view["actions"][0]["id"], "press");
    let logs = v["logs"].to_string();
    assert!(logs.contains(r#"action press {\"n\":1}"#), "{logs}");
}

#[test]
fn hooks_get_the_given_event() {
    let dir = root("hook");
    let p = init(&dir, "dev.t.hook", &["--world", "hook", "--single-file"]);
    let event = dir.join("event.json");
    std::fs::write(
        &event,
        r#"{"type":"program-changed","program":{"name":"X"}}"#,
    )
    .unwrap();
    for arg in [format!("@{}", event.display()), event.display().to_string()] {
        let v = ok_json(&["run", s(&p), "--event", &arg]);
        assert_eq!(v["output"]["event"]["type"], "program-changed");
        assert!(
            v["logs"].to_string().contains("Hello: program-changed"),
            "{v}"
        );
    }
    let tick = ok_json(&["run", s(&p)]);
    assert_eq!(tick["output"]["event"]["type"], "tick");
    let (success, v) = json(&["run", s(&p), "--event", r#"{"type":"caption","text":"x"}"#]);
    assert!(!success, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("does not subscribe"),
        "{v}"
    );
}

#[test]
fn repeated_events_reach_one_live_instance_in_order() {
    let dir = root("hook-seq");
    let file = dir.join("seq.js");
    std::fs::write(
        &file,
        r#"/* @marin-plugin
id = "dev.t.seq"
name = "seq"
version = "0.1.0"
app_min_version = "0.1.0"

[permissions]
program = true

[[extension]]
id = "dedupe"
world = "hook"
label = "dedupe"
events = ["caption", "tick"]
*/
let last = null;
let delivered = 0;
export default {
  hooks: {
    dedupe: {
      onEvent(event) {
        if (event.type !== "caption") return;
        if (event.text === "boom") throw new Error("boom");
        if (event.text === last) { console.log(`skip ${event.text}`); return; }
        last = event.text;
        delivered += 1;
        console.log(`deliver ${delivered} ${event.text} @${event.pts90k}`);
      },
    },
  },
};
"#,
    )
    .unwrap();
    let a = r#"{"type":"caption","text":"a","pts90k":90000}"#;
    let b = r#"{"type":"caption","text":"b"}"#;
    let v = ok_json(&["run", s(&file), "--event", a, "--event", a, "--event", b]);
    let types: Vec<&Value> = v["output"]["events"].as_array().unwrap().iter().collect();
    assert_eq!(types.len(), 3, "{v}");
    assert_eq!(types[0]["pts90k"], 90000);
    assert!(v["output"].get("event").is_none(), "{v}");
    let logs: Vec<&str> = v["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["message"].as_str().unwrap())
        .collect();
    assert_eq!(logs, ["deliver 1 a @90000", "skip a", "deliver 2 b @null"]);

    let single = ok_json(&["run", s(&file), "--event", a]);
    assert_eq!(
        single["output"],
        json!({ "event": { "type": "caption", "text": "a", "pts90k": 90000 } })
    );

    let boom = r#"{"type":"caption","text":"boom"}"#;
    let (success, v) = json(&["run", s(&file), "--event", a, "--event", boom, "--event", b]);
    assert!(!success, "{v}");
    let error = v["error"].as_str().unwrap();
    assert!(error.starts_with("event 2 of 3 (\"caption\"): "), "{v}");
    assert!(error.contains("boom (at "), "{v}");
    assert!(
        !v["logs"].to_string().contains("deliver 2"),
        "stopped at the failure: {v}"
    );

    let (success, v) = json(&[
        "run",
        s(&file),
        "--event",
        a,
        "--event",
        r#"{"type":"program-changed","program":null}"#,
    ]);
    assert!(!success, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("does not subscribe"),
        "{v}"
    );
    assert!(
        v["logs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|l| !l["message"].as_str().unwrap().starts_with("deliver")),
        "nothing ran: {v}"
    );
}

#[test]
fn chapters_and_processors_run() {
    let dir = root("chapter");
    let c = init(&dir, "dev.t.chap", &["--world", "chapter", "--js"]);
    let v = ok_json(&[
        "run",
        s(&c),
        "--input",
        r#"{"source":"/rec.ts","title":"Ep 1"}"#,
    ]);
    assert_eq!(
        v["output"],
        json!([{ "startMs": 0, "endMs": null, "kind": "main", "title": "Ep 1" }])
    );

    let p = init(&dir, "dev.t.proc", &["--world", "processor"]);
    let v = ok_json(&["run", s(&p), "--format", "rgb8", "--size", "16x8"]);
    let out = &v["output"];
    assert_eq!(
        (out["width"].as_u64(), out["height"].as_u64()),
        (Some(16), Some(8))
    );
    assert_eq!(out["format"], "rgb8");
    assert_eq!(out["changed"], true, "the template inverts colors");
    assert_ne!(out["checksum"], out["inputChecksum"]);
    let (success, v) = json(&["run", s(&p), "--format", "yuv420p"]);
    assert!(
        !success && v["error"].as_str().unwrap().contains("rgb8"),
        "{v}"
    );

    let lgd = ok_json(&["run", &repo("plugins/lgd-delogo"), "--size", "32x16"]);
    assert_eq!(lgd["output"]["format"], "yuv420p");
    assert_eq!(lgd["output"]["changed"], false, "no logo configured");
}

#[test]
fn guide_snapshots_and_dispose_reach_the_plugin() {
    let dir = root("guide");
    let file = dir.join("g.js");
    std::fs::write(
        &file,
        r#"/* @marin-plugin
id = "dev.t.guide"
name = "g"
version = "0.1.0"
app_min_version = "0.1.0"

[permissions]
program = true

[[extension]]
id = "names"
world = "command"
label = "names"
*/
export default {
  dispose() { console.log("disposed"); },
  commands: {
    names: { run() { console.log(marin.guide.services().map((s) => s.name).join(",")); } },
  },
};
"#,
    )
    .unwrap();
    let guide = r#"{"services":[{"id":1,"serviceId":1,"networkId":1,"name":"A"},{"id":2,"serviceId":2,"networkId":1,"name":"B"}]}"#;
    let v = ok_json(&["run", s(&file), "--guide", guide, "--dispose"]);
    let logs: Vec<&str> = v["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["message"].as_str().unwrap())
        .collect();
    assert_eq!(logs, ["A,B", "disposed"]);
    let v = ok_json(&["run", s(&file)]);
    assert!(!v["logs"].to_string().contains("disposed"), "{v}");
}

#[cfg(unix)]
#[test]
fn ipc_overrides_point_targets_at_a_local_socket() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let dir = root("ipc");
    let sock = dir.join("d.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0; 64];
        let n = s.read(&mut buf).unwrap();
        let mut reply = b"pong:".to_vec();
        reply.extend_from_slice(&buf[..n]);
        s.write_all(&reply).unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    });
    let file = dir.join("ipc.js");
    std::fs::write(
        &file,
        r#"/* @marin-plugin
id = "dev.t.ipc"
name = "ipc"
version = "0.1.0"
app_min_version = "0.1.0"

[permissions]
ipc = ["discord-ipc-*"]
notify = true

[[extension]]
id = "ping"
world = "command"
label = "ping"
*/
export default {
  commands: {
    ping: {
      run() {
        const h = marin.ipc.connect("discord-ipc-0", { timeoutMs: 1000 });
        marin.ipc.write(h, "hello");
        let got = null;
        for (let i = 0; i < 50 && got === null; i++) got = marin.ipc.read(h, 64, 100);
        marin.ui.notify(new TextDecoder().decode(got));
      },
    },
  },
};
"#,
    )
    .unwrap();
    let o = format!("discord-ipc-0={}", sock.display());
    let v = ok_json(&["run", s(&file), "--ipc-override", &o]);
    assert_eq!(v["effects"][0]["message"], "pong:hello", "{v}");
    assert_eq!(server.join().unwrap(), "hello");
    let bad = cli(&["run", s(&file), "--ipc-override", "no-equals"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn packed_plugins_stage_in_the_installer() {
    let dir = root("pack");
    let folder = init(&dir, "dev.t.packed", &["--world", "command"]);
    std::fs::create_dir_all(folder.join("node_modules/x")).unwrap();
    std::fs::write(folder.join("node_modules/x/i.js"), "").unwrap();
    std::fs::write(folder.join(".secret"), "").unwrap();
    std::fs::create_dir_all(folder.join("assets")).unwrap();
    std::fs::write(folder.join("assets/note.txt"), "hi").unwrap();
    let single = init(
        &dir,
        "dev.t.single",
        &["--world", "chapter", "--single-file"],
    );

    let installs = dir.join("installs");
    let config = HostConfig::new(installs.join("plugins"), installs.join("plugin-data"));
    let installer = Installer::new(&config);

    let zip = dir.join("out/folder.zip");
    ok(&["pack", s(&folder), "--out", s(&zip)]);
    let names = zip_names(&zip);
    assert_eq!(
        names,
        [
            "dev.t.packed/assets/note.txt",
            "dev.t.packed/main.ts",
            "dev.t.packed/plugin.toml",
            "dev.t.packed/settings.schema.json",
        ]
    );
    let staged = installer.stage_path(&zip).unwrap();
    assert!(staged.problems.is_empty(), "{:?}", staged.problems);
    assert_eq!(staged.plugins.len(), 1);
    assert_eq!(staged.plugins[0].manifest.id.as_str(), "dev.t.packed");
    let id = staged.plugins[0].manifest.id.clone();
    installer.commit(staged, &[id]).unwrap();
    assert!(installs.join("plugins/dev.t.packed/main.ts").is_file());
    // The archive validates and runs as is.
    ok_json(&["validate", s(&zip)]);
    ok_json(&["run", s(&zip)]);

    // Default output name, in the working directory.
    let o = bin()
        .args(["pack", s(&single)])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let zip = dir.join("dev.t.single-0.1.0.zip");
    assert_eq!(zip_names(&zip), ["dev.t.single.ts"]);
    let staged = installer.stage_path(&zip).unwrap();
    assert!(staged.problems.is_empty(), "{:?}", staged.problems);
    assert_eq!(staged.plugins[0].manifest.id.as_str(), "dev.t.single");

    // An invalid plugin is not packed.
    std::fs::write(folder.join("main.ts"), "export default {};").unwrap();
    let bad = dir.join("bad.zip");
    assert_eq!(
        cli(&["pack", s(&folder), "--out", s(&bad)]).status.code(),
        Some(1)
    );
    assert!(!bad.exists());
}

fn zip_names(path: &Path) -> Vec<String> {
    let archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut names: Vec<String> = archive
        .file_names()
        .map(|n| n.unwrap().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn install_dev_replaces_by_id_and_keeps_plugin_data() {
    let dir = root("install");
    let plugins = dir.join("state/plugins");
    let data = dir.join("state/plugin-data/dev.t.inst");
    // An older install under another folder name, with saved settings.
    let old = plugins.join("old-name");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    let src = init(&dir.join("src"), "dev.t.inst", &["--world", "command"]);
    std::fs::create_dir_all(&old).unwrap();
    for f in ["plugin.toml", "main.ts", "settings.schema.json"] {
        std::fs::copy(src.join(f), old.join(f)).unwrap();
    }
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"greeting":"kept"}"#).unwrap();

    let out = ok(&["install-dev", s(&src), "--dir", s(&plugins)]);
    assert!(out.contains("replaced"), "{out}");
    assert!(!old.exists(), "the old copy is gone");
    assert!(plugins.join("dev.t.inst/main.ts").is_file());
    assert_eq!(
        std::fs::read_to_string(data.join("settings.json")).unwrap(),
        r#"{"greeting":"kept"}"#
    );

    // MARIN_STATE_DIR picks the default folder; single files land as <id>.<ext>.
    let single = init(
        &dir.join("src"),
        "dev.t.one",
        &["--world", "hook", "--single-file", "--js"],
    );
    let o = bin()
        .args(["install-dev", s(&single)])
        .env("MARIN_STATE_DIR", dir.join("state"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    assert!(plugins.join("dev.t.one.js").is_file());

    // The app's host loads both.
    let config = HostConfig::new(plugins.clone(), dir.join("state/plugin-data"));
    let (host, errors) = marin_plugin_host::Host::load(config).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let mut ids: Vec<&str> = host.manifests().map(|m| m.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["dev.t.inst", "dev.t.one"]);

    // A broken plugin is not installed.
    std::fs::write(src.join("main.ts"), "export default {};").unwrap();
    let o = cli(&["install-dev", s(&src), "--dir", s(&plugins)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(plugins.join("dev.t.inst/main.ts").is_file(), "left alone");
    assert_ne!(
        std::fs::read_to_string(plugins.join("dev.t.inst/main.ts")).unwrap(),
        "export default {};"
    );
}
