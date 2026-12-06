//! QuickJS runtime for marin plugins: one isolated JS runtime + context per live plugin
//! instance, memory cap and wall-clock interrupt limits on every call, and crash isolation
//! (a throwing / timed-out / OOM instance is dropped and rebuilt on the next call).
//!
//! A plugin module must `export default` a class extending `Plugin` from `"marin"`. The host
//! constructs it, sets `settings`, and awaits `onload()`, where the plugin registers its
//! extensions (`addCommand`, `addPanel`, ...) and event callbacks. Calls go to the registered
//! handlers; an `async` handler's promise is driven, with the instance's timers and requests,
//! until it settles. `onunload()` and every registered cleanup run when the instance retires.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::function::Args;
use rquickjs::{
    Array, Context as JsContext, Ctx, Error as JsError, Exception, Function, Module, Object,
    Runtime as JsRuntime, TypedArray, Value,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::CallError;
use crate::event_loop::{Events, EventsHandle};
use crate::host_api::{HostState, PluginInfo};
use crate::manifest::{Extension, ExtensionId, World};
use crate::types::{
    Capture, ChapterInfo, Enrichment, Frame, HookEventKind, LogLevel, MediaInfo, Method,
    NotifyLevel, OverlayItem, PanelView, PixelFormat, Plane, PlayerCommand, PlayerContext,
    PluginEvent, ProgramInfo, Request, WsMessage,
};

/// Max QuickJS call stack (2 MiB).
const MAX_STACK_BYTES: usize = 2 << 20;
/// How long `dispose()` may run before the instance is dropped anyway.
const DISPOSE_BUDGET: Duration = Duration::from_millis(500);
/// Most guide entries one `marin.guide` call returns.
const MAX_GUIDE_RESULTS: usize = 1000;

/// Script names of the preludes, which error locations skip so they point at plugin code.
const PURE_PRELUDE_NAME: &str = "__marin_pure_prelude.js";
const HOST_PRELUDE_NAME: &str = "__marin_host_prelude.js";
const PLUGIN_PRELUDE_NAME: &str = "__marin_plugin_prelude.js";
/// The `Plugin` base class and the registry the host calls into.
const PLUGIN_PRELUDE: &str = include_str!("prelude/plugin.js");
/// Crashes within [`CRASH_WINDOW`] after which an enabled plugin stays stopped.
const MAX_CRASHES: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(60);
/// How long after its n-th recent crash an enabled plugin restarts.
const RESTART_AFTER: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
];
const ASYNC_PRELUDE_NAME: &str = "__marin_async_prelude.js";
/// Timers and `fetch` (with `Headers`, `Request`, `Response`, `AbortController`).
const ASYNC_PRELUDE: &str = include_str!("prelude/async.js");

