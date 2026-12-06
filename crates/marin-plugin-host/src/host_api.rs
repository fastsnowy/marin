//! Host services exposed to JS plugins: `marin.{log, storage, http, ws, ipc, guide, ui,
//! clipboard, player}`. Every side-effect function checks the manifest's `[permissions]` and
//! refuses to run while a processor's `accepts`/`process` is on the stack.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};

use crate::Limits;
use crate::ipc::IpcPool;
use crate::manifest::Manifest;
use crate::types::{
    GuideEntry, GuideSnapshot, HostEffect, HttpError, IpcError, LogEntry, LogLevel, NotifyLevel,
    NowNext, PlayerCommand, Request, Response, ServiceInfo, StorageError, WsError, WsMessage,
};
use crate::ws::WsPool;

/// Largest stored value, and largest log line kept.
const MAX_VALUE: usize = 1 << 20;
const MAX_LOG: usize = 4096;
/// Log lines kept per plugin.
pub(crate) const MAX_LOG_ENTRIES: usize = 200;
/// Largest HTTP response body handed to the plugin.
const MAX_RESPONSE: u64 = 16 << 20;
/// Longest `timeoutMs` a plugin may ask for on one blocking call.
const MAX_IO_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest data.json `saveData` writes (4 MiB).
const MAX_DATA: usize = 4 << 20;
/// Effects waiting for the app; more are refused until it drains them.
const MAX_PENDING_EFFECTS: usize = 256;
const MAX_CLIPBOARD: usize = 1 << 20;
const MAX_NOTIFY: usize = 1024;
const MAX_SAVE_FILE: usize = 16 << 20;

/// What every plugin shares: limits, the HTTP client, the guide copy and the effect queue.
pub(crate) struct Shared {
    pub(crate) app_version: semver::Version,
    pub(crate) limits: Limits,
    pub(crate) http: ureq::Agent,
    pub(crate) ipc_overrides: BTreeMap<String, PathBuf>,
    pub(crate) guide: RwLock<GuideSnapshot>,
    pub(crate) effects: Mutex<VecDeque<HostEffect>>,
    /// Prepared module sources of every plugin.
    pub(crate) sources: Arc<crate::loader::SourceCache>,
    /// Threads running plugins' blocking I/O.
    pub(crate) io: crate::io::IoPool,
    /// Wakes the timer thread.
    pub(crate) signal: Arc<crate::event_loop::Signal>,
    /// Bumped whenever any plugin's registrations change.
    pub(crate) generation: std::sync::atomic::AtomicU64,
}

/// What host functions need to know about the calling plugin. Outlives its JS instances.
pub(crate) struct PluginInfo {
    pub(crate) manifest: Manifest,
    /// `<data dir>/<plugin id>`.
    pub(crate) data_dir: PathBuf,
    pub(crate) shared: Arc<Shared>,
    pub(crate) logs: Mutex<VecDeque<LogEntry>>,
    /// When the plugin next has timer or request work between calls.
    pub(crate) wake: Arc<crate::event_loop::Wake>,
    /// What the running instance registered; empty while none runs.
    pub(crate) registry: RwLock<Registry>,
}

/// The extensions and event subscriptions of a running instance.
#[derive(Default)]
pub(crate) struct Registry {
    pub(crate) items: Vec<crate::manifest::Extension>,
    pub(crate) events: std::collections::BTreeSet<crate::types::HookEventKind>,
}

impl PluginInfo {
    pub(crate) fn new(manifest: Manifest, data_dir: PathBuf, shared: Arc<Shared>) -> Self {
        PluginInfo {
            manifest,
            data_dir,
            shared,
            logs: Mutex::new(VecDeque::new()),
            wake: Default::default(),
            registry: Default::default(),
        }
    }

