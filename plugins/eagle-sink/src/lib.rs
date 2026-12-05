//! Sends each capture to Eagle (https://eagle.cool) through its local API:
//! `POST {url}` with `{"path", "name", "annotation", "tags", "folderId"?}`, the body of
//! `/api/item/addFromPath`. Settings: `url` (default Eagle's localhost endpoint), optional
//! `token` (appended as `?token=`), optional `folder_id`.

use std::sync::OnceLock;

use marin_plugin::sink::marin::plugin::host::{self, LogLevel, Method, Request};
use marin_plugin::sink::{self, exports::marin::plugin::sink as api};
use marin_plugin::types::Capture;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default = "default_url")]
    url: String,
    token: Option<String>,
    folder_id: Option<String>,
}

fn default_url() -> String {
    "http://localhost:41595/api/item/addFromPath".into()
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();

struct Eagle;

impl sink::Guest for Eagle {
    fn configure(settings: String) -> Result<(), String> {
        let parsed = serde_json::from_str(&settings).map_err(|e| format!("settings: {e}"))?;
        SETTINGS
            .set(parsed)
            .map_err(|_| "configured twice".to_string())
    }
}

impl api::Guest for Eagle {
    fn send(_id: String, capture: Capture) -> Result<(), String> {
        let settings = SETTINGS.get().ok_or("not configured")?;
        let body = item(&capture, settings.folder_id.as_deref());
        let url = match &settings.token {
            Some(t) => format!("{}?token={t}", settings.url),
            None => settings.url.clone(),
        };
        let response = host::http_request(&Request {
            method: Method::Post,
            url,
            headers: vec![("content-type".into(), "application/json".into())],
            body: Some(body.to_string().into_bytes()),
        })
        .map_err(|e| format!("{e:?}"))?;
        if response.status != 200 {
            return Err(format!(
                "Eagle answered {}: {}",
                response.status,
                String::from_utf8_lossy(&response.body)
            ));
        }
        host::log(LogLevel::Info, &format!("sent {}", capture.path));
        Ok(())
    }
}

/// The addFromPath body. The name is the file name without extension; tags are the
/// capture's tags plus the work title.
fn item(c: &Capture, folder_id: Option<&str>) -> serde_json::Value {
    let m = &c.meta;
    let name = c
        .path
        .rsplit(['/', '\\'])
        .next()
        .and_then(|f| f.rsplit_once('.').map(|(stem, _)| stem))
        .unwrap_or(&c.path);
    let mut tags = m.tags.clone();
    tags.extend(m.work.clone());
    let annotation = [
        m.program.clone(),
        m.episode.as_ref().map(|e| format!("episode {e}")),
        m.service.clone(),
        m.broadcast_time.clone(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n");
    let mut body = json!({
        "path": c.path,
        "name": name,
        "annotation": annotation,
        "tags": tags,
    });
    if let Some(id) = folder_id {
        body["folderId"] = json!(id);
    }
    body
}

sink::export_sink!(Eagle);