/// Web-compatible helpers and `marin.{apiVersion, app, plugin, log, crypto}`, installed in every
/// plugin context, processors included. `N` is the native function table, removed afterwards.
const PURE_PRELUDE: &str = r#"
(function (N) {
"use strict";
const fmt = (v) => {
  if (typeof v === "string") return v;
  if (v instanceof Error) return v.stack ? `${String(v)}\n${String(v.stack).trimEnd()}` : String(v);
  if (typeof v === "object" && v !== null) {
    try { return JSON.stringify(v); } catch { return String(v); }
  }
  return String(v);
};
const line = (args) => args.map(fmt).join(" ");

globalThis.console = {
  debug(...args) { N.log("debug", line(args)); },
  log(...args) { N.log("info", line(args)); },
  info(...args) { N.log("info", line(args)); },
  warn(...args) { N.log("warn", line(args)); },
  error(...args) { N.log("error", line(args)); },
};

globalThis.TextEncoder = class TextEncoder {
  get encoding() { return "utf-8"; }
  encode(input = "") { return N.utf8Encode(String(input)); }
};
globalThis.TextDecoder = class TextDecoder {
  get encoding() { return "utf-8"; }
  decode(input) {
    if (input == null) return "";
    if (input instanceof Uint8Array) return N.utf8Decode(input);
    if (ArrayBuffer.isView(input)) {
      return N.utf8Decode(new Uint8Array(input.buffer, input.byteOffset, input.byteLength));
    }
    if (input instanceof ArrayBuffer) return N.utf8Decode(new Uint8Array(input));
    throw new TypeError("TextDecoder.decode expects a TypedArray or ArrayBuffer");
  }
};
globalThis.atob = function atob(b64) {
  const bytes = N.base64Decode(String(b64));
  let out = "";
  for (let i = 0; i < bytes.length; i++) out += String.fromCharCode(bytes[i]);
  return out;
};
globalThis.btoa = function btoa(str) {
  const s = String(str);
  const bytes = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) {
    const code = s.charCodeAt(i);
    if (code > 255) throw new Error("btoa: character out of Latin1 range");
    bytes[i] = code;
  }
  return N.base64Encode(bytes);
};

const ATTACH = Symbol("attach");
const RESET = Symbol("reset");
const SET_QUERY = Symbol("setQuery");

class URLSearchParams {
  #list = [];
  #url = null;
  constructor(init = "") {
    if (init instanceof URLSearchParams) {
      this.#list = init.#list.map(([k, v]) => [k, v]);
    } else if (init !== null && typeof init === "object") {
      if (typeof init[Symbol.iterator] === "function") {
        for (const pair of init) {
          const p = [...pair];
          if (p.length !== 2) throw new TypeError("URLSearchParams: each pair needs a name and a value");
          this.#list.push([String(p[0]), String(p[1])]);
        }
      } else {
        for (const k of Object.keys(init)) this.#list.push([k, String(init[k])]);
      }
    } else {
      const s = String(init ?? "");
      this.#list = N.formParse(s.startsWith("?") ? s.slice(1) : s);
    }
  }
  [ATTACH](url) { this.#url = url; }
  [RESET](query) { this.#list = N.formParse(query); }
  #changed() { if (this.#url) this.#url[SET_QUERY](this.toString()); }
  get size() { return this.#list.length; }
  append(name, value) { this.#list.push([String(name), String(value)]); this.#changed(); }
  delete(name, value) {
    const n = String(name);
    const v = value === undefined ? undefined : String(value);
    this.#list = this.#list.filter(([k, x]) => !(k === n && (v === undefined || x === v)));
    this.#changed();
  }
  get(name) {
    const n = String(name);
    const p = this.#list.find(([k]) => k === n);
    return p ? p[1] : null;
  }
  getAll(name) {
    const n = String(name);
    return this.#list.filter(([k]) => k === n).map(([, v]) => v);
  }
  has(name, value) {
    const n = String(name);
    const v = value === undefined ? undefined : String(value);
    return this.#list.some(([k, x]) => k === n && (v === undefined || x === v));
  }
  set(name, value) {
    const n = String(name);
    const v = String(value);
    const i = this.#list.findIndex(([k]) => k === n);
    if (i < 0) {
      this.#list.push([n, v]);
    } else {
      this.#list[i] = [n, v];
      this.#list = this.#list.filter(([k], j) => k !== n || j === i);
    }
    this.#changed();
  }
  sort() {
    this.#list = this.#list
      .map((p, i) => [p, i])
      .sort((a, b) => (a[0][0] < b[0][0] ? -1 : a[0][0] > b[0][0] ? 1 : a[1] - b[1]))
      .map(([p]) => p);
    this.#changed();
  }
  forEach(callback, thisArg) {
    for (const [k, v] of this.#list) callback.call(thisArg, v, k, this);
  }
  keys() { return this.#list.map(([k]) => k)[Symbol.iterator](); }
  values() { return this.#list.map(([, v]) => v)[Symbol.iterator](); }
  entries() { return this.#list.map(([k, v]) => [k, v])[Symbol.iterator](); }
  [Symbol.iterator]() { return this.entries(); }
  toString() { return N.formSerialize(this.#list); }
}

class URL {
  #p;
  #params = null;
  constructor(url, base) {
    this.#p = N.urlParse(String(url), base === undefined ? null : String(base));
  }
  static canParse(url, base) {
    try { new URL(url, base); return true; } catch { return false; }
  }
  static parse(url, base) {
    try { return new URL(url, base); } catch { return null; }
  }
  #set(prop, value) {
    this.#p = N.urlSet(this.#p.href, prop, String(value));
    if (this.#params) this.#params[RESET](this.#p.search.slice(1));
  }
  [SET_QUERY](query) { this.#p = N.urlSet(this.#p.href, "search", query); }
  get href() { return this.#p.href; }
  set href(v) { this.#set("href", v); }
  get origin() { return this.#p.origin; }
  get protocol() { return this.#p.protocol; }
  set protocol(v) { this.#set("protocol", v); }
  get username() { return this.#p.username; }
  set username(v) { this.#set("username", v); }
  get password() { return this.#p.password; }
  set password(v) { this.#set("password", v); }
  get host() { return this.#p.host; }
  set host(v) { this.#set("host", v); }
  get hostname() { return this.#p.hostname; }
  set hostname(v) { this.#set("hostname", v); }
  get port() { return this.#p.port; }
  set port(v) { this.#set("port", v); }
  get pathname() { return this.#p.pathname; }
  set pathname(v) { this.#set("pathname", v); }
  get search() { return this.#p.search; }
  set search(v) { this.#set("search", v); }
  get hash() { return this.#p.hash; }
  set hash(v) { this.#set("hash", v); }
  get searchParams() {
    if (!this.#params) {
      this.#params = new URLSearchParams(this.#p.search);
      this.#params[ATTACH](this);
    }
    return this.#params;
  }
  toString() { return this.#p.href; }
  toJSON() { return this.#p.href; }
}
globalThis.URL = URL;
globalThis.URLSearchParams = URLSearchParams;

globalThis.structuredClone = function structuredClone(value) {
  const seen = new Map();
  const fail = (what) => {
    const e = new Error(`structuredClone: ${what} could not be cloned`);
    e.name = "DataCloneError";
    throw e;
  };
  const clone = (v) => {
    if (typeof v === "function" || typeof v === "symbol") fail(typeof v);
    if (v === null || typeof v !== "object") return v;
    if (seen.has(v)) return seen.get(v);
    let out;
    if (Array.isArray(v)) {
      out = new Array(v.length);
      seen.set(v, out);
      for (let i = 0; i < v.length; i++) out[i] = clone(v[i]);
      return out;
    }
    if (v instanceof Date) out = new Date(v.getTime());
    else if (v instanceof RegExp) out = new RegExp(v.source, v.flags);
    else if (v instanceof ArrayBuffer) out = v.slice(0);
    else if (v instanceof DataView) out = new DataView(clone(v.buffer), v.byteOffset, v.byteLength);
    else if (ArrayBuffer.isView(v)) out = new v.constructor(clone(v.buffer), v.byteOffset, v.length);
    else if (v instanceof Boolean || v instanceof Number || v instanceof String) out = Object(v.valueOf());
    else if (v instanceof Map) {
      out = new Map();
      seen.set(v, out);
      for (const [k, x] of v) out.set(clone(k), clone(x));
      return out;
    } else if (v instanceof Set) {
      out = new Set();
      seen.set(v, out);
      for (const x of v) out.add(clone(x));
      return out;
    } else if (v instanceof Error) {
      const Ctor = globalThis[v.name] && globalThis[v.name].prototype instanceof Error ? globalThis[v.name] : Error;
      out = new Ctor(v.message);
      if (v.stack !== undefined) out.stack = v.stack;
    } else if (v instanceof Promise || v instanceof WeakMap || v instanceof WeakSet) {
      fail(Object.prototype.toString.call(v));
    } else {
      out = {};
      seen.set(v, out);
      for (const k of Object.keys(v)) out[k] = clone(v[k]);
      return out;
    }
    seen.set(v, out);
    return out;
  };
  return clone(value);
};

const digestInput = (input, what) => {
  if (typeof input === "string") return N.utf8Encode(input);
  if (input instanceof Uint8Array) return input;
  throw new TypeError(`${what} expects a string or Uint8Array`);
};
const crypto = Object.freeze({
  sha256(input) { return N.sha256(digestInput(input, "marin.crypto.sha256")); },
  sha256Hex(input) {
    const d = N.sha256(digestInput(input, "marin.crypto.sha256Hex"));
    let out = "";
    for (let i = 0; i < d.length; i++) out += d[i].toString(16).padStart(2, "0");
    return out;
  },
  sha256Base64(input) { return N.base64Encode(N.sha256(digestInput(input, "marin.crypto.sha256Base64"))); },
});

globalThis.marin = {
  apiVersion: 2,
  app: Object.freeze({ ...N.app }),
  plugin: Object.freeze({ ...N.plugin }),
  log(level, ...args) { N.log(String(level), line(args)); },
  crypto,
};
})(globalThis.__marin_native);
"#;

/// The side-effect APIs. Each native function checks the manifest's permissions and refuses
/// while a processor runs.
const HOST_PRELUDE: &str = r#"
(function (N) {
"use strict";
const marin = globalThis.marin;
const bytes = (v, what) => {
  if (typeof v === "string" || v instanceof Uint8Array) return v;
  if (ArrayBuffer.isView(v)) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
  if (v instanceof ArrayBuffer) return new Uint8Array(v);
  throw new TypeError(`${what} must be a string, Uint8Array or ArrayBuffer`);
};
const ms = (v) => (v == null ? -1 : Number(v));
const pairs = (headers) => {
  if (headers == null) return [];
  if (Array.isArray(headers)) return headers.map(([k, v]) => [String(k), String(v)]);
  if (typeof headers === "object") return Object.entries(headers).map(([k, v]) => [k, String(v)]);
  throw new TypeError("headers must be an object or an array of [name, value] pairs");
};
const text = (b) => (b == null ? null : new TextDecoder().decode(b));

const storage = {
  get(key) { return N.storageGet(String(key)); },
  getText(key) { return text(N.storageGet(String(key))); },
  getJson(key) {
    const t = text(N.storageGet(String(key)));
    return t == null ? null : JSON.parse(t);
  },
  set(key, value) { N.storageSet(String(key), bytes(value, "storage value")); },
  setJson(key, value) {
    const t = JSON.stringify(value);
    if (t === undefined) throw new TypeError("storage.setJson: the value has no JSON form");
    N.storageSet(String(key), t);
  },
  delete(key) { return N.storageDelete(String(key)); },
  list(prefix) { return N.storageList(prefix == null ? "" : String(prefix)); },
  clear() { return N.storageClear(); },
};
marin.storage = storage;


marin.ws = {
  connect(url, opts = {}) { return N.wsConnect(String(url), pairs(opts.headers), ms(opts.timeoutMs)); },
  send(handle, data) { N.wsSend(handle, bytes(data, "websocket data")); },
  recv(handle, timeoutMs) { return N.wsRecv(handle, ms(timeoutMs)); },
  close(handle) { return N.wsClose(handle); },
  isOpen(handle) { return N.wsIsOpen(handle); },
};

marin.ipc = {
  connect(target, opts = {}) { return N.ipcConnect(String(target), ms(opts.timeoutMs)); },
  write(handle, data) { return N.ipcWrite(handle, bytes(data, "ipc data")); },
  read(handle, maxBytes, timeoutMs) {
    return N.ipcRead(handle, maxBytes == null ? 65536 : Number(maxBytes), ms(timeoutMs));
  },
  close(handle) { return N.ipcClose(handle); },
  isOpen(handle) { return N.ipcIsOpen(handle); },
};

const limit = (opts) => (opts == null || opts.limit == null ? 50 : Number(opts.limit));
marin.guide = {
  services() { return JSON.parse(N.guide("services", 0, "", 0)); },
  nowNext() { return JSON.parse(N.guide("now-next", 0, "", 0)); },
  programs(serviceId, opts) { return JSON.parse(N.guide("programs", Number(serviceId), "", limit(opts))); },
  search(query, opts) { return JSON.parse(N.guide("search", 0, String(query), limit(opts))); },
};

marin.ui = {
  notify(message, level = "info") { N.notify(String(level), String(message)); },
  saveFile(opts) {
    if (opts === null || typeof opts !== "object") throw new TypeError("marin.ui.saveFile expects an object");
    N.saveFile(String(opts.suggestedName ?? ""), bytes(opts.content, "saveFile content"), opts.mime == null ? null : String(opts.mime));
  },
};
marin.clipboard = {
  writeText(value) { N.copyText(String(value)); },
};
const cmd = (name) => () => N.player(name, 0);
marin.player = {
  pause: cmd("pause"),
  resume: cmd("resume"),
  togglePause: cmd("toggle-pause"),
  seekMs: (value) => N.player("seek-ms", Number(value)),
  seekRelativeMs: (delta) => N.player("seek-relative-ms", Number(delta)),
  nextChapter: cmd("next-chapter"),
  prevChapter: cmd("prev-chapter"),
  nextChannel: cmd("next-channel"),
  prevChannel: cmd("prev-channel"),
  tune: (serviceId) => N.player("tune-service", Number(serviceId)),
  capture: cmd("capture"),
  toggleRecording: cmd("toggle-recording"),
  refreshChapters: cmd("refresh-chapters"),
  refreshEnrichment: cmd("refresh-enrichment"),
  openUrl: (url) => N.openUrl(String(url)),
};
})(globalThis.__marin_native);
"#;

struct Live {
    _rt: JsRuntime,
    ctx: JsContext,
    state: Arc<Mutex<HostState>>,
    events: EventsHandle,
    epoch: Instant,
    deadline_ns: Arc<AtomicU64>,
    timed_out: Arc<AtomicBool>,
}

impl Live {
    /// Starts a call: a fresh deadline `budget` from now, and whether side effects are allowed.
    fn begin(&self, budget: Duration, side_effects: bool) -> DeadlineGuard {
        {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.denied = None;
            st.allow_side_effects = side_effects;
            st.deadline = Some(Instant::now() + budget);
        }
        self.events.lock().deadline = Some(Instant::now() + budget);
        self.timed_out.store(false, Ordering::Relaxed);
        let now_ns = self.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let budget_ns = budget.as_nanos().min(u64::MAX as u128) as u64;
        self.deadline_ns
            .store(now_ns.saturating_add(budget_ns), Ordering::Relaxed);
        DeadlineGuard {
            deadline_ns: self.deadline_ns.clone(),
        }
    }

    /// Runs the plugin's `onunload()` and registered cleanups, briefly, ignoring what happens.
    fn dispose(&self) {
        let _guard = self.begin(DISPOSE_BUDGET, true);
        self.ctx.with(|ctx| {
            let Ok(plugin) = ctx.globals().get::<_, Object>("__marin_plugin") else {
                return;
            };
            let Ok(unload) = ctx.globals().get::<_, Function>("__marin_unload") else {
                return;
            };
            if call_this(&ctx, &unload, &plugin, |a| a.push_arg(plugin.clone())).is_err() {
                let _ = ctx.catch();
            }
        });
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.plugin.wake.clear();
        st.plugin.edit_registry(|r| *r = Default::default());
        st.close_all();
    }
}

struct DeadlineGuard {
    deadline_ns: Arc<AtomicU64>,
}

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        self.deadline_ns.store(u64::MAX, Ordering::Relaxed);
    }
}

struct Slot {
    /// Instantiated and configured on first use; dropped after a trap or settings change.
    live: Option<Live>,
    /// JSON object passed to `configure`.
    settings: String,
}

/// A loaded plugin. Calls into it are serialized; different plugins run independently.
pub(crate) struct Plugin {
    pub(crate) info: Arc<PluginInfo>,
    slot: Mutex<Slot>,
    /// Started at load and restarted after crashes.
    enabled: AtomicBool,
    /// When the instance recently crashed, oldest first.
    crashes: Mutex<VecDeque<Instant>>,
    /// When a crashed enabled plugin restarts.
    restart_at: Mutex<Option<Instant>>,
}

impl Plugin {
    pub(crate) fn new(info: PluginInfo, settings: String) -> Self {
        Plugin {
            info: Arc::new(info),
            slot: Mutex::new(Slot {
                live: None,
                settings,
            }),
            enabled: AtomicBool::new(false),
            crashes: Mutex::new(VecDeque::new()),
            restart_at: Mutex::new(None),
        }
    }

    pub(crate) fn manifest(&self) -> &crate::Manifest {
        &self.info.manifest
    }

    pub(crate) fn is_running(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .live
            .is_some()
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Starts the plugin and keeps it running (restarting it after a crash) until disabled.
    pub(crate) fn enable(&self) -> Result<(), CallError> {
        self.enabled.store(true, Ordering::Release);
        self.crashes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        *self
            .restart_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.warm()
    }

    /// Unloads the plugin and keeps it stopped.
    pub(crate) fn disable(&self) {
        self.enabled.store(false, Ordering::Release);
        *self
            .restart_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.dispose();
    }

    /// What the running instance registered.
    pub(crate) fn extensions(&self) -> Vec<Extension> {
        self.info
            .registry
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .clone()
    }

    /// Starts an enabled plugin that is not running (after a crash) unless it crashed too
    /// often lately; true when it runs afterwards.
    pub(crate) fn ensure_running(&self) -> bool {
        if self.is_running() {
            return true;
        }
        if !self.is_enabled() {
            return false;
        }
        let stopped = {
            let now = Instant::now();
            let mut crashes = self.crashes.lock().unwrap_or_else(PoisonError::into_inner);
            crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            crashes.len() >= MAX_CRASHES
        };
        if stopped {
            return false;
        }
        *self
            .restart_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.warm().is_ok()
    }

    pub(crate) fn restart_due(&self) -> Option<Instant> {
        *self
            .restart_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn limits(&self) -> crate::Limits {
        self.info.shared.limits
    }

    pub(crate) fn settings(&self) -> String {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .settings
            .clone()
    }

    /// Stores new settings and hands them to the running instance's `onSettingsChange`.
    pub(crate) fn set_settings(&self, settings: String) -> Result<(), CallError> {
        {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            slot.settings = settings.clone();
            if slot.live.is_none() {
                return Ok(());
            }
        }
        self.call(
            "onSettingsChange",
            self.limits().sink_time,
            true,
            move |ctx, plugin| {
                let apply: Function = ctx.globals().get("__marin_settings")?;
                let value = ctx.json_parse(settings.as_bytes())?;
                call_this(ctx, &apply, plugin, |a| {
                    a.push_arg(plugin.clone())?;
                    a.push_arg(value)
                })?;
                Ok(Ok(()))
            },
        )
    }

    /// Calls `dispose()` on the live instance, if any, and drops it with its connections.
    pub(crate) fn dispose(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        retire(&mut slot);
    }

    /// Compiles and instantiates now instead of on the first call.
    pub(crate) fn warm(&self) -> Result<(), CallError> {
        self.call("warm", self.limits().call_time, true, |_, _| Ok(Ok(())))
    }

    fn check_world(&self, ext: &ExtensionId, world: World) -> Result<(), CallError> {
        self.ensure_running();
        if self.info.registered(world, ext.as_str()) {
            Ok(())
        } else {
            Err(CallError::Plugin(format!("no {world} {ext} is registered")))
        }
    }

    fn sees_program(&self) -> bool {
        self.info.manifest.permissions.program
    }

    /// Calls `<world collection>[ext].<method>(...args)` and converts the result with `out`.
    #[allow(clippy::too_many_arguments)]
    fn invoke<R>(
        &self,
        ext: &ExtensionId,
        world: World,
        method: &'static str,
        budget: Duration,
        side_effects: bool,
        args: impl for<'js> FnOnce(&Ctx<'js>, &mut Args<'js>) -> rquickjs::Result<()>,
        out: impl for<'js> FnOnce(&Ctx<'js>, Value<'js>) -> Result<R, CallError>,
    ) -> Result<R, CallError> {
        self.check_world(ext, world)?;
        let what = format!("{world} {ext}: {method}");
        let id = ext.as_str().to_string();
        self.call(&what, budget, side_effects, move |ctx, plugin| {
            let target = extension_object(plugin, world, &id)?;
            let func: Function = target.get(method)?;
            let ret = call_this(ctx, &func, &target, |a| args(ctx, a))?;
            Ok(out(ctx, ret))
        })
    }

    fn base_ctx<'js>(&self, ctx: &Ctx<'js>, ext: &str) -> rquickjs::Result<Object<'js>> {
        let obj = Object::new(ctx.clone())?;
        fill_base_ctx(ctx, &obj, ext)?;
        Ok(obj)
    }

    fn player_ctx<'js>(
        &self,
        ctx: &Ctx<'js>,
        ext: &str,
        player: &PlayerContext,
    ) -> rquickjs::Result<Object<'js>> {
        let shown = if self.sees_program() {
            to_js(ctx, player)?
        } else {
            to_js(ctx, &player.without_program())?
        };
        let obj = shown
            .into_object()
            .ok_or_else(|| JsError::new_from_js("value", "object"))?;
        fill_base_ctx(ctx, &obj, ext)?;
        Ok(obj)
    }

    pub(crate) fn process(
        &self,
        ext: &ExtensionId,
        frame: &Frame,
        program: Option<&ProgramInfo>,
    ) -> Result<Frame, CallError> {
        self.check_world(ext, World::Processor)?;
        let id = ext.as_str().to_string();
        let program = program.filter(|_| self.sees_program());
        let what = format!("processor {id}: process");
        self.call(&what, self.limits().call_time, false, |ctx, plugin| {
            let target = extension_object(plugin, World::Processor, &id)?;
            let func: Function = target.get("process")?;
            let frame_obj = frame_to_js(ctx, frame)?;
            let c = self.base_ctx(ctx, &id)?;
            match program {
                Some(p) => c.set("program", to_js(ctx, p)?)?,
                None => c.set("program", Value::new_null(ctx.clone()))?,
            }
            let ret = call_this(ctx, &func, &target, |a| {
                a.push_arg(frame_obj.clone())?;
                a.push_arg(c)
            })?;
            // Returning nothing means the frame was edited in place.
            let result = if ret.is_undefined() || ret.is_null() {
                frame_obj
            } else {
                match ret.into_object() {
                    Some(o) => o,
                    None => {
                        return Ok(Err(CallError::BadOutput(
                            "process() must return a frame object or undefined".into(),
                        )));
                    }
                }
            };
            Ok(frame_from_js(&result))
        })
    }

    pub(crate) fn enrich(
        &self,
        ext: &ExtensionId,
        program: &ProgramInfo,
    ) -> Result<Enrichment, CallError> {
        let id = ext.as_str().to_string();
        self.invoke(
            ext,
            World::Enricher,
            "enrich",
            self.limits().call_time,
            true,
            |ctx, a| {
                a.push_arg(to_js(ctx, program)?)?;
                a.push_arg(self.base_ctx(ctx, &id)?)
            },
            |ctx, val| {
                if val.is_undefined() || val.is_null() {
                    return Ok(Enrichment::default());
                }
                from_js(ctx, val, "enrich()")
            },
        )
    }

    pub(crate) fn send(&self, ext: &ExtensionId, capture: &Capture) -> Result<(), CallError> {
        let id = ext.as_str().to_string();
        self.invoke(
            ext,
            World::Sink,
            "send",
            self.limits().sink_time,
            true,
            |ctx, a| {
                a.push_arg(capture_to_js(ctx, capture)?)?;
                a.push_arg(self.base_ctx(ctx, &id)?)
            },
            |_, _| Ok(()),
        )
    }

    pub(crate) fn render_overlay(
        &self,
        ext: &ExtensionId,
        player: &PlayerContext,
    ) -> Result<Vec<OverlayItem>, CallError> {
        let id = ext.as_str().to_string();
        self.invoke(
            ext,
            World::Overlay,
            "render",
            self.limits().call_time,
            true,
            |ctx, a| a.push_arg(self.player_ctx(ctx, &id, player)?),
            |ctx, val| {
                if val.is_undefined() || val.is_null() {
                    return Ok(Vec::new());
                }
                if !val.is_array() {
                    return Err(CallError::BadOutput(
                        "overlay render() must return an array".into(),
                    ));
                }
                from_js(ctx, val, "overlay render()")
            },
        )
    }

    pub(crate) fn render_panel(
        &self,
        ext: &ExtensionId,
        player: &PlayerContext,
    ) -> Result<PanelView, CallError> {
        let id = ext.as_str().to_string();
        self.invoke(
            ext,
            World::Panel,
            "render",
            self.limits().call_time,
            true,
            |ctx, a| a.push_arg(self.player_ctx(ctx, &id, player)?),
            |ctx, val| {
                if !val.is_object() {
                    return Err(CallError::BadOutput(
                        "panel render() must return an object".into(),
                    ));
                }
                from_js(ctx, val, "panel render()")
            },
        )
    }

    pub(crate) fn panel_action(
        &self,
        ext: &ExtensionId,
        action_id: &str,
        payload: Option<&serde_json::Value>,
        player: &PlayerContext,
    ) -> Result<(), CallError> {
        self.check_world(ext, World::Panel)?;
        let id = ext.as_str().to_string();
        let what = format!("panel {ext}: onAction");
        self.call(&what, self.limits().sink_time, true, |ctx, plugin| {
            let target = extension_object(plugin, World::Panel, &id)?;
            let func = match target.get::<_, Value>("onAction")? {
                v if v.is_function() => v.into_function().expect("checked is_function"),
                _ => {
                    return Ok(Err(CallError::Plugin(format!(
                        "panel {ext} has no onAction to handle {action_id:?}"
                    ))));
                }
            };
            let c = self.player_ctx(ctx, &id, player)?;
            call_this(ctx, &func, &target, |a| {
                a.push_arg(action_id)?;
                match payload {
                    Some(p) => a.push_arg(to_js(ctx, p)?)?,
                    None => a.push_arg(Value::new_null(ctx.clone()))?,
                }
                a.push_arg(c)
            })?;
            Ok(Ok(()))
        })
    }

    pub(crate) fn run_command(
        &self,
        ext: &ExtensionId,
        player: &PlayerContext,
    ) -> Result<(), CallError> {
        let id = ext.as_str().to_string();
        self.invoke(
            ext,
            World::Command,
            "run",
            self.limits().sink_time,
            true,
            |ctx, a| a.push_arg(self.player_ctx(ctx, &id, player)?),
            |_, _| Ok(()),
        )
    }

    /// Hands `event` to the callbacks the plugin registered for its kind.
    pub(crate) fn on_event(
        &self,
        event: &PluginEvent,
        player: &PlayerContext,
    ) -> Result<(), CallError> {
        if !self.info.subscribed(event.kind()) {
            return Ok(());
        }
        let redacted;
        let event = if self.sees_program() {
            event
        } else {
            redacted = event.without_program();
            &redacted
        };
        self.call("event", self.limits().sink_time, true, |ctx, plugin| {
            let emit: Function = ctx.globals().get("__marin_emit")?;
            let c = self.player_ctx(ctx, "", player)?;
            call_this(ctx, &emit, plugin, |a| {
                a.push_arg(to_js(ctx, event)?)?;
                a.push_arg(c)
            })?;
            Ok(Ok(()))
        })
    }

    pub(crate) fn provide_chapters(
        &self,
        ext: &ExtensionId,
        media: &MediaInfo,
    ) -> Result<Vec<ChapterInfo>, CallError> {
        let id = ext.as_str().to_string();
        let shown = if self.sees_program() {
            media.clone()
        } else {
            MediaInfo {
                program: None,
                ..media.clone()
            }
        };
        self.invoke(
            ext,
            World::Chapter,
            "provide",
            self.limits().sink_time,
            true,
            |ctx, a| {
                a.push_arg(to_js(ctx, &shown)?)?;
                a.push_arg(self.base_ctx(ctx, &id)?)
            },
            |ctx, val| {
                if val.is_undefined() || val.is_null() {
                    return Ok(Vec::new());
                }
                if !val.is_array() {
                    return Err(CallError::BadOutput(
                        "chapter provide() must return an array".into(),
                    ));
                }
                from_js(ctx, val, "chapter provide()")
            },
        )
    }

    /// Runs `f` against the live JS instance with a fresh deadline. A trap, timeout, or OOM
    /// drops the instance so the next call starts from a clean one. Failures are logged.
    fn call<R>(
        &self,
        what: &str,
        budget: Duration,
        side_effects: bool,
        f: impl for<'js> FnOnce(&Ctx<'js>, &Object<'js>) -> rquickjs::Result<Result<R, CallError>>,
    ) -> Result<R, CallError> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        let result = self.call_locked(&mut slot, budget, side_effects, f);
        self.after_run(&mut slot, what, &result);
        result
    }

    /// Logs a failure, drops the instance after a trap, timeout or OOM, and tells the timer
    /// thread when the instance next has work.
    fn after_run<R>(&self, slot: &mut Slot, what: &str, result: &Result<R, CallError>) {
        if let Err(err) = result {
            self.info.log(LogLevel::Error, format!("{what}: {err}"));
            // Reset the JS instance on traps, timeouts, or OOM so future calls start clean.
            if matches!(
                err,
                CallError::Trap(_) | CallError::Timeout | CallError::OutOfMemory
            ) && slot.live.take().is_some()
            {
                self.schedule_restart();
            }
        }
        if let Some(live) = &slot.live {
            live.events.lock().publish_wake();
        }
    }

    /// After a crash: restarts an enabled plugin after a pause that grows with each recent
    /// crash, or leaves it stopped after [`MAX_CRASHES`] within [`CRASH_WINDOW`].
    fn schedule_restart(&self) {
        if !self.is_enabled() {
            return;
        }
        let now = Instant::now();
        let mut crashes = self.crashes.lock().unwrap_or_else(PoisonError::into_inner);
        crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        crashes.push_back(now);
        let mut restart = self
            .restart_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if crashes.len() >= MAX_CRASHES {
            *restart = None;
            self.info.log(
                LogLevel::Error,
                format!(
                    "stopped after crashing {MAX_CRASHES} times within {}s; turn it off and on \
                     to start it again",
                    CRASH_WINDOW.as_secs()
                ),
            );
        } else {
            *restart = Some(now + RESTART_AFTER[crashes.len() - 1]);
            self.info.shared.signal.notify();
        }
    }

    /// Runs due timers and finished requests between calls, and restarts a crashed enabled
    /// plugin when its pause is over. False when a call holds the plugin, so the timer thread
    /// should retry shortly.
    pub(crate) fn pump_now(&self) -> bool {
        let Ok(mut slot) = self.slot.try_lock() else {
            return false;
        };
        if slot.live.is_none() {
            self.info.wake.clear();
            let due = self.restart_due().is_some_and(|t| t <= Instant::now());
            if due && self.is_enabled() {
                *self
                    .restart_at
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
                let result =
                    self.call_locked(&mut slot, self.limits().sink_time, true, |_, _| Ok(Ok(())));
                self.after_run(&mut slot, "restart", &result);
            }
            return true;
        }
        let live = slot.live.as_ref().expect("checked above");
        let result = {
            let _guard = live.begin(self.limits().call_time, true);
            live.ctx.with(|ctx| {
                crate::event_loop::pump(&ctx)
                    .map_err(|e| classify_js_error(&ctx, e, &live.state, &live.timed_out))
            })
        };
        self.after_run(&mut slot, "timer", &result);
        true
    }

    fn call_locked<R>(
        &self,
        slot: &mut Slot,
        budget: Duration,
        side_effects: bool,
        f: impl for<'js> FnOnce(&Ctx<'js>, &Object<'js>) -> rquickjs::Result<Result<R, CallError>>,
    ) -> Result<R, CallError> {
        if slot.live.is_none() {
            let live = self.instantiate(slot)?;
            slot.live = Some(live);
        }
        let live = slot.live.as_ref().expect("instantiated above");
        let _guard = live.begin(budget, side_effects);
        live.ctx.with(|ctx| {
            let plugin: Object = match ctx.globals().get("__marin_plugin") {
                Ok(e) => e,
                Err(e) => return Err(classify_js_error(&ctx, e, &live.state, &live.timed_out)),
            };
            match f(&ctx, &plugin) {
                Ok(Ok(val)) => Ok(val),
                Ok(Err(err)) => Err(err),
                Err(js_err) => Err(classify_js_error(
                    &ctx,
                    js_err,
                    &live.state,
                    &live.timed_out,
                )),
            }
        })
    }

    fn instantiate(&self, slot: &mut Slot) -> Result<Live, CallError> {
        let manifest = &self.info.manifest;
        let root = manifest.dir.clone();
        let module_name = crate::loader::entry_name(&root, &manifest.entry);
        let modules = Arc::new(crate::loader::PluginModules {
            root,
            cache: self.info.shared.sources.clone(),
        });
        let source =
            crate::loader::entry_source(&modules, &module_name).map_err(CallError::Load)?;

        let rt = JsRuntime::new()
            .map_err(|e| CallError::Load(format!("QuickJS runtime init failed: {e}")))?;
        rt.set_memory_limit(self.limits().memory_bytes);
        rt.set_max_stack_size(MAX_STACK_BYTES);
        rt.set_loader(
            crate::loader::PluginResolver(modules.clone()),
            crate::loader::PluginLoader(modules),
        );

        let epoch = Instant::now();
        let deadline_ns = Arc::new(AtomicU64::new(u64::MAX));
        let timed_out = Arc::new(AtomicBool::new(false));
        {
            let deadline_ref = deadline_ns.clone();
            let timed_out_ref = timed_out.clone();
            rt.set_interrupt_handler(Some(Box::new(move || {
                let dl = deadline_ref.load(Ordering::Relaxed);
                if dl == u64::MAX {
                    return false;
                }
                let elapsed = epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                if elapsed >= dl {
                    timed_out_ref.store(true, Ordering::Relaxed);
                    true
                } else {
                    false
                }
            })));
        }

        let ctx = JsContext::full(&rt)
            .map_err(|e| CallError::Load(format!("QuickJS context init failed: {e}")))?;
        let state = Arc::new(Mutex::new(HostState::new(self.info.clone())));
        let events = EventsHandle(Arc::new(Mutex::new(Events::new(
            self.info.wake.clone(),
            self.info.shared.signal.clone(),
            timed_out.clone(),
        ))));
        ctx.with(|ctx| ctx.store_userdata(events.clone()).map(|_| ()))
            .map_err(|_| CallError::Load("could not attach the event queue".into()))?;
        let live = Live {
            _rt: rt,
            ctx,
            state: state.clone(),
            events: events.clone(),
            epoch,
            deadline_ns,
            timed_out: timed_out.clone(),
        };
        let _guard = live.begin(self.limits().sink_time, true);

        let settings_json = slot.settings.clone();
        let load_err = |ctx: &Ctx<'_>, stage: &str, e: JsError| {
            let err = classify_js_error(ctx, e, &state, &timed_out);
            match err {
                CallError::Timeout | CallError::OutOfMemory | CallError::Denied(_) => err,
                CallError::Trap(m) | CallError::Plugin(m) => {
                    CallError::Load(format!("{stage}: {m}"))
                }
                other => CallError::Load(format!("{stage}: {other}")),
            }
        };

        live.ctx.with(|ctx| -> Result<(), CallError> {
            install_api(&ctx, &self.info, state.clone(), events.clone()).map_err(|e| {
                CallError::Load(format!("install host api: {}", describe_error(&ctx, e)))
            })?;

            let module = Module::declare(ctx.clone(), module_name, source.as_bytes().to_vec())
                .map_err(|e| load_err(&ctx, "syntax/module error", e))?;
            let (evaluated, promise) =
                module.eval().map_err(|e| load_err(&ctx, "eval error", e))?;
            crate::event_loop::drive(&ctx, &promise)
                .map_err(|e| load_err(&ctx, "module init error", e))?;
            let ns = evaluated
                .namespace()
                .map_err(|e| CallError::Load(format!("namespace: {}", describe_error(&ctx, e))))?;
            let class = match ns.get::<_, Value>("default") {
                Ok(v) if v.is_constructor() => {
                    v.into_constructor().expect("checked is_constructor")
                }
                _ => {
                    return Err(CallError::Load(
                        "the plugin must `export default` a class extending Plugin from \"marin\""
                            .into(),
                    ));
                }
            };
            let base: Value = ctx.globals().get("__marin_Plugin").map_err(|e| {
                CallError::Load(format!("Plugin class: {}", describe_error(&ctx, e)))
            })?;
            let marin: Object = ctx
                .globals()
                .get("marin")
                .map_err(|e| CallError::Load(describe_error(&ctx, e)))?;
            let manifest_info: Value = marin
                .get("plugin")
                .map_err(|e| CallError::Load(describe_error(&ctx, e)))?;
            let plugin: Object = class
                .construct((marin.clone(), manifest_info))
                .map_err(|e| load_err(&ctx, "constructor", e))?;
            let is_plugin = base
                .as_constructor()
                .and_then(|b| b.get::<_, Object>("prototype").ok())
                .is_some_and(|proto| plugin_has_proto(&plugin, &proto));
            if !is_plugin {
                return Err(CallError::Load(
                    "the default export must extend Plugin from \"marin\"".into(),
                ));
            }
            let settings_val = ctx.json_parse(settings_json.as_bytes()).map_err(|e| {
                CallError::Load(format!("settings json: {}", describe_error(&ctx, e)))
            })?;
            plugin
                .set("settings", settings_val)
                .map_err(|e| CallError::Load(describe_error(&ctx, e)))?;
            ctx.globals()
                .set("__marin_plugin", plugin.clone())
                .map_err(|e| {
                    CallError::Load(format!("store the plugin: {}", describe_error(&ctx, e)))
                })?;
            let onload: Function = plugin
                .get("onload")
                .map_err(|e| load_err(&ctx, "onload", e))?;
            call_this(&ctx, &onload, &plugin, |_| Ok(()))
                .map_err(|e| load_err(&ctx, "onload", e))?;
            Ok(())
        })?;
        drop(_guard);
        Ok(live)
    }
}

impl crate::event_loop::Pumped for Plugin {
    fn wake(&self) -> &crate::event_loop::Wake {
        &self.info.wake
    }

    fn due(&self, now: Instant) -> Option<Instant> {
        match (self.info.wake.due(now), self.restart_due()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn pump(&self) -> bool {
        self.pump_now()
    }
}

/// Disposes and drops the slot's live instance.
fn retire(slot: &mut Slot) {
    if let Some(live) = slot.live.take() {
        live.dispose();
    }
}

/// Calls `func` with `this` and the arguments `push` adds; a returned promise is driven, with
/// the instance's timers and requests, until it settles.
fn call_this<'js>(
    ctx: &Ctx<'js>,
    func: &Function<'js>,
    this: &Object<'js>,
    push: impl FnOnce(&mut Args<'js>) -> rquickjs::Result<()>,
) -> rquickjs::Result<Value<'js>> {
    let mut args = Args::new(ctx.clone(), 4);
    args.this(this.clone())?;
    push(&mut args)?;
    let ret: Value = func.call_arg(args)?;
    match ret.as_promise() {
        Some(p) => crate::event_loop::drive(ctx, p),
        None => Ok(ret),
    }
}

/// The handler object the plugin registered for `world` `id`.
fn extension_object<'js>(
    plugin: &Object<'js>,
    world: World,
    id: &str,
) -> rquickjs::Result<Object<'js>> {
    let handler: Function = plugin.ctx().globals().get("__marin_handler")?;
    handler.call((world.as_str(), id))
}

/// Whether `proto` is on `obj`'s prototype chain.
fn plugin_has_proto<'js>(obj: &Object<'js>, proto: &Object<'js>) -> bool {
    let mut cur = obj.get_prototype();
    for _ in 0..64 {
        match cur {
            Some(p) if p == *proto => return true,
            Some(p) => cur = p.get_prototype(),
            None => return false,
        }
    }
    false
}

fn fill_base_ctx<'js>(ctx: &Ctx<'js>, obj: &Object<'js>, ext: &str) -> rquickjs::Result<()> {
    obj.set("extensionId", ext)?;
    let marin: Object = ctx.globals().get("marin")?;
    obj.set("plugin", marin.get::<_, Value>("plugin")?)?;
    obj.set("app", marin.get::<_, Value>("app")?)?;
    Ok(())
}

fn to_js<'js, T: Serialize + ?Sized>(ctx: &Ctx<'js>, value: &T) -> rquickjs::Result<Value<'js>> {
    let text = serde_json::to_string(value)
        .map_err(|e| Exception::throw_message(ctx, &format!("host value: {e}")))?;
    ctx.json_parse(text)
}

fn from_js<'js, T: DeserializeOwned>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
    what: &str,
) -> Result<T, CallError> {
    let text = ctx
        .json_stringify(value)
        .ok()
        .flatten()
        .and_then(|s| s.to_string().ok())
        .ok_or_else(|| {
            CallError::BadOutput(format!("{what} returned a value with no JSON form"))
        })?;
    serde_json::from_str(&text).map_err(|e| CallError::BadOutput(format!("{what}: {e}")))
}

/// The native function table the preludes wrap, then the preludes themselves.
fn install_api<'js>(
    ctx: &Ctx<'js>,
    info: &Arc<PluginInfo>,
    state: Arc<Mutex<HostState>>,
    events: EventsHandle,
) -> rquickjs::Result<()> {
    let n = Object::new(ctx.clone())?;
    install_pure_natives(ctx, &n, info, &state)?;
    install_async_natives(ctx, &n, &state, events)?;
    install_plugin_natives(ctx, &n, info, &state)?;
    install_host_natives(ctx, &n, state)?;
    ctx.globals().set("__marin_native", n)?;
    eval_prelude(ctx, PURE_PRELUDE, PURE_PRELUDE_NAME)?;
    eval_prelude(ctx, HOST_PRELUDE, HOST_PRELUDE_NAME)?;
    eval_prelude(ctx, ASYNC_PRELUDE, ASYNC_PRELUDE_NAME)?;
    eval_prelude(ctx, PLUGIN_PRELUDE, PLUGIN_PRELUDE_NAME)?;
    ctx.globals().remove("__marin_native")?;
    Ok(())
}

fn eval_prelude(ctx: &Ctx<'_>, source: &str, name: &str) -> rquickjs::Result<()> {
    let mut options = EvalOptions::default();
    options.filename = Some(name.to_string());
    ctx.eval_with_options(source, options)
}

fn throw<'js>(ctx: &Ctx<'js>, e: impl std::fmt::Display) -> JsError {
    Exception::throw_message(ctx, &e.to_string())
}

fn lock(st: &Arc<Mutex<HostState>>) -> std::sync::MutexGuard<'_, HostState> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A JS millisecond count: negative or not finite means "use the default".
fn opt_ms(v: f64) -> Option<Duration> {
    (v.is_finite() && v >= 0.0).then(|| Duration::from_millis(v as u64))
}

fn install_pure_natives<'js>(
    ctx: &Ctx<'js>,
    n: &Object<'js>,
    info: &Arc<PluginInfo>,
    state: &Arc<Mutex<HostState>>,
) -> rquickjs::Result<()> {
    let app = Object::new(ctx.clone())?;
    app.set("version", info.shared.app_version.to_string())?;
    app.set("platform", std::env::consts::OS)?;
    app.set("pid", std::process::id())?;
    n.set("app", app)?;
    let plugin = Object::new(ctx.clone())?;
    plugin.set("id", info.manifest.id.as_str())?;
    plugin.set("name", info.manifest.name.as_str())?;
    plugin.set("version", info.manifest.version.to_string())?;
    n.set("plugin", plugin)?;

    let st = state.clone();
    n.set(
        "log",
        Function::new(ctx.clone(), move |level: String, message: String| {
            let lvl = LogLevel::parse(&level).unwrap_or(LogLevel::Info);
            lock(&st).log(lvl, message);
        })?,
    )?;
    n.set(
        "utf8Encode",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, s: String| {
            TypedArray::<u8>::new_copy(ctx, s.as_bytes())
        })?,
    )?;
    n.set(
        "utf8Decode",
        Function::new(ctx.clone(), |bytes: TypedArray<'js, u8>| -> String {
            copy_typed_array_bytes(&bytes)
                .map(|v| String::from_utf8_lossy(&v).into_owned())
                .unwrap_or_default()
        })?,
    )?;
    n.set(
        "base64Decode",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, input: String| match decode_base64(&input) {
                Ok(bytes) => TypedArray::<u8>::new_copy(ctx, &bytes),
                Err(msg) => Err(Exception::throw_message(&ctx, &msg)),
            },
        )?,
    )?;
    n.set(
        "sha256",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, bytes: TypedArray<'js, u8>| -> rquickjs::Result<TypedArray<'js, u8>> {
                let data = copy_typed_array_bytes(&bytes).unwrap_or_default();
                let digest = ring::digest::digest(&ring::digest::SHA256, &data);
                TypedArray::<u8>::new_copy(ctx, digest.as_ref())
            },
        )?,
    )?;
    n.set(
        "base64Encode",
        Function::new(ctx.clone(), |bytes: TypedArray<'js, u8>| -> String {
            copy_typed_array_bytes(&bytes)
                .map(|v| encode_base64(&v))
                .unwrap_or_default()
        })?,
    )?;
    n.set(
        "urlParse",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, input: String, base: Option<String>| -> rquickjs::Result<Object<'js>> {
                let parsed = match base {
                    Some(b) => url::Url::parse(&b).and_then(|b| b.join(&input)),
                    None => url::Url::parse(&input),
                };
                match parsed {
                    Ok(u) => url_parts(&ctx, &u),
                    Err(e) => Err(Exception::throw_type(
                        &ctx,
                        &format!("Invalid URL {input:?}: {e}"),
                    )),
                }
            },
        )?,
    )?;
    n.set(
        "urlSet",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>,
             href: String,
             prop: String,
             value: String|
             -> rquickjs::Result<Object<'js>> {
                use url::quirks;
                let mut u = url::Url::parse(&href)
                    .map_err(|e| Exception::throw_type(&ctx, &format!("Invalid URL: {e}")))?;
                let res = match prop.as_str() {
                    "href" => quirks::set_href(&mut u, &value).map_err(|e| e.to_string()),
                    "protocol" => quirks::set_protocol(&mut u, &value).map_err(|_| String::new()),
                    "username" => quirks::set_username(&mut u, &value).map_err(|_| String::new()),
                    "password" => quirks::set_password(&mut u, &value).map_err(|_| String::new()),
                    "host" => quirks::set_host(&mut u, &value).map_err(|_| String::new()),
                    "hostname" => quirks::set_hostname(&mut u, &value).map_err(|_| String::new()),
                    "port" => quirks::set_port(&mut u, &value).map_err(|_| String::new()),
                    "pathname" => {
                        quirks::set_pathname(&mut u, &value);
                        Ok(())
                    }
                    "search" => {
                        quirks::set_search(&mut u, &value);
                        Ok(())
                    }
                    "hash" => {
                        quirks::set_hash(&mut u, &value);
                        Ok(())
                    }
                    other => Err(format!("unknown URL property {other}")),
                };
                match res {
                    // Setters other than href ignore invalid values, as browsers do.
                    Err(msg) if prop == "href" || !msg.is_empty() => Err(Exception::throw_type(
                        &ctx,
                        &format!("Invalid URL {value:?}: {msg}"),
                    )),
                    _ => url_parts(&ctx, &u),
                }
            },
        )?,
    )?;
    n.set(
        "formParse",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, s: String| -> rquickjs::Result<Array<'js>> {
                let out = Array::new(ctx.clone())?;
                for (i, (k, v)) in url::form_urlencoded::parse(s.as_bytes()).enumerate() {
                    let pair = Array::new(ctx.clone())?;
                    pair.set(0, k.as_ref())?;
                    pair.set(1, v.as_ref())?;
                    out.set(i, pair)?;
                }
                Ok(out)
            },
        )?,
    )?;
    n.set(
        "formSerialize",
        Function::new(
            ctx.clone(),
            |list: Array<'js>| -> rquickjs::Result<String> {
                let mut ser = url::form_urlencoded::Serializer::new(String::new());
                for pair in list.iter::<Array>() {
                    let pair = pair?;
                    let k: String = pair.get(0)?;
                    let v: String = pair.get(1)?;
                    ser.append_pair(&k, &v);
                }
                Ok(ser.finish())
            },
        )?,
    )?;
    Ok(())
}

fn url_parts<'js>(ctx: &Ctx<'js>, u: &url::Url) -> rquickjs::Result<Object<'js>> {
    use url::quirks;
    let o = Object::new(ctx.clone())?;
    o.set("href", quirks::href(u))?;
    o.set("origin", quirks::origin(u))?;
    o.set("protocol", quirks::protocol(u))?;
    o.set("username", quirks::username(u))?;
    o.set("password", quirks::password(u))?;
    o.set("host", quirks::host(u))?;
    o.set("hostname", quirks::hostname(u))?;
    o.set("port", quirks::port(u))?;
    o.set("pathname", quirks::pathname(u))?;
    o.set("search", quirks::search(u))?;
    o.set("hash", quirks::hash(u))?;
    Ok(o)
}

/// The registry the `Plugin` class reports to, and `loadData` / `saveData`.
fn install_plugin_natives<'js>(
    ctx: &Ctx<'js>,
    n: &Object<'js>,
    info: &Arc<PluginInfo>,
    state: &Arc<Mutex<HostState>>,
) -> rquickjs::Result<()> {
    let inf = info.clone();
    n.set(
        "register",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, spec: Object<'js>| -> rquickjs::Result<()> {
                let world_name: String = spec.get("world")?;
                let world = World::parse(&world_name)
                    .ok_or_else(|| throw(&ctx, format!("unknown world {world_name:?}")))?;
                let id: String = spec.get("id")?;
                let id = ExtensionId::try_from(id).map_err(|e| throw(&ctx, e))?;
                let format = match spec.get::<_, Option<String>>("format")? {
                    Some(f) => Some(
                        PixelFormat::parse(&f)
                            .ok_or_else(|| throw(&ctx, format!("unknown pixel format {f:?}")))?,
                    ),
                    None => None,
                };
                let p = &inf.manifest.permissions;
                let needs = match world {
                    World::Sink if !p.capture => Some(("a sink receives captures", "capture")),
                    World::Enricher if !p.program => {
                        Some(("an enricher reads program info", "program"))
                    }
                    _ => None,
                };
                if let Some((why, permission)) = needs {
                    return Err(throw(
                        &ctx,
                        format!("{why}, so the manifest must set permissions.{permission}"),
                    ));
                }
                let ext = Extension {
                    id,
                    world,
                    label: spec.get("label")?,
                    description: spec.get("description")?,
                    format,
                    hotkeys: spec.get("hotkeys")?,
                };
                inf.edit_registry(|r| {
                    r.items
                        .retain(|e| !(e.world == ext.world && e.id == ext.id));
                    r.items.push(ext);
                });
                Ok(())
            },
        )?,
    )?;
    let inf = info.clone();
    n.set(
        "unregister",
        Function::new(ctx.clone(), move |world: String, id: String| {
            inf.edit_registry(|r| {
                r.items
                    .retain(|e| !(e.world.as_str() == world && e.id.as_str() == id));
            });
        })?,
    )?;
    let inf = info.clone();
    n.set(
        "subscribe",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, kind: String, on: bool| -> rquickjs::Result<()> {
                let kind: HookEventKind = serde_json::from_value(serde_json::Value::String(kind))
                    .map_err(|e| throw(&ctx, e))?;
                inf.edit_registry(|r| {
                    if on {
                        r.events.insert(kind);
                    } else {
                        r.events.remove(&kind);
                    }
                });
                Ok(())
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "loadData",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            lock(&st).load_data().map_err(|e| throw(&ctx, e))
        })?,
    )?;
    let st = state.clone();
    n.set(
        "saveData",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, text: String| {
            lock(&st).save_data(&text).map_err(|e| throw(&ctx, e))
        })?,
    )?;
    Ok(())
}

