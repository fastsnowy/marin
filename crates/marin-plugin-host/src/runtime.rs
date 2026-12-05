//! The wasmtime side: one engine, one store per live plugin instance, limits on every call,
//! and trap isolation (a trapped instance is dropped and rebuilt on the next call).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store, Trap};
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::manifest::{ExtensionId, Manifest, World};
use crate::wit::types::{Capture, Enrichment, Frame, PixelFormat, ProgramInfo};
use crate::wit::{enricher, processor, sink};
use crate::{CallError, Limits};

/// The epoch ticker's period, so deadlines are accurate to about this much.
const TICK: Duration = Duration::from_millis(5);
/// Bytes of a plugin's stderr kept to explain a trap (a Rust panic message lands there).
const STDERR_KEEP: usize = 16 * 1024;

pub(crate) struct Runtime {
    engine: Engine,
    /// WASI only: a processor that imports `marin:plugin/host` fails to instantiate.
    processor_linker: Linker<State>,
    /// WASI plus `marin:plugin/host`.
    host_linker: Linker<State>,
    pub(crate) limits: Limits,
    /// The epoch thread runs while this is alive.
    _ticker: Arc<()>,
}

impl Runtime {
    pub(crate) fn new(limits: Limits) -> wasmtime::Result<Arc<Self>> {
        let mut config = Config::new();
        config.epoch_interruption(true);
        let engine = Engine::new(&config)?;
        let mut processor_linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut processor_linker)?;
        let mut host_linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut host_linker)?;
        sink::marin::plugin::host::add_to_linker::<State, HasSelf<State>>(&mut host_linker, |s| s)?;

        let ticker = Arc::new(());
        let alive = Arc::downgrade(&ticker);
        let ticking = engine.clone();
        std::thread::Builder::new()
            .name("marin-plugin-epoch".into())
            .spawn(move || {
                // The epoch follows the clock, not the number of sleeps: a sleep can run long
                // (macOS stretches them under load), and counting sleeps would stretch every
                // deadline by the same factor.
                let start = std::time::Instant::now();
                let mut epoch = 0;
                while alive.strong_count() > 0 {
                    std::thread::sleep(TICK);
                    let due = start.elapsed().as_nanos() / TICK.as_nanos();
                    while epoch < due {
                        ticking.increment_epoch();
                        epoch += 1;
                    }
                }
            })?;
        Ok(Arc::new(Runtime {
            engine,
            processor_linker,
            host_linker,
            limits,
            _ticker: ticker,
        }))
    }
}

fn ticks(budget: Duration) -> u64 {
    (budget.as_nanos() / TICK.as_nanos()).max(1) as u64
}

/// Store data for one instance. Host functions see this as `self`.
pub(crate) struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    stderr: MemoryOutputPipe,
    pub(crate) plugin: Arc<PluginInfo>,
    memory_cap: usize,
    hit_memory_cap: bool,
    /// What the plugin last tried and was refused during the current call.
    pub(crate) denied: Option<String>,
}

/// What host functions need to know about the calling plugin.
pub(crate) struct PluginInfo {
    pub(crate) manifest: Manifest,
    /// `<data dir>/<plugin id>`.
    pub(crate) data_dir: PathBuf,
    pub(crate) http: ureq::Agent,
}

#[cfg(test)]
impl State {
    /// A store's data without a store, for calling host functions directly.
    pub(crate) fn for_test(info: PluginInfo) -> Self {
        let stderr = MemoryOutputPipe::new(STDERR_KEEP);
        State {
            wasi: WasiCtx::builder().build(),
            table: ResourceTable::new(),
            stderr,
            plugin: Arc::new(info),
            memory_cap: 0,
            hit_memory_cap: false,
            denied: None,
        }
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl ResourceLimiter for State {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.hit_memory_cap |= desired > self.memory_cap;
        Ok(desired <= self.memory_cap)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= 100_000)
    }
}

enum Bindings {
    Processor(processor::ProcessorPlugin),
    Sink(sink::SinkPlugin),
    Enricher(enricher::EnricherPlugin),
}

struct Live {
    store: Store<State>,
    bindings: Bindings,
}

struct Slot {
    /// Compiled on first use.
    component: Option<Component>,
    /// Instantiated and configured on first use; dropped after a trap or a settings change.
    live: Option<Live>,
    /// JSON object passed to `configure`.
    settings: String,
}

/// A loaded plugin. Calls into it are serialized; different plugins run independently.
pub(crate) struct Plugin {
    pub(crate) info: Arc<PluginInfo>,
    runtime: Arc<Runtime>,
    slot: Mutex<Slot>,
}

impl Plugin {
    pub(crate) fn new(info: PluginInfo, settings: String, runtime: Arc<Runtime>) -> Self {
        Plugin {
            info: Arc::new(info),
            runtime,
            slot: Mutex::new(Slot {
                component: None,
                live: None,
                settings,
            }),
        }
    }

    pub(crate) fn manifest(&self) -> &Manifest {
        &self.info.manifest
    }

