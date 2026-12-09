//! Loading plugins and running their engines.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nsh_core::JsonValue;
use nsh_core::access::Capabilities;
use nsh_core::element::EngineContext;
use nsh_engine::{AppError, Bundle, Engine, EngineConfig, HostChannel, Limits, MountSink};
use nsh_core::MountBatch;
use tokio::sync::oneshot;

use crate::bridge::{Bridge, Outgoing, Shared, ToPlugin};
use crate::host_module::{Bound, PlayerState, offer};
use crate::manifest::{Manifest, Surface};

/// A plugin read from its built directory: its manifest and bundles.
pub struct Plugin {
    pub manifest: Manifest,
    dir: PathBuf,
    shared: Arc<Shared>,
    bridges: Mutex<Vec<Arc<Bridge>>>,
    out_tx: Sender<Outgoing>,
    out_rx: Mutex<Receiver<Outgoing>>,
    errors: Arc<Mutex<Vec<String>>>,
    /// What the user allows this plugin at most; `None`: what it declares.
    pub granted: Option<Capabilities>,
    pub limits: Limits,
}

impl Plugin {
    /// Reads `dir/plugin.json` and the bundles `marin-plugin-next build` wrote next to it.
    pub fn open(dir: &Path) -> Result<Plugin, String> {
        let manifest = Manifest::read(&dir.join("plugin.json"))?;
        let (out_tx, out_rx) = channel();
        Ok(Plugin {
            manifest,
            dir: dir.to_path_buf(),
            shared: Arc::default(),
            bridges: Mutex::default(),
            out_tx,
            out_rx: Mutex::new(out_rx),
            errors: Arc::default(),
            granted: None,
            limits: Limits::default(),
        })
    }

    /// Verifies the package `bytes` against `trust`, unpacks it under `dir/<id>/<sha256>` and opens
    /// it. Its capabilities are the ones the signed header declares.
    pub fn open_package(bytes: &[u8], trust: &nsh_package::TrustStore, dir: &Path) -> Result<Plugin, String> {
        let package = trust.verify(bytes, nsh_engine::BYTECODE_VERSION).map_err(|e| e.to_string())?;
        let root = dir.join(&package.app.id).join(&package.sha256);
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        for (path, data) in &package.assets {
            std::fs::write(root.join(path), data).map_err(|e| format!("{path}: {e}"))?;
        }
        std::fs::write(root.join(Surface::Main.file_name()), &package.source).map_err(|e| e.to_string())?;
        let mut plugin = Plugin::open(&root)?;
        if plugin.manifest.id != package.app.id {
            return Err(format!("plugin.json names {}, the package {}", plugin.manifest.id, package.app.id));
        }
        plugin.manifest.capabilities = package.capabilities.clone();
        Ok(plugin)
    }

    /// The bundle of `surface` with the plugin's declared capabilities and the user's grant.
    pub fn bundle(&self, surface: Surface) -> Result<Bundle, String> {
        let path = self.dir.join(surface.file_name());
        let code = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let capabilities = self.manifest.capabilities.as_ref().map(|c| c.to_string());
        let mut bundle = Bundle::source(code).with_capabilities_json(capabilities.as_deref())?.with_app_id(Some(&self.manifest.id));
        bundle.policy.granted = self.granted.clone();
        Ok(bundle)
    }

    fn bridge(&self) -> Arc<Bridge> {
        let bridge = Bridge::new(self.manifest.id.clone(), self.shared.clone(), self.out_tx.clone());
        self.bridges.lock().unwrap().push(bridge.clone());
        bridge
    }