/// Timers and `fetch`: they queue work on the instance's [`Events`] and return at once.
fn install_async_natives<'js>(
    ctx: &Ctx<'js>,
    n: &Object<'js>,
    state: &Arc<Mutex<HostState>>,
    events: EventsHandle,
) -> rquickjs::Result<()> {
    let st = state.clone();
    let ev = events.clone();
    n.set(
        "timerSet",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, ms: f64, repeat: bool| -> rquickjs::Result<()> {
                lock(&st)
                    .gate(true, if repeat { "setInterval" } else { "setTimeout" }, "")
                    .map_err(|e| throw(&ctx, e))?;
                const MAX_TIMER_MS: f64 = i32::MAX as f64;
                let ms = if ms.is_finite() && ms > 0.0 {
                    ms.min(MAX_TIMER_MS)
                } else {
                    0.0
                };
                ev.lock()
                    .set_timer(id, Duration::from_secs_f64(ms / 1000.0), repeat);
                Ok(())
            },
        )?,
    )?;
    let ev = events.clone();
    n.set(
        "timerClear",
        Function::new(ctx.clone(), move |id: u32| ev.lock().clear_timer(id))?,
    )?;
    let st = state.clone();
    let ev = events;
    n.set(
        "fetch",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, req: Object<'js>| -> rquickjs::Result<f64> {
                let method_str: String = req.get("method")?;
                let method = Method::parse(&method_str).ok_or_else(|| {
                    throw(&ctx, format!("unsupported HTTP method {method_str:?}"))
                })?;
                let url: String = req.get("url")?;
                let headers = header_pairs(&req.get::<_, Value>("headers")?)?;
                let body = match req.get::<_, Value>("body")? {
                    v if v.is_undefined() || v.is_null() => None,
                    v => Some(value_to_bytes(&ctx, v)?),
                };
                let timeout_ms =
                    opt_ms(req.get::<_, f64>("timeoutMs")?).map(|d| d.as_millis() as u64);
                let request = Request {
                    method,
                    url,
                    headers,
                    body,
                    timeout_ms,
                };
                let (timeout, shared) = {
                    let mut st = lock(&st);
                    let timeout = st.http_check(&request).map_err(|e| throw(&ctx, e))?;
                    (timeout, st.plugin.shared.clone())
                };
                let done = ev.lock().start_op();
                let op = done.op();
                let pool = shared.clone();
                pool.io.submit(move || {
                    let result = crate::host_api::http_perform(&shared.http, request, timeout)
                        .map_err(|e| e.to_string());
                    done.finish(result);
                });
                Ok(op as f64)
            },
        )?,
    )?;
    Ok(())
}