    /// Changes the registry and bumps the host's generation.
    pub(crate) fn edit_registry(&self, f: impl FnOnce(&mut Registry)) {
        f(&mut self
            .registry
            .write()
            .unwrap_or_else(PoisonError::into_inner));
        self.shared
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn registered(&self, world: crate::manifest::World, id: &str) -> bool {
        self.registry
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .iter()
            .any(|e| e.world == world && e.id.as_str() == id)
    }

    pub(crate) fn subscribed(&self, kind: crate::types::HookEventKind) -> bool {
        self.registry
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .events
            .contains(&kind)
    }

    /// Adds a line to the plugin's ring buffer and to stderr.
    pub(crate) fn log(&self, level: LogLevel, mut message: String) {
        if message.len() > MAX_LOG {
            let end = message.floor_char_boundary(MAX_LOG);
            message.truncate(end);
        }
        eprintln!("plugin {} {}: {message}", self.manifest.id, level.as_str());
        let mut logs = self.logs.lock().unwrap_or_else(PoisonError::into_inner);
        if logs.len() >= MAX_LOG_ENTRIES {
            logs.pop_front();
        }
        logs.push_back(LogEntry {
            timestamp_ms: unix_ms(),
            level,
            message,
        });
    }
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Per-instance mutable state shared with JS host callbacks.
pub(crate) struct HostState {
    pub(crate) plugin: Arc<PluginInfo>,
    /// What the plugin last tried and was refused during the current call.
    pub(crate) denied: Option<String>,
    /// False while a processor runs: side-effect APIs then refuse.
    pub(crate) allow_side_effects: bool,
    /// When the current call must end; blocking I/O never waits past it.
    pub(crate) deadline: Option<Instant>,
    pub(crate) ipc: IpcPool,
    pub(crate) ws: WsPool,
}

impl HostState {
    pub(crate) fn new(plugin: Arc<PluginInfo>) -> Self {
        let ipc = IpcPool::new(plugin.shared.ipc_overrides.clone());
        let ws = WsPool::new(plugin.manifest.permissions.hosts.clone());
        Self {
            plugin,
            denied: None,
            allow_side_effects: true,
            deadline: None,
            ipc,
            ws,
        }
    }

    pub(crate) fn log(&self, level: LogLevel, message: String) {
        self.plugin.log(level, message);
    }

    /// Refuses `api` while a processor runs or when `allowed` (the permission) is off. The
    /// refusal is remembered so the call fails as [`crate::CallError::Denied`].
    pub(crate) fn gate(
        &mut self,
        allowed: bool,
        api: &str,
        permission: &str,
    ) -> Result<(), String> {
        let why = if !self.allow_side_effects {
            format!("{api} is not available while a processor runs")
        } else if !allowed {
            format!("{api} (permissions.{permission} is not set)")
        } else {
            return Ok(());
        };
        self.denied = Some(why.clone());
        Err(format!("permission denied: {why}"))
    }

    /// `requested` (or `default`), capped at [`MAX_IO_TIMEOUT`] and the call's deadline.
    pub(crate) fn io_timeout(&self, requested: Option<Duration>, default: Duration) -> Duration {
        let mut t = requested.unwrap_or(default).min(MAX_IO_TIMEOUT);
        if let Some(deadline) = self.deadline {
            t = t.min(deadline.saturating_duration_since(Instant::now()));
        }
        t.max(Duration::from_millis(1))
    }

    fn permissions(&self) -> &crate::Permissions {
        &self.plugin.manifest.permissions
    }

    // ---- data.json ----

    pub(crate) fn load_data(&mut self) -> Result<Option<String>, String> {
        self.gate(true, "loadData", "")?;
        match std::fs::read_to_string(self.plugin.data_dir.join("data.json")) {
            Ok(t) => Ok(Some(t)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("loadData: {e}")),
        }
    }

    pub(crate) fn save_data(&mut self, text: &str) -> Result<(), String> {
        self.gate(true, "saveData", "")?;
        if text.len() > MAX_DATA {
            return Err(format!(
                "saveData: the data is {} bytes, the limit is {MAX_DATA}",
                text.len()
            ));
        }
        let dir = &self.plugin.data_dir;
        let io = |e: std::io::Error| format!("saveData: {e}");
        std::fs::create_dir_all(dir).map_err(io)?;
        let tmp = dir.join("data.json.tmp~");
        std::fs::write(&tmp, text).map_err(io)?;
        std::fs::rename(&tmp, dir.join("data.json")).map_err(io)
    }

    // ---- storage ----

    fn storage_dir(&mut self) -> Result<PathBuf, StorageError> {
        let allowed = self.permissions().storage;
        self.gate(allowed, "marin.storage", "storage")
            .map_err(|_| StorageError::Denied)?;
        Ok(self.plugin.data_dir.join("storage"))
    }

    fn storage_path(&mut self, key: &str) -> Result<PathBuf, StorageError> {
        let dir = self.storage_dir()?;
        if !valid_key(key) {
            return Err(StorageError::Invalid(format!(
                "key {key:?} must be 1-128 of A-Z a-z 0-9 . _ - and not start with ."
            )));
        }
        Ok(dir.join(key))
    }

    pub(crate) fn storage_get(&mut self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        let path = self.storage_path(key)?;
        match std::fs::read(path) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StorageError::Io(e.to_string())),
        }
    }

