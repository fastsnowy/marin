//! `marin-plugin validate`: load, start in QuickJS (running `onload()`), list what the plugin
//! registered and check its settings.

use std::path::Path;

use marin_plugin_host::types::LogEntry;
use marin_plugin_host::{PluginId, validate_settings};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::args::{Args, Spec};
use crate::load::{Loaded, Options};
use crate::util::json_arg;
use crate::{Outcome, print_json};

pub const SPEC: Spec = Spec {
    values: &["settings"],
    flags: &["json"],
};

pub const HELP: &str = "\
marin-plugin validate <path> [--settings <file|json>] [--json]

Loads a plugin folder or a .zip the way the app does, resolves its imports, strips its
TypeScript, starts it in QuickJS the way enabling it does (constructing its Plugin class and
running onload()), lists what it registered, and checks the settings against settingsSchema.

Options:
  --settings <file|json>  Settings to check and start with (JSON text, @file or a file
                          path). Without it the plugin starts with {}.
  --json                  Print a machine-readable report.
";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub entry: String,
    pub typescript: bool,
    pub extensions: Vec<Value>,
    pub permissions: Value,
    pub settings: Value,
    pub logs: Vec<LogEntry>,
}

pub fn main(argv: &[String]) -> Outcome {
    let args = Args::parse(argv, &SPEC).map_err(crate::usage)?;
    let path = args.one("path").map_err(crate::usage)?;
    let settings = args
        .value("settings")
        .map(|s| json_arg(s, "settings"))
        .transpose()?;
    let json = args.flag("json");
    match check(Path::new(path), settings.as_ref()) {
        Ok(reports) => {
            if json {
                print_json(&json!({ "ok": true, "plugins": reports }));
            } else {
                for r in &reports {
                    print_report(r);
                }
            }
            Ok(())
        }
        Err(e) if json => {
            print_json(&json!({ "ok": false, "error": e }));
            Err(crate::Failure::Reported)
        }
        Err(e) => Err(e.into()),
    }
}

/// Validates every plugin under `path`; the first problem is the error.
pub fn check(path: &Path, settings: Option<&Value>) -> Result<Vec<Report>, String> {
    let loaded = Loaded::open(path, Options::default())?;
    loaded
        .ids
        .iter()
        .map(|id| check_one(&loaded, id, settings))
        .collect()
}

fn check_one(loaded: &Loaded, id: &PluginId, settings: Option<&Value>) -> Result<Report, String> {
    let host = &loaded.host;
    let m = loaded.manifest(id);
    let defaults = schema_defaults(m.settings_schema.as_ref());
    if let (Some(schema), Some(d)) = (&m.settings_schema, &defaults) {
        validate_settings(schema, d)
            .map_err(|e| format!("{id}: settings_schema defaults: {}", e.join("; ")))?;
    }
    if let Some(s) = settings {
        host.set_settings(id, s.clone())
            .map_err(|e| format!("{id}: settings: {e}"))?;
    }
    let effective = host.settings(id)?;
    host.validate_plugin_settings(id, &effective)
        .map_err(|e| format!("{id}: settings: {}", e.join("; ")))?;
    loaded.start(id)?;
    let logs = host.logs(id);
    let p = &m.permissions;
    let list = |v: Vec<String>| Value::from(v);
    Ok(Report {
        id: id.to_string(),
        name: m.name.clone(),
        version: m.version.to_string(),
        description: m.description.clone(),
        entry: loaded.shown(&m.entry.display().to_string()),
        typescript: m
            .entry
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ts") || e.eq_ignore_ascii_case("mts")),
        extensions: host
            .extensions(id)
            .iter()
            .map(|e| {
                json!({
                    "id": e.id,
                    "world": e.world.as_str(),
                    "label": e.label,
                    "description": e.description,
                    "format": e.format.map(|f| f.as_str()),
                    "hotkeys": e.hotkeys,
                })
            })
            .collect(),
        permissions: json!({
            "hosts": list(p.hosts.iter().map(ToString::to_string).collect()),
            "ipc": list(p.ipc.iter().map(ToString::to_string).collect()),
            "storage": p.storage,
            "capture": p.capture,
            "program": p.program,
            "clipboard": p.clipboard,
            "notify": p.notify,
            "export": p.export,
            "control": p.control,
        }),
        settings: json!({
            "schema": m.settings_schema.is_some(),
            "defaults": defaults,
            "effective": effective,
        }),
        logs: logs
            .into_iter()
            .map(|mut l| {
                l.message = loaded.shown(&l.message);
                l
            })
            .collect(),
    })
}

/// `{ key: default }` for each top-level property with a `default`.
fn schema_defaults(schema: Option<&Value>) -> Option<Value> {
    let props = schema?.get("properties")?.as_object()?;
    let map: Map<String, Value> = props
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), v.get("default")?.clone())))
        .collect();
    Some(Value::Object(map))
}

/// `id [world] label (format, hotkeys)` for one registered extension.
pub fn extension_line(e: &Value) -> String {
    let mut extra = Vec::new();
    if let Some(f) = e["format"].as_str() {
        extra.push(f.to_string());
    }
    if let Some(keys) = e["hotkeys"].as_array().filter(|a| !a.is_empty()) {
        let keys: Vec<&str> = keys.iter().filter_map(Value::as_str).collect();
        extra.push(keys.join(" "));
    }
    format!(
        "{} [{}] {}{}",
        e["id"].as_str().unwrap_or_default(),
        e["world"].as_str().unwrap_or_default(),
        e["label"].as_str().unwrap_or_default(),
        if extra.is_empty() {
            String::new()
        } else {
            format!(" ({})", extra.join(", "))
        }
    )
}

fn print_report(r: &Report) {
    println!("✓ {} {} ({})", r.id, r.version, r.name);
    if let Some(d) = &r.description {
        println!("  {d}");
    }
    println!(
        "  entry: {}{}",
        r.entry,
        if r.typescript { " (TypeScript)" } else { "" }
    );
    println!("  registered:");
    if r.extensions.is_empty() {
        println!("    (nothing)");
    }
    for e in &r.extensions {
        println!("    - {}", extension_line(e));
    }
    let p = &r.permissions;
    let names = |k: &str| {
        let v: Vec<&str> = p[k]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if v.is_empty() {
            "none".to_string()
        } else {
            v.join(", ")
        }
    };
    let on: Vec<&str> = [
        "storage",
        "capture",
        "program",
        "clipboard",
        "notify",
        "export",
        "control",
    ]
    .into_iter()
    .filter(|k| p[*k].as_bool() == Some(true))
    .collect();
    println!("  permissions:");
    println!("    hosts: {}", names("hosts"));
    println!("    ipc: {}", names("ipc"));
    println!(
        "    granted: {}",
        if on.is_empty() {
            "none".to_string()
        } else {
            on.join(", ")
        }
    );
    println!("  settings: {}", r.settings["effective"]);
    if !r.logs.is_empty() {
        println!("  logs:");
        for l in &r.logs {
            println!("    [{}] {}", l.level.as_str(), l.message);
        }
    }
}