fn install_host_natives<'js>(
    ctx: &Ctx<'js>,
    n: &Object<'js>,
    state: Arc<Mutex<HostState>>,
) -> rquickjs::Result<()> {
    // storage
    let st = state.clone();
    n.set(
        "storageGet",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<Value<'js>> {
                match lock(&st).storage_get(&key) {
                    Ok(Some(bytes)) => Ok(TypedArray::<u8>::new_copy(ctx, &bytes)?.into_value()),
                    Ok(None) => Ok(Value::new_null(ctx)),
                    Err(e) => Err(throw(&ctx, e)),
                }
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "storageSet",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: String, value: Value<'js>| -> rquickjs::Result<()> {
                let bytes = value_to_bytes(&ctx, value)?;
                lock(&st)
                    .storage_set(&key, &bytes)
                    .map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "storageDelete",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, key: String| {
            lock(&st).storage_delete(&key).map_err(|e| throw(&ctx, e))
        })?,
    )?;
    let st = state.clone();
    n.set(
        "storageList",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, prefix: String| {
            lock(&st).storage_list(&prefix).map_err(|e| throw(&ctx, e))
        })?,
    )?;
    let st = state.clone();
    n.set(
        "storageClear",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            lock(&st)
                .storage_clear()
                .map(|n| n as u32)
                .map_err(|e| throw(&ctx, e))
        })?,
    )?;

    // websocket
    let st = state.clone();
    n.set(
        "wsConnect",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, url: String, headers: Value<'js>, timeout: f64| {
                let headers = header_pairs(&headers)?;
                lock(&st)
                    .ws_connect(&url, headers, opt_ms(timeout))
                    .map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "wsSend",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handle: u32, data: Value<'js>| -> rquickjs::Result<()> {
                let msg = match data.as_string() {
                    Some(s) => WsMessage::Text(s.to_string()?),
                    None => WsMessage::Binary(value_to_bytes(&ctx, data)?),
                };
                lock(&st).ws_send(handle, msg).map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "wsRecv",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handle: u32, timeout: f64| -> rquickjs::Result<Value<'js>> {
                let got = lock(&st)
                    .ws_recv(handle, opt_ms(timeout))
                    .map_err(|e| throw(&ctx, e))?;
                let Some(msg) = got else {
                    return Ok(Value::new_null(ctx));
                };
                let o = Object::new(ctx.clone())?;
                match msg {
                    WsMessage::Text(t) => {
                        o.set("type", "text")?;
                        o.set("data", t)?;
                    }
                    WsMessage::Binary(b) => {
                        o.set("type", "binary")?;
                        o.set("data", TypedArray::<u8>::new_copy(ctx.clone(), &b)?)?;
                    }
                    WsMessage::Closed { code, reason } => {
                        o.set("type", "close")?;
                        o.set("code", code.map(u32::from))?;
                        o.set("reason", reason)?;
                    }
                }
                Ok(o.into_value())
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "wsClose",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, handle: u32| {
            lock(&st).ws_close(handle).map_err(|e| throw(&ctx, e))
        })?,
    )?;
    let st = state.clone();
    n.set(
        "wsIsOpen",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, handle: u32| {
            lock(&st).ws_is_open(handle).map_err(|e| throw(&ctx, e))
        })?,
    )?;

    // ipc
    let st = state.clone();
    n.set(
        "ipcConnect",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, target: String, timeout: f64| {
                lock(&st)
                    .ipc_connect(&target, opt_ms(timeout))
                    .map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "ipcWrite",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handle: u32, data: Value<'js>| -> rquickjs::Result<u32> {
                let bytes = value_to_bytes(&ctx, data)?;
                lock(&st)
                    .ipc_write(handle, &bytes)
                    .map(|n| n as u32)
                    .map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "ipcRead",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  handle: u32,
                  max: f64,
                  timeout: f64|
                  -> rquickjs::Result<Value<'js>> {
                let max = if max.is_finite() && max >= 1.0 {
                    max as usize
                } else {
                    65536
                };
                match lock(&st)
                    .ipc_read(handle, max, opt_ms(timeout))
                    .map_err(|e| throw(&ctx, e))?
                {
                    Some(bytes) => Ok(TypedArray::<u8>::new_copy(ctx, &bytes)?.into_value()),
                    None => Ok(Value::new_null(ctx)),
                }
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "ipcClose",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, handle: u32| {
            lock(&st).ipc_close(handle).map_err(|e| throw(&ctx, e))
        })?,
    )?;
    let st = state.clone();
    n.set(
        "ipcIsOpen",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, handle: u32| {
            lock(&st).ipc_is_open(handle).map_err(|e| throw(&ctx, e))
        })?,
    )?;

    // guide
    let st = state.clone();
    n.set(
        "guide",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  op: String,
                  id: f64,
                  query: String,
                  limit: f64|
                  -> rquickjs::Result<String> {
                let limit = if limit.is_finite() && limit >= 0.0 {
                    (limit as usize).min(MAX_GUIDE_RESULTS)
                } else {
                    50
                };
                let mut s = lock(&st);
                let json = match op.as_str() {
                    "services" => s.guide_services().map(|v| serde_json::to_string(&v)),
                    "now-next" => s.guide_now_next().map(|v| serde_json::to_string(&v)),
                    "programs" => {
                        let id = js_u64(id).ok_or_else(|| {
                            throw(
                                &ctx,
                                "guide.programs: serviceId must be a non-negative integer",
                            )
                        })?;
                        s.guide_programs(id, limit)
                            .map(|v| serde_json::to_string(&v))
                    }
                    "search" => s
                        .guide_search(&query, limit)
                        .map(|v| serde_json::to_string(&v)),
                    other => Err(format!("unknown guide query {other}")),
                };
                json.map_err(|e| throw(&ctx, e))?
                    .map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;

    // ui, clipboard, player
    let st = state.clone();
    n.set(
        "notify",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, level: String, message: String| {
                let level = NotifyLevel::parse(&level).unwrap_or_default();
                lock(&st).notify(level, message).map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "copyText",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, text: String| {
            lock(&st).copy_text(text).map_err(|e| throw(&ctx, e))
        })?,
    )?;
    let st = state.clone();
    n.set(
        "saveFile",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  name: String,
                  content: Value<'js>,
                  mime: Option<String>|
                  -> rquickjs::Result<()> {
                let bytes = value_to_bytes(&ctx, content)?;
                lock(&st)
                    .save_file(name, bytes, mime)
                    .map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state.clone();
    n.set(
        "player",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, name: String, arg: f64| -> rquickjs::Result<()> {
                let need_u64 = |what: &str| {
                    js_u64(arg).ok_or_else(|| {
                        throw(
                            &ctx,
                            format!("marin.player.{what}: expected a non-negative integer"),
                        )
                    })
                };
                let command = match name.as_str() {
                    "pause" => PlayerCommand::Pause,
                    "resume" => PlayerCommand::Resume,
                    "toggle-pause" => PlayerCommand::TogglePause,
                    "seek-ms" => PlayerCommand::SeekMs(need_u64("seekMs")?),
                    "seek-relative-ms" => {
                        if !arg.is_finite() || arg.fract() != 0.0 || arg.abs() > 9.007e15 {
                            return Err(throw(
                                &ctx,
                                "marin.player.seekRelativeMs: expected an integer",
                            ));
                        }
                        PlayerCommand::SeekRelativeMs(arg as i64)
                    }
                    "next-chapter" => PlayerCommand::NextChapter,
                    "prev-chapter" => PlayerCommand::PrevChapter,
                    "next-channel" => PlayerCommand::NextChannel,
                    "prev-channel" => PlayerCommand::PrevChannel,
                    "tune-service" => PlayerCommand::TuneService(need_u64("tune")?),
                    "capture" => PlayerCommand::Capture,
                    "toggle-recording" => PlayerCommand::ToggleRecording,
                    "refresh-chapters" => PlayerCommand::RefreshChapters,
                    "refresh-enrichment" => PlayerCommand::RefreshEnrichment,
                    other => return Err(throw(&ctx, format!("unknown player command {other}"))),
                };
                lock(&st).player(command).map_err(|e| throw(&ctx, e))
            },
        )?,
    )?;
    let st = state;
    n.set(
        "openUrl",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, url: String| {
            lock(&st)
                .player(PlayerCommand::OpenUrl(url))
                .map_err(|e| throw(&ctx, e))
        })?,
    )?;
    Ok(())
}

/// A JS number that is a whole, non-negative, exactly representable integer.
fn js_u64(v: f64) -> Option<u64> {
    (v.is_finite() && v >= 0.0 && v.fract() == 0.0 && v <= 9_007_199_254_740_991.0)
        .then_some(v as u64)
}

fn header_pairs(value: &Value<'_>) -> rquickjs::Result<Vec<(String, String)>> {
    let mut headers = Vec::new();
    if let Some(arr) = value.as_array() {
        for entry in arr.iter::<Array>() {
            let pair = entry?;
            headers.push((pair.get(0)?, pair.get(1)?));
        }
    } else if let Some(obj) = value.as_object() {
        for prop in obj.props::<String, String>() {
            headers.push(prop?);
        }
    }
    Ok(headers)
}

fn copy_typed_array_bytes(ta: &TypedArray<'_, u8>) -> Option<Vec<u8>> {
    // SAFETY: No JavaScript executes while the borrowed slice is alive; we copy it immediately.
    unsafe { ta.as_bytes() }.map(|slice| slice.to_vec())
}

fn value_to_bytes<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Vec<u8>> {
    if let Some(s) = value.as_string() {
        return Ok(s.to_string()?.into_bytes());
    }
    if let Some(obj) = value.into_object()
        && let Some(ta) = obj.as_typed_array::<u8>()
        && let Some(bytes) = copy_typed_array_bytes(ta)
    {
        return Ok(bytes);
    }
    Err(Exception::throw_type(
        ctx,
        "expected a Uint8Array or string",
    ))
}

fn frame_to_js<'js>(ctx: &Ctx<'js>, frame: &Frame) -> rquickjs::Result<Object<'js>> {
    let obj = Object::new(ctx.clone())?;
    obj.set("width", frame.width)?;
    obj.set("height", frame.height)?;
    obj.set("format", frame.format.as_str())?;
    let planes = Array::new(ctx.clone())?;
    for (i, p) in frame.planes.iter().enumerate() {
        let p_obj = Object::new(ctx.clone())?;
        p_obj.set("data", TypedArray::<u8>::new_copy(ctx.clone(), &p.data)?)?;
        p_obj.set("stride", p.stride)?;
        planes.set(i, p_obj)?;
    }
    obj.set("planes", planes)?;
    Ok(obj)
}