    /// The next call re-instantiates with these settings.
    pub(crate) fn set_settings(&self, settings: String) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        slot.settings = settings;
        slot.live = None;
    }

    /// Compiles and instantiates now instead of on the first call.
    pub(crate) fn warm(&self) -> Result<(), CallError> {
        self.call(self.runtime.limits.call_time, |_, _| Ok(Ok(())))
    }

    pub(crate) fn accepts(&self, ext: &ExtensionId) -> Result<Vec<PixelFormat>, CallError> {
        self.call(self.runtime.limits.call_time, |store, b| match b {
            Bindings::Processor(p) => p
                .marin_plugin_processor()
                .call_accepts(store, ext.as_str())
                .map(Ok),
            _ => Ok(Err(world_mismatch())),
        })
    }

    pub(crate) fn process(&self, ext: &ExtensionId, frame: &Frame) -> Result<Frame, CallError> {
        self.call(self.runtime.limits.call_time, |store, b| match b {
            Bindings::Processor(p) => {
                p.marin_plugin_processor()
                    .call_process(store, ext.as_str(), frame)
            }
            _ => Ok(Err(world_mismatch())),
        })
    }

    pub(crate) fn enrich(
        &self,
        ext: &ExtensionId,
        program: &ProgramInfo,
    ) -> Result<Enrichment, CallError> {
        self.call(self.runtime.limits.call_time, |store, b| match b {
            Bindings::Enricher(e) => {
                e.marin_plugin_enricher()
                    .call_enrich(store, ext.as_str(), program)
            }
            _ => Ok(Err(world_mismatch())),
        })
    }

    pub(crate) fn send(&self, ext: &ExtensionId, capture: &Capture) -> Result<(), CallError> {
        self.call(self.runtime.limits.sink_time, |store, b| match b {
            Bindings::Sink(s) => s
                .marin_plugin_sink()
                .call_send(store, ext.as_str(), capture),
            _ => Ok(Err(world_mismatch())),
        })
    }

    /// Runs `f` against the live instance with a fresh deadline. A trap drops the instance, so
    /// the next call starts from a clean one.
    fn call<R>(
        &self,
        budget: Duration,
        f: impl FnOnce(&mut Store<State>, &Bindings) -> wasmtime::Result<Result<R, String>>,
    ) -> Result<R, CallError> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.live.is_none() {
            let live = self.instantiate(&mut slot)?;
            slot.live = Some(live);
        }
        let Live { store, bindings } = slot.live.as_mut().expect("instantiated above");
        let state = store.data_mut();
        state.denied = None;
        state.hit_memory_cap = false;
        store.set_epoch_deadline(ticks(budget));
        match f(store, bindings) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(message)) => Err(match store.data_mut().denied.take() {
                Some(what) => CallError::Denied(what),
                None => CallError::Plugin(message),
            }),
            Err(trap) => {
                let error = classify(&trap, store.data());
                slot.live = None;
                Err(error)
            }
        }
    }

    fn instantiate(&self, slot: &mut Slot) -> Result<Live, CallError> {
        let rt = &self.runtime;
        let manifest = &self.info.manifest;
        let component = match &slot.component {
            Some(c) => c.clone(),
            None => {
                let c = Component::from_file(&rt.engine, &manifest.wasm)
                    .map_err(|e| CallError::Load(format!("{}: {e}", manifest.wasm.display())))?;
                slot.component = Some(c.clone());
                c
            }
        };
        let stderr = MemoryOutputPipe::new(STDERR_KEEP);
        let state = State {
            wasi: WasiCtx::builder().stderr(stderr.clone()).build(),
            table: ResourceTable::new(),
            stderr,
            plugin: self.info.clone(),
            memory_cap: rt.limits.memory_bytes,
            hit_memory_cap: false,
            denied: None,
        };
        let mut store = Store::new(&rt.engine, state);
        store.limiter(|s| s);
        store.set_epoch_deadline(ticks(rt.limits.call_time));
        let load = |e: wasmtime::Error| CallError::Load(format!("instantiate: {e}"));
        let bindings = match manifest.world {
            World::Processor => Bindings::Processor(
                processor::ProcessorPlugin::instantiate(
                    &mut store,
                    &component,
                    &rt.processor_linker,
                )
                .map_err(load)?,
            ),
            World::Sink => Bindings::Sink(
                sink::SinkPlugin::instantiate(&mut store, &component, &rt.host_linker)
                    .map_err(load)?,
            ),
            World::Enricher => Bindings::Enricher(
                enricher::EnricherPlugin::instantiate(&mut store, &component, &rt.host_linker)
                    .map_err(load)?,
            ),
        };
        let settings = slot.settings.as_str();
        let configured = match &bindings {
            Bindings::Processor(b) => b.call_configure(&mut store, settings),
            Bindings::Sink(b) => b.call_configure(&mut store, settings),
            Bindings::Enricher(b) => b.call_configure(&mut store, settings),
        };
        match configured {
            Ok(Ok(())) => Ok(Live { store, bindings }),
            Ok(Err(message)) => Err(CallError::Load(format!("configure: {message}"))),
            Err(trap) => Err(classify(&trap, store.data())),
        }
    }
}

fn world_mismatch() -> String {
    "the host called an export of another world".into()
}

fn classify(trap: &wasmtime::Error, state: &State) -> CallError {
    if state.hit_memory_cap {
        return CallError::OutOfMemory;
    }
    if trap.downcast_ref::<Trap>() == Some(&Trap::Interrupt) {
        return CallError::Timeout;
    }
    let what = trap
        .downcast_ref::<Trap>()
        .map_or_else(|| trap.to_string(), Trap::to_string);
    // A Rust panic prints "thread '..' panicked at file:line:col:", the message, then a note.
    let stderr = state.stderr.contents();
    let stderr = String::from_utf8_lossy(&stderr);
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("note:"))
        .collect();
    let tail = lines[lines.len().saturating_sub(2)..].join(" ");
    CallError::Trap(if tail.is_empty() {
        what
    } else {
        format!("{what}: {tail}")
    })
}