    /// Starts the plugin's logic (`main`) on an engine with no window.
    pub fn start_headless(&self) -> Result<Engine, String> {
        let bridge = self.bridge();
        let config = EngineConfig {
            ui_sets: crate::ui_sets(),
            limits: self.limits,
            network: Some(nsh_engine::net::network()),
            context: EngineContext::default().with(Bound(bridge)),
            ..EngineConfig::new(self.bundle(Surface::Main)?)
        };
        let sink = Sink { plugin: self.manifest.id.clone(), errors: self.errors.clone() };
        Engine::start(config, || nsh_core::ApproxTextEngine, sink).map_err(|e| e.to_string())
    }

    /// A channel for a view of the plugin: its engine binds to the plugin when the view's code calls
    /// `Marin.attach(host.params.marin)`.
    pub fn view_channel(&self) -> HostChannel {
        let token = format!("{}#{}", self.manifest.id, unique());
        offer(token.clone(), self.bridge());
        let host = HostChannel::new();
        let mut params = serde_json::Map::new();
        params.insert("marin".into(), JsonValue::String(token));
        host.set_params(params);
        host
    }

    /// Updates what `Marin.player()` returns and emits `player` to every engine.
    pub fn set_player(&self, state: PlayerState) {
        let data = serde_json::to_value(&state).unwrap_or_default();
        *self.shared.player.lock().unwrap() = state;
        self.emit("player", data);
    }

    /// Updates what `Marin.program()` returns.
    pub fn set_program(&self, program: Option<JsonValue>) {
        *self.shared.program.lock().unwrap() = program;
    }

    /// Emits `name` with `data` to every engine's listeners.
    pub fn emit(&self, name: &str, data: JsonValue) {
        self.bridges.lock().unwrap().retain(|b| b.send(ToPlugin::Event { name: name.into(), data: data.clone() }));
    }

    fn first_bridge(&self) -> Result<Arc<Bridge>, String> {
        self.bridges.lock().unwrap().first().cloned().ok_or_else(|| "the plugin is not running".into())
    }

    /// Asks the plugin's enricher for metadata about `program`.
    pub fn enrich(&self, program: JsonValue, timeout: Duration) -> Result<JsonValue, String> {
        let (reply, rx) = oneshot::channel();
        self.first_bridge()?.send(ToPlugin::Enrich { program, reply });
        wait(rx, timeout)
    }

    /// Runs the plugin's frame processor on a yuv420p frame.
    pub fn process_frame(&self, data: Vec<u8>, width: u32, height: u32, timeout: Duration) -> Result<Vec<u8>, String> {
        let (reply, rx) = oneshot::channel();
        self.first_bridge()?.send(ToPlugin::Frame { data, width, height, reply });
        wait(rx, timeout)
    }

    /// What the plugin asked of the player since the last call.
    pub fn take_outgoing(&self) -> Vec<Outgoing> {
        self.out_rx.lock().unwrap().try_iter().collect()
    }

    /// Errors its engines reported.
    pub fn errors(&self) -> Vec<String> {
        self.errors.lock().unwrap().clone()
    }
}

fn wait<T>(mut rx: oneshot::Receiver<Result<T, String>>, timeout: Duration) -> Result<T, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match rx.try_recv() {
            Ok(result) => return result,
            Err(oneshot::error::TryRecvError::Closed) => return Err("the plugin dropped the call".into()),
            Err(oneshot::error::TryRecvError::Empty) if std::time::Instant::now() >= deadline => {
                return Err(format!("the plugin did not answer within {timeout:?}"));
            }
            Err(oneshot::error::TryRecvError::Empty) => std::thread::sleep(Duration::from_micros(200)),
        }
    }
}

fn unique() -> u128 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    let a = h.finish();
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(a);
    (u128::from(a) << 64) | u128::from(h.finish())
}

struct Sink {
    plugin: String,
    errors: Arc<Mutex<Vec<String>>>,
}

impl MountSink for Sink {
    fn submit(&self, _batch: MountBatch) {}

    fn report(&self, error: &AppError) {
        log::warn!("plugin {}: {error}", self.plugin);
        self.errors.lock().unwrap().push(error.to_string());
    }
}