fn frame_from_js<'js>(obj: &Object<'js>) -> Result<Frame, CallError> {
    let bad = |m: &str| CallError::BadOutput(m.to_string());
    let width: u32 = obj
        .get("width")
        .map_err(|_| bad("frame.width missing or invalid"))?;
    let height: u32 = obj
        .get("height")
        .map_err(|_| bad("frame.height missing or invalid"))?;
    let format_str: String = obj
        .get("format")
        .map_err(|_| bad("frame.format missing or invalid"))?;
    let format = PixelFormat::parse(&format_str)
        .ok_or_else(|| CallError::BadOutput(format!("unknown pixel format {format_str:?}")))?;
    let planes_arr: Array = obj
        .get("planes")
        .map_err(|_| bad("frame.planes missing or not an array"))?;
    let mut planes = Vec::with_capacity(planes_arr.len());
    for item in planes_arr.iter::<Object>() {
        let p_obj = item.map_err(|_| bad("frame.planes element must be an object"))?;
        let stride: u32 = p_obj
            .get("stride")
            .map_err(|_| bad("plane.stride missing or invalid"))?;
        let ta: TypedArray<u8> = p_obj
            .get("data")
            .map_err(|_| bad("plane.data must be a Uint8Array"))?;
        let data =
            copy_typed_array_bytes(&ta).ok_or_else(|| bad("plane.data Uint8Array is detached"))?;
        planes.push(Plane { data, stride });
    }
    Ok(Frame {
        width,
        height,
        format,
        planes,
    })
}