    pub(crate) fn storage_set(&mut self, key: &str, value: &[u8]) -> Result<(), StorageError> {
        let path = self.storage_path(key)?;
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
        std::fs::write(&tmp, value).map_err(io)?;
        std::fs::rename(&tmp, &path).map_err(io)
    }

    /// Whether the key existed.
    pub(crate) fn storage_delete(&mut self, key: &str) -> Result<bool, StorageError> {
        let path = self.storage_path(key)?;
        match std::fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(StorageError::Io(e.to_string())),
        }
    }

    /// Stored keys starting with `prefix`, sorted.
    pub(crate) fn storage_list(&mut self, prefix: &str) -> Result<Vec<String>, StorageError> {
        let dir = self.storage_dir()?;
        let entries = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(StorageError::Io(e.to_string())),
        };
        let mut keys: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|k| valid_key(k) && k.starts_with(prefix))
            .collect();
        keys.sort();
        Ok(keys)
    }

    /// Removes every stored key; returns how many there were.
    pub(crate) fn storage_clear(&mut self) -> Result<usize, StorageError> {
        let keys = self.storage_list("")?;
        for key in &keys {
            self.storage_delete(key)?;
        }
        Ok(keys.len())
    }

    // ---- http ----

    /// Checks that `req` may be sent: http(s), a host in `permissions.hosts`, no `Host` header,
    /// and not inside a processor. Returns the timeout to send it with.
    pub(crate) fn http_check(&mut self, req: &Request) -> Result<Duration, HttpError> {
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
        let what = match port {
            Some(p) => format!("{host}:{p}"),
            None => host.clone(),
        };
        if !self.allow_side_effects {
            let _ = self.gate(false, "fetch", "hosts");
            return Err(HttpError::Denied(what));
        }
        if !self.permissions().allows_host(&host, port) {
            self.denied = Some(format!(
                "network access to {what} (not in permissions.hosts)"
            ));
            return Err(HttpError::Denied(what));
        }
        // The Host header must name the host the allowlist checked.
        if req
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("host"))
        {
            return Err(HttpError::InvalidRequest(
                "the host header is set from the URL".into(),
            ));
        }
        Ok(req
            .timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(self.plugin.shared.limits.http_timeout)
            .clamp(Duration::from_millis(1), MAX_IO_TIMEOUT))
    }

    /// Checks and sends `req`, blocking until the response arrives.
    #[cfg(test)]
    pub(crate) fn http_request(&mut self, req: Request) -> Result<Response, HttpError> {
        let timeout = self.http_check(&req)?;
        http_perform(&self.plugin.shared.http, req, timeout)
    }

    // ---- websocket ----

    pub(crate) fn ws_connect(
        &mut self,
        url: &str,
        headers: Vec<(String, String)>,
        timeout: Option<Duration>,
    ) -> Result<u32, WsError> {
        if !self.allow_side_effects {
            let _ = self.gate(false, "marin.ws", "hosts");
            return Err(WsError::Denied(url.to_string()));
        }
        let timeout = self.io_timeout(timeout, self.plugin.shared.limits.http_timeout);
        match self.ws.connect(url, &headers, timeout) {
            Err(WsError::Denied(what)) => {
                self.denied = Some(format!(
                    "network access to {what} (not in permissions.hosts)"
                ));
                Err(WsError::Denied(what))
            }
            other => other,
        }
    }

    fn ws_gate(&mut self) -> Result<(), WsError> {
        self.gate(true, "marin.ws", "hosts")
            .map_err(WsError::Denied)
    }

    pub(crate) fn ws_send(&mut self, handle: u32, data: WsMessage) -> Result<(), WsError> {
        self.ws_gate()?;
        match data {
            WsMessage::Text(t) => self.ws.send_text(handle, &t),
            WsMessage::Binary(b) => self.ws.send_binary(handle, &b),
            WsMessage::Closed { .. } => Err(WsError::Invalid("cannot send a close".into())),
        }
    }

    pub(crate) fn ws_recv(
        &mut self,
        handle: u32,
        timeout: Option<Duration>,
    ) -> Result<Option<WsMessage>, WsError> {
        self.ws_gate()?;
        let timeout = self.io_timeout(timeout, Duration::ZERO);
        self.ws.recv(handle, timeout)
    }

    pub(crate) fn ws_close(&mut self, handle: u32) -> Result<bool, WsError> {
        self.ws_gate()?;
        Ok(self.ws.close(handle))
    }

    pub(crate) fn ws_is_open(&mut self, handle: u32) -> Result<bool, WsError> {
        self.ws_gate()?;
        Ok(self.ws.is_open(handle))
    }

    // ---- ipc ----

    pub(crate) fn ipc_connect(
        &mut self,
        target: &str,
        timeout: Option<Duration>,
    ) -> Result<u32, IpcError> {
        if !self.allow_side_effects {
            let _ = self.gate(false, "marin.ipc", "ipc");
            return Err(IpcError::Denied(target.to_string()));
        }
        if !self.permissions().allows_ipc(target) {
            self.denied = Some(format!("ipc access to {target} (not in permissions.ipc)"));
            return Err(IpcError::Denied(target.to_string()));
        }
        let timeout = self.io_timeout(timeout, Duration::from_secs(2));
        self.ipc.connect(target, timeout)
    }

    fn ipc_gate(&mut self) -> Result<(), IpcError> {
        self.gate(true, "marin.ipc", "ipc")
            .map_err(IpcError::Denied)
    }

    pub(crate) fn ipc_write(&mut self, handle: u32, data: &[u8]) -> Result<usize, IpcError> {
        self.ipc_gate()?;
        self.ipc.write(handle, data)
    }

    pub(crate) fn ipc_read(
        &mut self,
        handle: u32,
        max_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<Option<Vec<u8>>, IpcError> {
        self.ipc_gate()?;
        let timeout = self.io_timeout(timeout, Duration::ZERO);
        self.ipc.read(handle, max_bytes, timeout)
    }

    pub(crate) fn ipc_close(&mut self, handle: u32) -> Result<bool, IpcError> {
        self.ipc_gate()?;
        Ok(self.ipc.close(handle))
    }

    pub(crate) fn ipc_is_open(&mut self, handle: u32) -> Result<bool, IpcError> {
        self.ipc_gate()?;
        Ok(self.ipc.is_open(handle))
    }

    /// Closes every socket, pipe and WebSocket this instance opened.
    pub(crate) fn close_all(&mut self) {
        self.ipc.close_all();
        self.ws.close_all();
    }

    // ---- guide ----

    fn guide(&mut self) -> Result<std::sync::RwLockReadGuard<'_, GuideSnapshot>, String> {
        let allowed = self.permissions().program;
        self.gate(allowed, "marin.guide", "program")?;
        Ok(self
            .plugin
            .shared
            .guide
            .read()
            .unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn guide_services(&mut self) -> Result<Vec<ServiceInfo>, String> {
        Ok(self.guide()?.services().to_vec())
    }

    pub(crate) fn guide_now_next(&mut self) -> Result<Vec<NowNext>, String> {
        let now = unix_ms() as i64;
        Ok(self.guide()?.now_next(now))
    }

    pub(crate) fn guide_programs(
        &mut self,
        service_item_id: u64,
        limit: usize,
    ) -> Result<Vec<GuideEntry>, String> {
        let now = unix_ms() as i64;
        Ok(self.guide()?.programs(service_item_id, now, limit))
    }

    pub(crate) fn guide_search(
        &mut self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<GuideEntry>, String> {
        Ok(self.guide()?.search(query, limit))
    }

    // ---- effects ----

    fn push_effect(&mut self, effect: HostEffect) -> Result<(), String> {
        let mut queue = self
            .plugin
            .shared
            .effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if queue.len() >= MAX_PENDING_EFFECTS {
            return Err("too many requests are waiting for the app; try again later".into());
        }
        queue.push_back(effect);
        Ok(())
    }

    pub(crate) fn notify(&mut self, level: NotifyLevel, mut message: String) -> Result<(), String> {
        let allowed = self.permissions().notify;
        self.gate(allowed, "marin.ui.notify", "notify")?;
        if message.len() > MAX_NOTIFY {
            let end = message.floor_char_boundary(MAX_NOTIFY);
            message.truncate(end);
        }
        let plugin = self.plugin.manifest.id.clone();
        self.push_effect(HostEffect::Notify {
            plugin,
            level,
            message,
        })
    }

    pub(crate) fn copy_text(&mut self, text: String) -> Result<(), String> {
        let allowed = self.permissions().clipboard;
        self.gate(allowed, "marin.clipboard", "clipboard")?;
        if text.len() > MAX_CLIPBOARD {
            return Err(format!(
                "clipboard text is {} bytes, the limit is {MAX_CLIPBOARD}",
                text.len()
            ));
        }
        let plugin = self.plugin.manifest.id.clone();
        self.push_effect(HostEffect::CopyText { plugin, text })
    }

    pub(crate) fn save_file(
        &mut self,
        suggested_name: String,
        content: Vec<u8>,
        mime: Option<String>,
    ) -> Result<(), String> {
        let allowed = self.permissions().export;
        self.gate(allowed, "marin.ui.saveFile", "export")?;
        let name = suggested_name.trim();
        let ok = !name.is_empty()
            && name.len() <= 255
            && name != "."
            && name != ".."
            && !name.chars().any(|c| c.is_control() || "/\\:".contains(c));
        if !ok {
            return Err(format!(
                "suggestedName {suggested_name:?} must be a plain file name"
            ));
        }
        if content.len() > MAX_SAVE_FILE {
            return Err(format!(
                "file is {} bytes, the limit is {MAX_SAVE_FILE}",
                content.len()
            ));
        }
        let plugin = self.plugin.manifest.id.clone();
        self.push_effect(HostEffect::SaveFile {
            plugin,
            suggested_name: name.to_string(),
            content,
            mime,
        })
    }

    pub(crate) fn player(&mut self, command: PlayerCommand) -> Result<(), String> {
        let allowed = self.permissions().control;
        self.gate(allowed, "marin.player", "control")?;
        if let PlayerCommand::OpenUrl(u) = &command {
            let ok = url::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https"));
            if !ok {
                return Err(format!("openUrl: {u:?} is not an http or https URL"));
            }
        }
        let plugin = self.plugin.manifest.id.clone();
        self.push_effect(HostEffect::Player { plugin, command })
    }
}

fn valid_key(key: &str) -> bool {
    (1..=128).contains(&key.len())
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && !key.starts_with('.')
}

/// The client every plugin shares: no redirects (a redirect could leave the allowlist), no
/// proxy from the environment, and a bounded time per request.
pub(crate) fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .proxy(None)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

/// Sends a request [`HostState::http_check`] allowed, reading at most [`MAX_RESPONSE`] bytes.
pub(crate) fn http_perform(
    agent: &ureq::Agent,
    req: Request,
    timeout: Duration,
) -> Result<Response, HttpError> {
    let invalid = |e: &dyn std::fmt::Display| HttpError::InvalidRequest(e.to_string());
    let mut builder = ureq::http::Request::builder()
        .method(req.method.as_str())
        .uri(req.url.as_str());
    for (name, value) in &req.headers {
        builder = builder.header(name, value);
    }
    let sent = match req.body {
        Some(body) => {
            let r = builder.body(body).map_err(|e| invalid(&e))?;
            agent.run(
                agent
                    .configure_request(r)
                    .timeout_global(Some(timeout))
                    .build(),
            )
        }
        None => {
            let r = builder.body(()).map_err(|e| invalid(&e))?;
            agent.run(
                agent
                    .configure_request(r)
                    .timeout_global(Some(timeout))
                    .build(),
            )
        }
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

#[cfg(test)]
pub(crate) fn test_shared() -> Arc<Shared> {
    let limits = Limits::default();
    Arc::new(Shared {
        app_version: semver::Version::new(0, 1, 0),
        limits,
        http: http_agent(Duration::from_secs(1)),
        ipc_overrides: BTreeMap::new(),
        guide: RwLock::new(GuideSnapshot::default()),
        effects: Mutex::new(VecDeque::new()),
        sources: Default::default(),
        io: Default::default(),
        signal: Default::default(),
        generation: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Method;

    fn state(test: &str, permissions: &str) -> HostState {
        let dir =
            std::env::temp_dir().join(format!("marin-host-api-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // `permissions` are more JSON members after `"program": true`.
        let text = format!(
            r#"{{"id": "dev.example.t", "name": "T", "version": "0.1.0", "minAppVersion": "0.1.0",
                "main": "t.js", "permissions": {{"program": true{permissions}}}}}"#
        );
        let manifest = crate::manifest::parse(&text, &dir, &semver::Version::new(0, 1, 0)).unwrap();
        HostState::new(Arc::new(PluginInfo::new(manifest, dir, test_shared())))
    }

    #[test]
    fn storage_is_denied_without_the_permission() {
        let mut s = state("storage-denied", "");
        assert_eq!(s.storage_set("k", b"v"), Err(StorageError::Denied));
        assert_eq!(s.storage_get("k"), Err(StorageError::Denied));
        assert!(s.denied.is_some());
        assert!(!s.plugin.data_dir.exists(), "nothing was written");
    }

    #[test]
    fn storage_round_trips_lists_deletes_and_checks_keys_and_sizes() {
        let mut s = state("storage-ok", r#", "storage": true"#);
        assert_eq!(s.storage_get("count"), Ok(None));
        assert_eq!(s.storage_list(""), Ok(vec![]));
        assert_eq!(s.storage_set("count", b"3"), Ok(()));
        assert_eq!(s.storage_set("cache-a", b"1"), Ok(()));
        assert_eq!(s.storage_get("count"), Ok(Some(b"3".to_vec())));
        assert_eq!(s.storage_list("cache-"), Ok(vec!["cache-a".to_string()]));
        assert_eq!(s.storage_delete("count"), Ok(true));
        assert_eq!(s.storage_delete("count"), Ok(false));
        assert_eq!(s.storage_clear(), Ok(1));
        assert_eq!(s.storage_list(""), Ok(vec![]));
        for bad in ["", "../escape", ".hidden", "a/b"] {
            assert!(
                matches!(s.storage_set(bad, &[]), Err(StorageError::Invalid(_))),
                "{bad:?}"
            );
        }
        let big = vec![0; MAX_VALUE + 1];
        assert!(matches!(
            s.storage_set("big", &big),
            Err(StorageError::Invalid(_))
        ));
    }

    #[test]
    fn side_effects_are_refused_while_a_processor_runs() {
        let mut s = state("no-side-effects", r#", "storage": true, "notify": true"#);
        s.allow_side_effects = false;
        assert_eq!(s.storage_get("k"), Err(StorageError::Denied));
        assert!(s.denied.take().unwrap().contains("while a processor runs"));
        assert!(s.notify(NotifyLevel::Info, "x".into()).is_err());
        assert!(s.plugin.shared.effects.lock().unwrap().is_empty());
    }

    #[test]
    fn logs_keep_the_newest_entries() {
        let s = state("logs", "");
        for i in 0..(MAX_LOG_ENTRIES + 5) {
            s.log(LogLevel::Info, format!("line {i}"));
        }
        let logs = s.plugin.logs.lock().unwrap();
        assert_eq!(logs.len(), MAX_LOG_ENTRIES);
        assert_eq!(logs.front().unwrap().message, "line 5");
    }

    #[test]
    fn http_to_an_unlisted_host_or_scheme_never_leaves_the_host() {
        let mut s = state("http", r#", "hosts": ["127.0.0.1:9"]"#);
        let req = |url: &str| Request {
            method: Method::Get,
            url: url.into(),
            headers: vec![],
            body: None,
            timeout_ms: None,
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
