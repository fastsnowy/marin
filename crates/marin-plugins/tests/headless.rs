use std::path::{Path, PathBuf};
use std::time::Duration;

use marin_plugins::{Outgoing, Plugin, PlayerState};
use nsh_engine::Limits;
use serde_json::json;

fn built(name: &str, src: &Path) -> PathBuf {
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    marin_plugins::build::build(src, &out, false).unwrap();
    out
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn wait_outgoing(plugin: &Plugin, n: usize) -> Vec<Outgoing> {
    let mut got = Vec::new();
    for _ in 0..200 {
        got.extend(plugin.take_outgoing());
        if got.len() >= n {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    got
}

#[test]
fn hooks_and_enricher_run_without_a_window() {
    let plugin = Plugin::open(&built("hello", &repo().join("plugins-next/hello"))).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let registered = wait_outgoing(&plugin, 1);
    assert_eq!(registered, vec![Outgoing::Command { plugin: "dev.marin.hello".into(), id: "hello.greet".into(), label: "あいさつする".into() }]);

    plugin.set_player(PlayerState { service: "TOKYO MX1".into(), ..Default::default() });
    plugin.emit("tune", json!({ "service": "TOKYO MX1" }));
    let notes = wait_outgoing(&plugin, 1);
    assert_eq!(notes, vec![Outgoing::Notify { plugin: "dev.marin.hello".into(), text: "hello: TOKYO MX1 を選局しました".into(), level: "info".into() }]);

    let enriched = plugin.enrich(json!({ "name": "【新】作品名 #1" }), Duration::from_secs(5)).unwrap();
    assert_eq!(enriched, json!({ "work": "作品名 #1", "tags": ["hello"] }));
}

#[test]
fn fetch_outside_declared_hosts_is_refused() {
    let plugin = Plugin::open(&built("sandboxed", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sandboxed").as_path())).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let answer = plugin.enrich(json!({ "url": "https://example.com/" }), Duration::from_secs(5)).unwrap();
    assert_eq!(answer, json!({ "code": "ERR_ACCESS_DENIED", "permission": "network" }));
}

#[test]
fn a_call_past_its_budget_is_cut_off_and_the_plugin_goes_on() {
    let mut plugin = Plugin::open(&built("sandboxed-limits", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sandboxed").as_path())).unwrap();
    plugin.limits = Limits { call_budget: Duration::from_millis(100), ..Limits::default() };
    let _engine = plugin.start_headless().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    plugin.emit("spin", json!(null));
    plugin.emit("ping", json!({ "n": 1 }));
    let notes = wait_outgoing(&plugin, 1);
    assert_eq!(notes, vec![Outgoing::Notify { plugin: "dev.marin.test-sandboxed".into(), text: "pong 1".into(), level: "info".into() }]);
    assert!(plugin.errors().iter().any(|e| e.contains("budget")), "{:?}", plugin.errors());
}

fn keys() -> (nsh_package::TrustStore, nsh_package::SecretKey, nsh_package::Certificate) {
    let root = nsh_package::SecretKey::generate().unwrap();
    let release = nsh_package::SecretKey::generate().unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let cert = nsh_package::certify(&root, &release.public(), &["dev.marin.*".into()], now - 60, now + 3600);
    let mut trust = nsh_package::TrustStore::new();
    trust.add_root(root.public());
    (trust, release, cert)
}

#[test]
fn a_signed_package_runs_and_a_tampered_one_is_refused() {
    let out = built("hello-pkg", &repo().join("plugins-next/hello"));
    let (trust, key, cert) = keys();
    let bytes = marin_plugins::build::package(&out, 1, &key, &cert).unwrap();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("packages");

    let plugin = Plugin::open_package(&bytes, &trust, &dir).unwrap();
    let _engine = plugin.start_headless().unwrap();
    let enriched = plugin.enrich(json!({ "name": "作品" }), Duration::from_secs(5)).unwrap();
    assert_eq!(enriched, json!({ "work": "作品", "tags": ["hello"] }));
    assert!(plugin.bundle(marin_plugins::Surface::Panel).is_ok());

    let mut tampered = bytes.clone();
    let at = tampered.windows(5).position(|w| w == b"hello").unwrap();
    tampered[at] = b'j';
    assert!(Plugin::open_package(&tampered, &trust, &dir).is_err());
    assert!(Plugin::open_package(&bytes, &nsh_package::TrustStore::new(), &dir).is_err());
}