fn capture_to_js<'js>(ctx: &Ctx<'js>, capture: &Capture) -> rquickjs::Result<Object<'js>> {
    let obj = Object::new(ctx.clone())?;
    obj.set("path", capture.path.as_str())?;
    obj.set("mime", capture.mime.as_str())?;
    obj.set(
        "data",
        TypedArray::<u8>::new_copy(ctx.clone(), &capture.data)?,
    )?;
    obj.set("meta", to_js(ctx, &capture.meta)?)?;
    Ok(obj)
}

fn classify_js_error<'js>(
    ctx: &Ctx<'js>,
    err: JsError,
    state: &Arc<Mutex<HostState>>,
    timed_out: &Arc<AtomicBool>,
) -> CallError {
    if timed_out.load(Ordering::Relaxed) {
        let _ = ctx.catch();
        return CallError::Timeout;
    }
    if let Some(denied) = lock(state).denied.take() {
        let _ = ctx.catch();
        return CallError::Denied(denied);
    }
    if matches!(err, JsError::Allocation) {
        let _ = ctx.catch();
        return CallError::OutOfMemory;
    }
    let msg = describe_error(ctx, err);
    if msg.to_ascii_lowercase().contains("out of memory") {
        return CallError::OutOfMemory;
    }
    CallError::Trap(msg)
}

