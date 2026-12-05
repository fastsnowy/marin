//! `marin:plugin/host`: the only way a sink or enricher reaches outside its sandbox. Every
//! function checks the manifest's permissions before doing anything.

use std::io::Read;
use std::path::PathBuf;

use crate::runtime::State;
use crate::wit::sink::marin::plugin::host::{
    Host, HttpError, LogLevel, Method, Request, Response, StorageError,
};

/// Largest stored value, and largest log line kept.
const MAX_VALUE: usize = 1 << 20;
const MAX_LOG: usize = 4096;
/// Largest HTTP response body handed to the plugin.
const MAX_RESPONSE: u64 = 16 << 20;

impl State {
    fn storage_path(&mut self, key: &str) -> Result<PathBuf, StorageError> {
        if !self.plugin.manifest.permissions.storage {
            self.denied = Some("storage (permissions.storage is not set)".into());
            return Err(StorageError::Denied);
        }
        let ok = (1..=128).contains(&key.len())
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            && !key.starts_with('.');
        if !ok {
            return Err(StorageError::Invalid(format!(
                "key {key:?} must be 1-128 of A-Z a-z 0-9 . _ - and not start with ."
            )));
        }
        Ok(self.plugin.data_dir.join("storage").join(key))
    }
}

impl Host for State {
    fn log(&mut self, level: LogLevel, mut message: String) {
        if message.len() > MAX_LOG {
            let end = message.floor_char_boundary(MAX_LOG);
            message.truncate(end);
        }
        let level = match level {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        };
        eprintln!("plugin {} {level}: {message}", self.plugin.manifest.id);
    }

    fn storage_get(&mut self, key: String) -> Result<Option<Vec<u8>>, StorageError> {
        let path = self.storage_path(&key)?;
        match std::fs::read(path) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StorageError::Io(e.to_string())),
        }
    }

    fn storage_set(&mut self, key: String, value: Vec<u8>) -> Result<(), StorageError> {
        let path = self.storage_path(&key)?;
        if value.len() > MAX_VALUE {
            return Err(StorageError::Invalid(format!(
                "value is {} bytes, the limit is {MAX_VALUE}",
                value.len()
            )));
        }
        let io = |e: std::io::Error| StorageError::Io(e.to_string());
        std::fs::create_dir_all(path.parent().expect("storage_path has a parent")).map_err(io)?;
        // Write then rename, so a crash never leaves half a value.
        let tmp = path.with_extension("tmp~");
        std::fs::write(&tmp, &value).map_err(io)?;
        std::fs::rename(&tmp, &path).map_err(io)
    }

    fn http_request(&mut self, req: Request) -> Result<Response, HttpError> {
        let url = url::Url::parse(&req.url)
            .map_err(|e| HttpError::InvalidRequest(format!("{}: {e}", req.url)))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(HttpError::InvalidRequest(format!(
                "{}: only http and https are allowed",
                req.url
            )));
        }
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let port = url.port_or_known_default();
        if !self.plugin.manifest.permissions.allows_host(&host, port) {
            let what = match port {
                Some(p) => format!("{host}:{p}"),
                None => host,
            };
            self.denied = Some(format!(
                "network access to {what} (not in permissions.hosts)"
            ));
            return Err(HttpError::Denied(what));
        }

        let method = match req.method {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        };
        let invalid = |e: &dyn std::fmt::Display| HttpError::InvalidRequest(e.to_string());
        let mut builder = ureq::http::Request::builder()
            .method(method)
            .uri(url.as_str());
        for (name, value) in &req.headers {
            builder = builder.header(name, value);
        }
        let agent = &self.plugin.http;
        let sent = match req.body {
            Some(body) => agent.run(builder.body(body).map_err(|e| invalid(&e))?),
            None => agent.run(builder.body(()).map_err(|e| invalid(&e))?),
        };
        let mut response = sent.map_err(|e| HttpError::Transport(e.to_string()))?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(MAX_RESPONSE)
            .read_to_end(&mut body)
            .map_err(|e| HttpError::Transport(e.to_string()))?;
        Ok(Response {
            status,
            headers,
            body,
        })
    }
}

/// The client every plugin shares: no redirects (a redirect could leave the allowlist), no
/// proxy from the environment, and a bounded time per request.
pub(crate) fn http_agent(timeout: std::time::Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .proxy(None)
        .timeout_global(Some(timeout))
        .build()
        .into()
}
