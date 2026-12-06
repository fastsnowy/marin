//! Drives the built `marin-plugin` binary end to end: both init templates → validate → run, the
//! bundled example plugins, events, timers, pack → installer round trips and dev installs.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use marin_plugin_host::HostConfig;
use marin_plugin_host::install::Installer;
use serde_json::{Value, json};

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

/// Writes a plugin folder `<dir>/<name>` with a manifest for `id` (plus `permissions`) and
/// `main.js`.
fn plugin(dir: &Path, name: &str, id: &str, permissions: Value, main: &str) -> PathBuf {
    let folder = dir.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let manifest = json!({
        "id": id, "name": id, "version": "0.1.0", "minAppVersion": "0.1.0",
        "permissions": permissions,
    });
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::write(folder.join("main.js"), main).unwrap();
    folder
}

fn logs(v: &Value) -> Vec<String> {
    v["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["message"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn help_and_version() {
    assert!(ok(&["--help"]).contains("install-dev"));
    let run = ok(&["run", "--help"]);
    assert!(run.contains("--ipc-override") && run.contains("--list") && run.contains("--wait"));
    for sub in ["init", "validate", "pack", "install-dev"] {
        assert!(ok(&[sub, "-h"]).contains(&format!("marin-plugin {sub}")));
    }
    assert!(ok(&["--version"]).starts_with("marin-plugin "));
    assert_eq!(cli(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(cli(&["validate"]).status.code(), Some(2));
    assert_eq!(cli(&["run", "x", "--bogus"]).status.code(), Some(2));
    assert_eq!(cli(&["init", "Bad Id"]).status.code(), Some(2));
    assert_eq!(
        cli(&["init", "dev.t.x", "--template", "nope"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn the_minimal_template_validates_and_runs_without_a_build() {
    let dir = root("minimal");
    ok(&[
        "init",
        "dev.t.min",
        "--template",
        "minimal",
        "--out",
        s(&dir),
    ]);
    let p = dir.join("dev.t.min");
    for f in [
        "manifest.json",
        "main.ts",
        "src/format.ts",
        "AGENTS.md",
        ".claude/skills/marin-plugin/SKILL.md",
    ] {
        assert!(p.join(f).is_file(), "{f}");
    }
    let v = ok_json(&["validate", s(&p)]);
    let r = &v["plugins"][0];
    assert_eq!(r["id"], "dev.t.min");
    assert_eq!(r["typescript"], true);
    assert_eq!(
        r["settings"]["defaults"],
        json!({ "greeting": "Now playing" })
    );
    let registered: Vec<(&str, &str)> = r["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["id"].as_str().unwrap(), e["world"].as_str().unwrap()))
        .collect();
    assert_eq!(registered, [("copy-title", "command"), ("now", "panel")]);
    assert_eq!(r["extensions"][0]["hotkeys"], json!(["mod+shift+c"]));
    let human = ok(&["validate", s(&p)]);
    assert!(
        human.contains("copy-title [command] Copy the program title (mod+shift+c)"),
        "{human}"
    );

    let list = ok_json(&["run", s(&p), "--list"]);
    assert_eq!(list["extensions"].as_array().unwrap().len(), 2);

    let v = ok_json(&[
        "run",
        s(&p),
        "--ext",
        "copy-title",
        "--input",
        r#"{"program":{"name":"番組"}}"#,
    ]);
    assert_eq!(
        v["effects"],
        json!([
            { "type": "copy-text", "plugin": "dev.t.min", "text": "番組" },
            { "type": "notify", "plugin": "dev.t.min", "level": "info", "message": "Copied" }
        ])
    );
    let v = ok_json(&[
        "run",
        s(&p),
        "--ext",
        "now",
        "--settings",
        r#"{"greeting":"Hi"}"#,
        "--input",
        r#"{"program":{"name":"X"}}"#,
    ]);
    assert_eq!(v["output"]["view"]["title"], "Hi: X");
    // Several extensions: --ext is required, and an unknown one names the others.
    let o = cli(&["run", s(&p)]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    let o = cli(&["run", s(&p), "--ext", "nope"]);
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("copy-title (command)"),
        "{}",
        text(&o)
    );
    // Settings that break the schema are refused before the plugin runs.
    let o = cli(&[
        "run",
        s(&p),
        "--ext",
        "now",
        "--settings",
        r#"{"greeting":3}"#,
    ]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));

    // Events reach registerEvent callbacks; data.json persists with --data-dir.
    let data = dir.join("data");
    let event = r#"{"type":"program-changed","program":{"name":"A"}}"#;
    ok_json(&[
        "run",
        s(&p),
        "--event",
        event,
        "--event",
        event,
        "--data-dir",
        s(&data),
    ]);
    let saved = std::fs::read_to_string(data.join("dev.t.min/data.json")).unwrap();
    assert_eq!(saved, r#"{"seen":2}"#);
    let v = ok_json(&["run", s(&p), "--ext", "now", "--data-dir", s(&data)]);
    assert_eq!(v["output"]["view"]["rows"][0]["value"], "2");

    let again = cli(&[
        "init",
        "dev.t.min",
        "--template",
        "minimal",
        "--out",
        s(&dir),
    ]);
    assert_eq!(again.status.code(), Some(1), "refuses to overwrite");
}

#[test]
fn the_esbuild_template_is_an_npm_project_that_loads_its_built_entry() {
    let dir = root("esbuild");
    ok(&["init", "dev.t.esb", "--out", s(&dir)]);
    let p = dir.join("dev.t.esb");
    for f in [
        "manifest.json",
        "package.json",
        "esbuild.config.mjs",
        "tsconfig.json",
        "src/main.ts",
        "src/format.ts",
        ".gitignore",
    ] {
        assert!(p.join(f).is_file(), "{f}");
    }
    let pkg: Value =
        serde_json::from_str(&std::fs::read_to_string(p.join("package.json")).unwrap()).unwrap();
    assert_eq!(
        pkg["devDependencies"]["marin"],
        "npm:marin-plugin-sdk@^0.2.0"
    );
    let scripts = &pkg["scripts"];
    assert_eq!(scripts["dev"], "node esbuild.config.mjs");
    assert_eq!(
        scripts["build"],
        "tsc --noEmit && node esbuild.config.mjs production"
    );
    assert_eq!(
        scripts["validate"],
        "tsc --noEmit && node esbuild.config.mjs production && marin-plugin validate ."
    );
    assert_eq!(
        scripts["install-dev"],
        "tsc --noEmit && node esbuild.config.mjs production && marin-plugin install-dev . --link"
    );
    assert_eq!(
        scripts["pack"],
        "tsc --noEmit && node esbuild.config.mjs production && marin-plugin pack ."
    );
    let readme = std::fs::read_to_string(p.join("README.md")).unwrap();
    assert!(
        readme.contains("npm run install-dev") && readme.contains("npx marin-plugin run"),
        "{readme}"
    );
    let config = std::fs::read_to_string(p.join("esbuild.config.mjs")).unwrap();
    assert!(config.contains(r#"external: ["marin"]"#), "{config}");
    // Before `npm run build` there is no main.js.
    let (success, v) = json(&["validate", s(&p)]);
    assert!(
        !success && v["error"].as_str().unwrap().contains("main.js"),
        "{v}"
    );
    // What esbuild would write: one module importing only "marin".
    std::fs::write(
        p.join("main.js"),
        "import { Plugin } from \"marin\";\nconst pad = (s) => s.padStart(3, \"*\");\nexport default class extends Plugin { onload() { this.addCommand({ id: \"c\", name: \"C\", callback: () => this.app.ui.notify(pad(\"x\")) }); } }\n",
    )
    .unwrap();
    let v = ok_json(&["run", s(&p)]);
    assert_eq!(v["effects"][0]["message"], "**x");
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
    let toolkit = ok_json(&["validate", &repo("sdk/examples/program-toolkit")]);
    let worlds: Vec<&str> = toolkit["plugins"][0]["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["world"].as_str().unwrap())
        .collect();
    assert_eq!(worlds, ["overlay", "panel", "command"]);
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
fn validate_reports_start_failures_with_the_log() {
    let dir = root("broken");
    let p = plugin(
        &dir,
        "broken",
        "dev.t.broken",
        json!({}),
        "import { Plugin } from \"marin\";\nexport default class extends Plugin { onload() { console.log(\"starting\"); throw new Error(\"no config\"); } }\n",
    );
    let (success, v) = json(&["validate", s(&p)]);
    assert!(!success, "{v}");
    let e = v["error"].as_str().unwrap();
    assert!(e.contains("no config") && e.contains("main.js:2"), "{e}");
    assert!(e.contains("[info] starting"), "{e}");
    let bare = plugin(
        &dir,
        "bare",
        "dev.t.bare",
        json!({}),
        "import x from \"left-pad\";\nexport default x;\n",
    );
    let (success, v) = json(&["validate", s(&bare)]);
    assert!(
        !success && v["error"].as_str().unwrap().contains("esbuild"),
        "{v}"
    );
    let o = cli(&["validate", s(&dir.join("missing"))]);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn repeated_events_reach_one_live_instance_in_order() {
    let dir = root("events");
    let p = plugin(
        &dir,
        "seq",
        "dev.t.seq",
        json!({ "program": true }),
        r#"import { Plugin } from "marin";
let last = null;
let delivered = 0;
export default class extends Plugin {
  onload() {
    this.registerEvent("caption", (event) => {
      if (event.text === "boom") throw new Error("boom");
      if (event.text === last) { console.log(`skip ${event.text}`); return; }
      last = event.text;
      delivered += 1;
      console.log(`deliver ${delivered} ${event.text} @${event.pts90k}`);
    });
  }
}
"#,
    );
    let a = r#"{"type":"caption","text":"a","pts90k":90000}"#;
    let b = r#"{"type":"caption","text":"b"}"#;
    let v = ok_json(&["run", s(&p), "--event", a, "--event", a, "--event", b]);
    assert_eq!(v["output"]["events"].as_array().unwrap().len(), 3, "{v}");
    assert_eq!(
        logs(&v),
        ["deliver 1 a @90000", "skip a", "deliver 2 b @null"]
    );
    let single = ok_json(&["run", s(&p), "--event", a]);
    assert_eq!(
        single["output"],
        json!({ "event": { "type": "caption", "text": "a", "pts90k": 90000 } })
    );

    let boom = r#"{"type":"caption","text":"boom"}"#;
    let (success, v) = json(&["run", s(&p), "--event", a, "--event", boom, "--event", b]);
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
        s(&p),
        "--event",
        r#"{"type":"program-changed","program":null}"#,
    ]);
    assert!(
        !success && v["error"].as_str().unwrap().contains("no callback"),
        "{v}"
    );
    let o = cli(&["run", s(&p), "--event", a, "--ext", "x"]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
}

#[test]
fn chapters_and_processors_run() {
    let dir = root("chapter");
    let p = plugin(
        &dir,
        "both",
        "dev.t.both",
        json!({}),
        r#"import { Plugin } from "marin";
export default class extends Plugin {
  onload() {
    this.addChapterProvider({ id: "chap", name: "Chapters",
      provide: async (media) => [{ startMs: 0, kind: "main", title: media.title }] });
    this.addProcessor({ id: "invert", name: "Invert", format: "rgb8", process(frame) {
      const d = frame.planes[0].data;
      for (let i = 0; i < d.length; i++) d[i] = 255 - d[i];
    } });
  }
}
"#,
    );
    let v = ok_json(&[
        "run",
        s(&p),
        "--ext",
        "chap",
        "--input",
        r#"{"source":"/rec.ts","title":"Ep 1"}"#,
    ]);
    assert_eq!(
        v["output"],
        json!([{ "startMs": 0, "endMs": null, "kind": "main", "title": "Ep 1" }])
    );
    let v = ok_json(&[
        "run",
        s(&p),
        "--ext",
        "invert",
        "--format",
        "rgb8",
        "--size",
        "16x8",
    ]);
    let out = &v["output"];
    assert_eq!(
        (out["width"].as_u64(), out["height"].as_u64()),
        (Some(16), Some(8))
    );
    assert_eq!(out["changed"], true);
    let (success, v) = json(&["run", s(&p), "--ext", "invert", "--format", "yuv420p"]);
    assert!(
        !success && v["error"].as_str().unwrap().contains("rgb8"),
        "{v}"
    );

    let lgd = ok_json(&["run", &repo("plugins/lgd-delogo"), "--size", "32x16"]);
    assert_eq!(lgd["output"]["format"], "yuv420p");
    assert_eq!(lgd["output"]["changed"], false, "no logo configured");
}

#[test]
fn timers_run_while_waiting_and_unload_runs_on_dispose() {
    let dir = root("timers");
    let p = plugin(
        &dir,
        "later",
        "dev.t.later",
        json!({ "notify": true, "program": true }),
        r#"import { Plugin } from "marin";
export default class extends Plugin {
  onload() {
    this.addCommand({ id: "later", name: "Later", callback: () => {
      setTimeout(() => this.app.ui.notify(marin.guide.services().map((s) => s.name).join(",")), 50);
    } });
  }
  onunload() { console.log("unloaded"); }
}
"#,
    );
    let guide = r#"{"services":[{"id":1,"serviceId":1,"networkId":1,"name":"A"},{"id":2,"serviceId":2,"networkId":1,"name":"B"}]}"#;
    let v = ok_json(&["run", s(&p), "--guide", guide]);
    assert_eq!(v["effects"], json!([]), "the timer has not fired yet");
    let v = ok_json(&["run", s(&p), "--guide", guide, "--wait", "300", "--dispose"]);
    assert_eq!(v["effects"][0]["message"], "A,B", "{v}");
    assert_eq!(logs(&v), ["unloaded"]);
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
    let p = plugin(
        &dir,
        "ipc",
        "dev.t.ipc",
        json!({ "ipc": ["discord-ipc-*"], "notify": true }),
        r#"import { Plugin } from "marin";
export default class extends Plugin {
  onload() {
    this.addCommand({ id: "ping", name: "ping", callback: () => {
      const h = marin.ipc.connect("discord-ipc-0", { timeoutMs: 1000 });
      marin.ipc.write(h, "hello");
      let got = null;
      for (let i = 0; i < 50 && got === null; i++) got = marin.ipc.read(h, 64, 100);
      marin.ui.notify(new TextDecoder().decode(got));
    } });
  }
}
"#,
    );
    let o = format!("discord-ipc-0={}", sock.display());
    let v = ok_json(&["run", s(&p), "--ipc-override", &o]);
    assert_eq!(v["effects"][0]["message"], "pong:hello", "{v}");
    assert_eq!(server.join().unwrap(), "hello");
    let bad = cli(&["run", s(&p), "--ipc-override", "no-equals"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn packed_plugins_stage_in_the_installer() {
    let dir = root("pack");
    ok(&[
        "init",
        "dev.t.packed",
        "--template",
        "minimal",
        "--out",
        s(&dir),
    ]);
    let folder = dir.join("dev.t.packed");
    std::fs::create_dir_all(folder.join("node_modules/x")).unwrap();
    std::fs::write(folder.join("node_modules/x/i.js"), "").unwrap();
    std::fs::write(folder.join(".secret"), "").unwrap();

    let installs = dir.join("installs");
    let config = HostConfig::new(installs.join("plugins"), installs.join("plugin-data"));
    let installer = Installer::new(&config);

    let zip = dir.join("out/folder.zip");
    ok(&["pack", s(&folder), "--out", s(&zip)]);
    assert_eq!(
        zip_names(&zip),
        [
            "dev.t.packed/AGENTS.md",
            "dev.t.packed/README.md",
            "dev.t.packed/main.ts",
            "dev.t.packed/manifest.json",
            "dev.t.packed/settings.schema.json",
            "dev.t.packed/src/format.ts",
        ]
    );
    let staged = installer.stage_path(&zip).unwrap();
    assert!(staged.problems.is_empty(), "{:?}", staged.problems);
    let id = staged.plugins[0].manifest.id.clone();
    installer.commit(staged, &[id]).unwrap();
    assert!(
        installs
            .join("plugins/dev.t.packed/src/format.ts")
            .is_file()
    );
    // The archive validates and runs as is.
    ok_json(&["validate", s(&zip)]);
    ok_json(&["run", s(&zip), "--list"]);

    // An npm project packs like a release: manifest, built entry, schema, README, LICENSE.
    ok(&["init", "dev.t.npm", "--out", s(&dir)]);
    let npm = dir.join("dev.t.npm");
    std::fs::write(npm.join("LICENSE"), "MIT").unwrap();
    std::fs::write(
        npm.join("main.js"),
        "import { Plugin } from \"marin\";\nexport default class extends Plugin {}\n",
    )
    .unwrap();
    let o = bin()
        .args(["pack", s(&npm)])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        zip_names(&dir.join("dev.t.npm-0.1.0.zip")),
        [
            "dev.t.npm/LICENSE",
            "dev.t.npm/README.md",
            "dev.t.npm/main.js",
            "dev.t.npm/manifest.json",
            "dev.t.npm/settings.schema.json",
        ]
    );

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
fn install_dev_replaces_by_id_keeps_plugin_data_and_can_link() {
    let dir = root("install");
    let plugins = dir.join("state/plugins");
    let data = dir.join("state/plugin-data/dev.t.inst");
    ok(&[
        "init",
        "dev.t.inst",
        "--template",
        "minimal",
        "--out",
        s(&dir.join("src")),
    ]);
    let src = dir.join("src/dev.t.inst");
    // An older install under another folder name, with saved settings.
    let old = plugins.join("old-name");
    std::fs::create_dir_all(old.join("src")).unwrap();
    for f in [
        "manifest.json",
        "main.ts",
        "settings.schema.json",
        "src/format.ts",
    ] {
        std::fs::copy(src.join(f), old.join(f)).unwrap();
    }
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("settings.json"), r#"{"greeting":"kept"}"#).unwrap();

    let out = ok(&["install-dev", s(&src), "--dir", s(&plugins)]);
    assert!(out.contains("replaced"), "{out}");
    assert!(!old.exists(), "the old copy is gone");
    assert!(plugins.join("dev.t.inst/src/format.ts").is_file());
    let leftovers: Vec<_> = std::fs::read_dir(&plugins)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "no staging leftovers: {leftovers:?}");
    assert_eq!(
        std::fs::read_to_string(data.join("settings.json")).unwrap(),
        r#"{"greeting":"kept"}"#
    );

    // --link replaces the copy with a link (MARIN_STATE_DIR picks the default folder).
    let o = bin()
        .args(["install-dev", s(&src), "--link"])
        .env("MARIN_STATE_DIR", dir.join("state"))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let target = plugins.join("dev.t.inst");
    assert!(target.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(
        std::fs::canonicalize(&target).unwrap(),
        std::fs::canonicalize(&src).unwrap()
    );

    // The app's host loads and starts it through the link.
    let config = HostConfig::new(plugins.clone(), dir.join("state/plugin-data"));
    let (host, errors) = marin_plugin_host::Host::load(config).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let id = "dev.t.inst".to_string().try_into().unwrap();
    host.enable(&id).unwrap();
    assert_eq!(host.extensions(&id).len(), 2);
    drop(host);

    // A broken plugin is not installed, and the link stays.
    std::fs::write(src.join("main.ts"), "export default {};").unwrap();
    let o = cli(&["install-dev", s(&src), "--dir", s(&plugins)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        target.symlink_metadata().unwrap().file_type().is_symlink(),
        "left alone"
    );
}
