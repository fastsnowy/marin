//! The plugin API as plugins see it: every world, the web helpers, each `marin.*` service
//! against real local servers, permissions, effects, lifecycle and diagnostics. Plugins here are
//! single-file `.js` plugins written into a fresh plugins folder per test; their JavaScript
//! asserts with `eq`, so a failed check comes back as the call's error.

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

/// A single-file plugin: frontmatter, then [`EQ`], then `js`.
fn single(id: &str, permissions: &str, extensions: &[String], js: &str) -> String {
    format!(
        "/* @marin-plugin\nid = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\napp_min_version = \"0.1.0\"\n\n[permissions]\n{permissions}\n\n{}*/\n{EQ}\n{js}",
        extensions.concat()
    )
}

fn root(test: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("api")
        .join(test);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("plugins")).unwrap();
    root
}

fn load_with(
    test: &str,
    files: &[(&str, String)],
    edit: impl FnOnce(&mut HostConfig),
) -> (Host, PathBuf) {
    let root = root(test);
    for (name, text) in files {
        std::fs::write(root.join("plugins").join(name), text).unwrap();
    }
    let mut config = HostConfig::new(root.join("plugins"), root.join("data"));
    edit(&mut config);
    let (host, errors) = Host::load(config).unwrap();
    assert!(errors.is_empty(), "load errors: {errors:?}");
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
    let m = host.manifest(&id("dev.test.multi")).unwrap();
    assert_eq!(
        m.worlds(),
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
fn a_missing_extension_export_fails_the_load_with_its_name() {
    let js = r#"export default { commands: { present: { run() {} } } };"#;
    let (host, _) = load(
        "missing-export",
        &[(
            "m.js",
            single(
                "dev.test.missing",
                "",
                &[ext("present", "command"), ext("absent", "command")],
                js,
            ),
        )],
    );
    match host.warm(&id("dev.test.missing")) {
        Err(CallError::Load(m)) => assert!(m.contains("absent"), "{m}"),
        other => panic!("{other:?}"),
    }
    let (host, _) = load(
        "no-default",
        &[(
            "m.js",
            single(
                "dev.test.nodefault",
                "",
                &[ext("c", "command")],
                "export const x = 1;",
            ),
        )],
    );
    match host.warm(&id("dev.test.nodefault")) {
        Err(CallError::Load(m)) => assert!(m.contains("export default"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn settings_are_checked_against_the_schema_file_and_an_inline_schema() {
    let root = root("settings-schema");
    let folder = root.join("plugins/folder");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("plugin.toml"),
        r#"id = "dev.test.folder"
name = "Folder"
version = "0.1.0"
app_min_version = "0.1.0"
settings_schema = "settings.schema.json"

[[extension]]
id = "c"
world = "command"
label = "C"
"#,
    )
    .unwrap();
    std::fs::write(
        folder.join("settings.schema.json"),
        r#"{ "type": "object", "additionalProperties": false,
             "properties": { "n": { "type": "integer", "maximum": 5 } } }"#,
    )
    .unwrap();
    std::fs::write(
        folder.join("main.js"),
        "export default { commands: { c: { run() {} } } };",
    )
    .unwrap();
    let inline = format!(
        "/* @marin-plugin\nid = \"dev.test.inline\"\nname = \"Inline\"\nversion = \"0.1.0\"\napp_min_version = \"0.1.0\"\n\n[settings_schema]\ntype = \"object\"\nrequired = [\"mode\"]\n[settings_schema.properties.mode]\ntype = \"string\"\nenum = [\"fast\", \"slow\"]\n\n{}*/\n{EQ}\nlet mode;\nexport default {{ configure(s) {{ mode = s.mode; }}, commands: {{ c: {{ run() {{ eq(mode, \"slow\", \"mode\"); }} }} }} }};\n",
        ext("c", "command")
    );
    std::fs::write(root.join("plugins/inline.js"), inline).unwrap();
    let (host, errors) =
        Host::load(HostConfig::new(root.join("plugins"), root.join("data"))).unwrap();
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
  eq([marin.apiVersion, marin.plugin.id, marin.plugin.version], [1, "dev.test.web", "0.1.0"], "marin");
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
fn http_supports_query_json_ok_raw_headers_and_shorthands() {
    let (port, lines) = echo_server();
    let js = r#"
let base;
export default {
  configure(s) { base = `http://127.0.0.1:${s.port}`; },
  commands: {
    http: {
      run() {
        const g = marin.http.get(`${base}/echo?x=1`, {
          query: { q: "a b", list: [1, 2], skip: null },
          headers: { "x-test": "yes" },
        });
        eq([g.status, g.ok], [200, true], "get status");
        const e = g.json();
        eq([e.method, e.target, e.headers["x-test"]], ["GET", "/echo?x=1&q=a+b&list=1&list=2", "yes"], "get echo");
        eq(g.headers["x-multi"], "a, b", "merged headers");
        eq(g.rawHeaders.filter(([k]) => k.toLowerCase() === "x-multi").map(([, v]) => v), ["a", "b"], "raw headers");

        const p = marin.http.post(`${base}/items`, { json: { n: 1 } });
        eq([p.status, p.ok], [201, true], "post status");
        const pe = p.json();
        eq([pe.method, JSON.parse(pe.body), pe.headers["content-type"]],
           ["POST", { n: 1 }, "application/json; charset=utf-8"], "post echo");

        eq(marin.http.put(`${base}/m`, { body: "x" }).json().method, "PUT", "put");
        eq(marin.http.patch(`${base}/m`, { body: new Uint8Array([65]) }).json().body, "A", "patch");
        eq(marin.http.delete(`${base}/m`).json().method, "DELETE", "delete");

        const miss = marin.http.request({ url: `${base}/missing`, timeoutMs: 2000 });
        eq([miss.status, miss.ok, miss.json().target], [404, false, "/missing"], "404");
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
    assert_eq!(lines[0], "GET /echo?x=1&q=a+b&list=1&list=2 HTTP/1.1");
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
                        hook("ticks", "[\"tick\"]"),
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
    let steps = [
        step("dev.test.hooks/ticks"),
        step("dev.test.hooks/programs"),
        step("dev.test.blindhook/h"),
    ];
    let failures = host.dispatch_event(&steps, &PluginEvent::Tick { now_ms: 5 }, &ctx());
    assert!(failures.is_empty(), "{failures:?}");
    let event = PluginEvent::ProgramChanged {
        program: Some(program("新番組")),
    };
    let failures = host.dispatch_event(&steps, &event, &ctx());
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(
        stored(&root, "dev.test.hooks", "ticks"),
        Some(serde_json::json!([{ "type": "tick", "nowMs": 5 }]))
    );
    assert_eq!(
        stored(&root, "dev.test.hooks", "programs"),
        Some(serde_json::json!([["新番組", "programs"]]))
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
fn dispose_runs_on_settings_changes_explicit_disposal_and_host_drop() {
    let js = r#"
export default {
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
    host.dispose_plugin(&pid);
    assert_eq!(count(), None, "nothing live, nothing to dispose");
    run_ok(&host, "dev.test.dispose/c");
    host.set_settings(&pid, serde_json::json!({ "a": 1 }))
        .unwrap();
    assert_eq!(count(), Some(serde_json::json!(1)));
    run_ok(&host, "dev.test.dispose/c");
    host.dispose_plugin(&pid);
    assert_eq!(count(), Some(serde_json::json!(2)));
    run_ok(&host, "dev.test.dispose/c");
    drop(host);
    assert_eq!(count(), Some(serde_json::json!(3)));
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
    let line = source
        .lines()
        .position(|l| l.contains("throw new Error(\"boom\")"))
        .unwrap()
        + 1;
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
        logs[1].message.contains("commands.boom.run"),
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
    let line_of = |needle: &str| source.lines().position(|l| l.contains(needle)).unwrap() + 1;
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
    let steps = [step("dev.test.capsees/h"), step("dev.test.capblind/h")];
    let failures = host.dispatch_event(&steps, &event, &pc);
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
fn typescript_and_js_plugins_import_builtin_marin_plugin_sdk_without_bundling() {
    let ts = r#"
import {
  DiscordIpcOpcode,
  buildMultipartFormData,
  createJsonCache,
  decodeDiscordIpcFrame,
  definePlugin,
  encodeDiscordIpcFrame,
  stripAribMarkers,
  type PlayerContext,
} from "marin-plugin-sdk";

interface Settings {
  prefix?: string;
}

const cache = createJsonCache<string>("sdk", 300);

export default definePlugin<Settings>({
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
import { definePlugin, foldFullwidth } from "marin-plugin-sdk";

export default definePlugin({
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
import { bytesToBase64, definePlugin, defineProcessor } from "marin-plugin-sdk";

export default definePlugin({
  processors: {
    p: defineProcessor({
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
import { createJsonCache, definePlugin } from "marin-plugin-sdk";

const cache = createJsonCache<number>("proc", 60);

export default definePlugin({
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
fn unsupported_imports_fail_load_with_marin_plugin_sdk_message() {
    let (host, _) = load(
        "bad-imports",
        &[
            (
                "npm.ts",
                single(
                    "dev.test.badnpm",
                    "",
                    &[ext("c", "command")],
                    r#"import x from "left-pad"; export default { commands: { c: { run() { void x; } } } };"#,
                ),
            ),
            (
                "rel.js",
                single(
                    "dev.test.badrel",
                    "",
                    &[ext("c", "command")],
                    r#"import x from "./other.js"; export default { commands: { c: { run() { void x; } } } };"#,
                ),
            ),
        ],
    );
    for (plugin_id, bad_spec) in [
        ("dev.test.badnpm", "left-pad"),
        ("dev.test.badrel", "./other.js"),
    ] {
        match host.warm(&id(plugin_id)) {
            Err(CallError::Load(m)) => {
                assert!(m.contains(bad_spec), "{m}");
                assert!(m.contains("marin-plugin-sdk"), "{m}");
            }
            other => panic!("{plugin_id}: expected CallError::Load, got {other:?}"),
        }
    }
}