/// The exception's message plus where it was thrown, such as `boom (at main.js:12:11)`.
fn describe_error<'js>(ctx: &Ctx<'js>, err: JsError) -> String {
    if matches!(err, JsError::Exception) {
        let caught = ctx.catch();
        if let Some(exc) = caught.as_exception() {
            let message = exc.message().unwrap_or_default();
            let location = exc.stack().as_deref().and_then(top_frame);
            return match (message.is_empty(), location) {
                (false, Some(at)) => format!("{message} (at {at})"),
                (false, None) => message,
                (true, Some(at)) => format!("exception at {at}"),
                (true, None) => "exception".into(),
            };
        }
        if let Some(s) = caught.as_string()
            && let Ok(text) = s.to_string()
        {
            return text;
        }
        if let Some(text) = ctx
            .json_stringify(caught)
            .ok()
            .flatten()
            .and_then(|s| s.to_string().ok())
        {
            return format!("threw {text}");
        }
    }
    err.to_string()
}

/// The first frame of a QuickJS stack in plugin code: `    at f (main.js:3:9)` → `main.js:3:9`.
/// Native frames and marin's own scripts (the preludes, other evaluated scripts) are skipped;
/// when only those are left, the first of marin's frames is better than nothing.
fn top_frame(stack: &str) -> Option<String> {
    let mut frames = stack.lines().filter_map(|line| {
        let rest = line.trim().strip_prefix("at ")?;
        let loc = match (rest.rfind('('), rest.rfind(')')) {
            (Some(a), Some(b)) if a < b => &rest[a + 1..b],
            _ => rest,
        };
        (!loc.is_empty() && loc != "native").then_some(loc)
    });
    let first = frames.next()?;
    let is_marin = |loc: &str| {
        loc.starts_with("__marin_")
            || loc.starts_with("marin:")
            || loc.starts_with("eval_script")
            || loc.starts_with("<eval>")
    };
    let pick = if is_marin(first) {
        frames.find(|loc| !is_marin(loc)).unwrap_or(first)
    } else {
        first
    };
    Some(pick.to_string())
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut padding = false;

    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding = true;
            continue;
        }
        if padding {
            return Err("invalid base64: non-padding character after '='".into());
        }
        let val: u32 = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a' + 26) as u32,
            b'0'..=b'9' => (byte - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 byte: 0x{byte:02x}")),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_frame_skips_native_ones() {
        let stack =
            "    at parse (native)\n    at process (main.js:12:11)\n    at <eval> (main.js:30)\n";
        assert_eq!(top_frame(stack).as_deref(), Some("main.js:12:11"));
        assert_eq!(top_frame("no frames"), None);
    }

    #[test]
    fn the_top_frame_skips_marin_scripts() {
        let stack = "    at setJson (__marin_host_prelude.js:31:13)\n    at <anonymous> (eval_script:4)\n    at run (main.ts:42:7)\n";
        assert_eq!(top_frame(stack).as_deref(), Some("main.ts:42:7"));
        assert_eq!(
            top_frame("    at f (__marin_pure_prelude.js:2:1)\n").as_deref(),
            Some("__marin_pure_prelude.js:2:1")
        );
    }
}
