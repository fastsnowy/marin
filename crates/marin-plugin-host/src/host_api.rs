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
            // The Host header must name the host the allowlist checked.
            if name.eq_ignore_ascii_case("host") {
                return Err(HttpError::InvalidRequest(
                    "the host header is set from the URL".into(),
                ));
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::PluginInfo;

    fn state(test: &str, permissions: &str) -> State {
        let dir =
            std::env::temp_dir().join(format!("marin-host-api-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let text = format!(
            r#"id = "dev.example.t"
            name = "T"
            version = "0.1.0"
            app_min_version = "0.1.0"
            wasm = "t.wasm"
            world = "enricher"
            [[extension]]
            id = "e"
            label = "E"
            [permissions]
            program = true
            {permissions}"#
        );
        let manifest = crate::manifest::parse(&text, &dir, &semver::Version::new(0, 1, 0)).unwrap();
        State::for_test(PluginInfo {
            manifest,
            data_dir: dir,
            http: http_agent(std::time::Duration::from_secs(1)),
        })
    }

    #[test]
    fn storage_is_denied_without_the_permission() {
        let mut s = state("storage-denied", "");
        assert_eq!(
            s.storage_set("k".into(), b"v".to_vec()),
            Err(StorageError::Denied)
        );
        assert_eq!(s.storage_get("k".into()), Err(StorageError::Denied));
        assert!(s.denied.is_some());
        assert!(!s.plugin.data_dir.exists(), "nothing was written");
    }

    #[test]
    fn storage_round_trips_and_checks_keys_and_sizes() {
        let mut s = state("storage-ok", "storage = true");
        assert_eq!(s.storage_get("count".into()), Ok(None));
        assert_eq!(s.storage_set("count".into(), b"3".to_vec()), Ok(()));
        assert_eq!(s.storage_get("count".into()), Ok(Some(b"3".to_vec())));
        for bad in ["", "../escape", ".hidden", "a/b"] {
            assert!(
                matches!(
                    s.storage_set(bad.into(), vec![]),
                    Err(StorageError::Invalid(_))
                ),
                "{bad:?}"
            );
        }
        let big = vec![0; MAX_VALUE + 1];
        assert!(matches!(
            s.storage_set("big".into(), big),
            Err(StorageError::Invalid(_))
        ));
    }

    #[test]
    fn http_to_an_unlisted_host_or_scheme_never_leaves_the_host() {
        let mut s = state("http", r#"hosts = ["127.0.0.1:9"]"#);
        let req = |url: &str| Request {
            method: Method::Get,
            url: url.into(),
            headers: vec![],
            body: None,
        };
        assert!(matches!(
            s.http_request(req("http://127.0.0.2:9/")),
            Err(HttpError::Denied(h)) if h == "127.0.0.2:9"
        ));
        assert!(matches!(
            s.http_request(req("http://127.0.0.1:10/")),
            Err(HttpError::Denied(_))
        ));
        assert!(matches!(
            s.http_request(req("ftp://127.0.0.1:9/x")),
            Err(HttpError::InvalidRequest(_))
        ));
        let mut spoofed = req("http://127.0.0.1:9/");
        spoofed.headers.push(("Host".into(), "evil.example".into()));
        assert!(matches!(
            s.http_request(spoofed),
            Err(HttpError::InvalidRequest(_))
        ));
    }
}
