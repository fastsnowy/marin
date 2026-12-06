//! QuickJS runtime for marin plugins: one isolated JS runtime + context per live plugin
//! instance, memory cap and wall-clock interrupt limits on every call, and crash isolation
//! (a throwing / timed-out / OOM instance is dropped and rebuilt on the next call).
//!
//! A plugin module must `export default { ... }` an object holding optional `configure(settings)`
//! and `dispose()` functions plus one collection per world (`processors`, `enrichers`, `sinks`,
//! `overlays`, `panels`, `commands`, `hooks`, `chapters`), each mapping extension ids to objects
//! with that world's functions. Functions are called with the extension object as `this`; an
//! `async` function's promise is run to completion within the same call.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::function::Args;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{
    Array, Context as JsContext, Ctx, Error as JsError, Exception, Function, Module, Object,
    Runtime as JsRuntime, TypedArray, Value,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::CallError;
use crate::host_api::{HostState, PluginInfo};
use crate::manifest::{ExtensionId, Manifest, World};
use crate::types::{
    Capture, ChapterInfo, Enrichment, Frame, LogLevel, MediaInfo, Method, NotifyLevel, OverlayItem,
    PanelView, PixelFormat, Plane, PlayerCommand, PlayerContext, PluginEvent, ProgramInfo, Request,
    WsMessage,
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
/// Built-in ES module specifier and compiled source for `marin-plugin-sdk`.
const MARIN_PLUGIN_SDK_NAME: &str = "marin-plugin-sdk";
const MARIN_PLUGIN_SDK_JS: &str = include_str!("../vendor/marin-plugin-sdk.js");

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
  apiVersion: 1,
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

const http = {
  request(req) {
    if (req === null || typeof req !== "object") throw new TypeError("marin.http.request expects an object");
    let url = String(req.url);
    if (req.query != null) {
      const u = new URL(url);
      for (const [k, v] of Object.entries(req.query)) {
        if (v == null) continue;
        for (const x of Array.isArray(v) ? v : [v]) u.searchParams.append(k, String(x));
      }
      url = u.href;
    }
    const headers = pairs(req.headers);
    let body = req.body == null ? undefined : bytes(req.body, "body");
    if (req.json !== undefined) {
      if (body !== undefined) throw new TypeError("marin.http.request: pass body or json, not both");
      body = JSON.stringify(req.json);
      if (!headers.some(([k]) => k.toLowerCase() === "content-type")) {
        headers.push(["content-type", "application/json; charset=utf-8"]);
      }
    }
    const raw = N.http({ method: req.method == null ? "GET" : String(req.method), url, headers, body, timeoutMs: ms(req.timeoutMs) });
    const merged = {};
    for (const [k, v] of raw.headers) {
      const key = k.toLowerCase();
      merged[key] = key in merged ? `${merged[key]}, ${v}` : v;
    }
    return {
      status: raw.status,
      ok: raw.status >= 200 && raw.status < 300,
      headers: merged,
      rawHeaders: raw.headers,
      body: raw.body,
      text() { return new TextDecoder().decode(this.body); },
      json() { return JSON.parse(new TextDecoder().decode(this.body)); },
    };
  },
};
for (const m of ["get", "head", "post", "put", "patch", "delete"]) {
  http[m] = (url, opts = {}) => http.request({ ...opts, method: m.toUpperCase(), url });
}
marin.http = http;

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
        self.timed_out.store(false, Ordering::Relaxed);
        let now_ns = self.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let budget_ns = budget.as_nanos().min(u64::MAX as u128) as u64;
        self.deadline_ns
            .store(now_ns.saturating_add(budget_ns), Ordering::Relaxed);
        DeadlineGuard {
            deadline_ns: self.deadline_ns.clone(),
        }
    }

    /// Calls the plugin's `dispose()` if it has one, briefly, ignoring what happens.
    fn dispose(&self) {
        let _guard = self.begin(DISPOSE_BUDGET, true);
        self.ctx.with(|ctx| {
            let Ok(plugin) = ctx.globals().get::<_, Object>("__marin_plugin") else {
                return;
            };
            if let Ok(f) = plugin.get::<_, Function>("dispose") {
                let res = call_this(&ctx, &f, &plugin, |_| Ok(()));
                if res.is_err() {
                    let _ = ctx.catch();
                }
            }
        });
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .close_all();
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
    /// Source read on first use.
    source: Option<String>,
    /// Instantiated and configured on first use; dropped after a trap or settings change.
    live: Option<Live>,
    /// JSON object passed to `configure`.
    settings: String,
}

/// A loaded plugin. Calls into it are serialized; different plugins run independently.
pub(crate) struct Plugin {
    pub(crate) info: Arc<PluginInfo>,
    slot: Mutex<Slot>,
}

impl Plugin {
    pub(crate) fn new(info: PluginInfo, settings: String) -> Self {
        Plugin {
            info: Arc::new(info),
            slot: Mutex::new(Slot {
                source: None,
                live: None,
                settings,
            }),
        }
    }

    pub(crate) fn manifest(&self) -> &Manifest {
        &self.info.manifest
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

    /// Disposes the live instance; the next call re-instantiates with these settings.
    pub(crate) fn set_settings(&self, settings: String) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        slot.settings = settings;
        retire(&mut slot);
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
        match self.info.manifest.extension(ext) {
            Some(e) if e.world == world => Ok(()),
            Some(e) => Err(CallError::Plugin(format!(
                "extension {ext} is a {}, not a {world}",
                e.world
            ))),
            None => Err(CallError::Plugin(format!("no extension {ext}"))),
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
        let what = format!("{}.{ext}.{method}", world.collection());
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

    pub(crate) fn accepts(&self, ext: &ExtensionId) -> Result<Vec<PixelFormat>, CallError> {
        let id = ext.as_str().to_string();
        self.invoke(
            ext,
            World::Processor,
            "accepts",
            self.limits().call_time,
            false,
            |ctx, a| a.push_arg(self.base_ctx(ctx, &id)?),
            |_, val| {
                let arr = val.into_array().ok_or_else(|| {
                    CallError::BadOutput("accepts() must return an array of pixel formats".into())
                })?;
                let mut out = Vec::new();
                for item in arr.iter::<Value>() {
                    let s = item
                        .ok()
                        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
                    if let Some(fmt) = s.as_deref().and_then(PixelFormat::parse) {
                        out.push(fmt);
                    }
                }
                Ok(out)
            },
        )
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
        let what = format!("processors.{id}.process");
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
        let id = ext.as_str().to_string();
        let has_handler = self.call(
            "panel lookup",
            self.limits().call_time,
            true,
            |_, plugin| {
                let target = extension_object(plugin, World::Panel, ext.as_str())?;
                Ok(Ok(target.get::<_, Function>("onAction").is_ok()))
            },
        )?;
        if !has_handler {
            return Err(CallError::Plugin(format!(
                "panel {ext} has no onAction to handle {action_id:?}"
            )));
        }
        self.invoke(
            ext,
            World::Panel,
            "onAction",
            self.limits().sink_time,
            true,
            |ctx, a| {
                a.push_arg(action_id)?;
                match payload {
                    Some(p) => a.push_arg(to_js(ctx, p)?)?,
                    None => a.push_arg(Value::new_null(ctx.clone()))?,
                }
                a.push_arg(self.player_ctx(ctx, &id, player)?)
            },
            |_, _| Ok(()),
        )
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

    pub(crate) fn on_event(
        &self,
        ext: &ExtensionId,
        event: &PluginEvent,
        player: &PlayerContext,
    ) -> Result<(), CallError> {
        let id = ext.as_str().to_string();
        let redacted;
        let event = if self.sees_program() {
            event
        } else {
            redacted = event.without_program();
            &redacted
        };
        self.invoke(
            ext,
            World::Hook,
            "onEvent",
            self.limits().sink_time,
            true,
            |ctx, a| {
                a.push_arg(to_js(ctx, event)?)?;
                a.push_arg(self.player_ctx(ctx, &id, player)?)
            },
            |_, _| Ok(()),
        )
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
        if let Err(err) = &result {
            self.info.log(LogLevel::Error, format!("{what}: {err}"));
            // Reset the JS instance on traps, timeouts, or OOM so future calls start clean.
            if matches!(
                err,
                CallError::Trap(_) | CallError::Timeout | CallError::OutOfMemory
            ) {
                slot.live = None;
            }
        }
        result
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
        let source = match &slot.source {
            Some(s) => s.clone(),
            None => {
                let entry_path = &self.info.manifest.entry;
                let mut s = std::fs::read_to_string(entry_path)
                    .map_err(|e| CallError::Load(format!("{}: {e}", entry_path.display())))?;
                if crate::typescript::is_typescript(entry_path) {
                    let name = entry_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("plugin.ts");
                    s = crate::typescript::strip_types(&s, name).map_err(CallError::Load)?;
                }
                slot.source = Some(s.clone());
                s
            }
        };

        let rt = JsRuntime::new()
            .map_err(|e| CallError::Load(format!("QuickJS runtime init failed: {e}")))?;
        rt.set_memory_limit(self.limits().memory_bytes);
        rt.set_max_stack_size(MAX_STACK_BYTES);
        rt.set_loader(BuiltinSdkResolver, BuiltinSdkLoader);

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
        let live = Live {
            _rt: rt,
            ctx,
            state: state.clone(),
            epoch,
            deadline_ns,
            timed_out: timed_out.clone(),
        };
        let _guard = live.begin(self.limits().call_time, true);

        let manifest = &self.info.manifest;
        let module_name = manifest
            .entry
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plugin.js")
            .to_string();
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
            install_api(&ctx, &self.info, state.clone()).map_err(|e| {
                CallError::Load(format!("install host api: {}", describe_error(&ctx, e)))
            })?;

            let module = Module::declare(ctx.clone(), module_name, source)
                .map_err(|e| load_err(&ctx, "syntax/module error", e))?;
            let (evaluated, promise) =
                module.eval().map_err(|e| load_err(&ctx, "eval error", e))?;
            promise
                .finish::<()>()
                .map_err(|e| load_err(&ctx, "module init error", e))?;
            let ns = evaluated
                .namespace()
                .map_err(|e| CallError::Load(format!("namespace: {}", describe_error(&ctx, e))))?;
            let plugin = match ns.get::<_, Value>("default") {
                Ok(v) if v.is_object() && !v.is_function() => {
                    v.into_object().expect("checked is_object")
                }
                _ => {
                    return Err(CallError::Load(
                        "the plugin must `export default { ... }` an object".into(),
                    ));
                }
            };
            check_required_exports(&plugin, manifest)?;

            if let Ok(configure) = plugin.get::<_, Function>("configure") {
                let settings_val = ctx.json_parse(settings_json.as_bytes()).map_err(|e| {
                    CallError::Load(format!("settings json: {}", describe_error(&ctx, e)))
                })?;
                call_this(&ctx, &configure, &plugin, |a| a.push_arg(settings_val))
                    .map_err(|e| load_err(&ctx, "configure", e))?;
            }

            ctx.globals().set("__marin_plugin", plugin).map_err(|e| {
                CallError::Load(format!("store exports: {}", describe_error(&ctx, e)))
            })?;
            Ok(())
        })?;
        drop(_guard);
        Ok(live)
    }
}

/// Resolves only the built-in `"marin-plugin-sdk"` module; rejects all other imports.
struct BuiltinSdkResolver;

impl Resolver for BuiltinSdkResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        _base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if name == MARIN_PLUGIN_SDK_NAME {
            Ok(MARIN_PLUGIN_SDK_NAME.to_string())
        } else {
            Err(Exception::throw_message(
                ctx,
                &format!(
                    "unsupported import \"{name}\": only built-in \"marin-plugin-sdk\" can be \
                     imported directly; bundle third-party packages into the entry file"
                ),
            ))
        }
    }
}

/// Declares the vendored `"marin-plugin-sdk"` ES module when requested.
struct BuiltinSdkLoader;

impl Loader for BuiltinSdkLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        if name == MARIN_PLUGIN_SDK_NAME {
            Module::declare(ctx.clone(), MARIN_PLUGIN_SDK_NAME, MARIN_PLUGIN_SDK_JS)
        } else {
            Err(Exception::throw_message(
                ctx,
                &format!(
                    "unsupported import \"{name}\": only built-in \"marin-plugin-sdk\" can be \
                     imported directly; bundle third-party packages into the entry file"
                ),
            ))
        }
    }
}

/// Disposes and drops the slot's live instance.
fn retire(slot: &mut Slot) {
    if let Some(live) = slot.live.take() {
        live.dispose();
    }
}

/// Calls `func` with `this` and the arguments `push` adds; a returned promise is run to
/// completion.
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
        Some(p) => match p.finish::<Value>() {
            Err(JsError::WouldBlock) => Err(Exception::throw_message(
                ctx,
                "the returned promise never settled (marin's APIs are synchronous; nothing \
                 else can resolve it)",
            )),
            other => other,
        },
        None => Ok(ret),
    }
}

fn extension_object<'js>(
    plugin: &Object<'js>,
    world: World,
    id: &str,
) -> rquickjs::Result<Object<'js>> {
    let coll: Object = plugin.get(world.collection())?;
    coll.get(id)
}

/// Every `[[extension]]` must be in its world's collection with that world's functions.
fn check_required_exports(plugin: &Object<'_>, manifest: &Manifest) -> Result<(), CallError> {
    for ext in &manifest.extensions {
        let coll_name = ext.world.collection();
        let coll = match plugin.get::<_, Value>(coll_name) {
            Ok(v) if v.is_object() => v.into_object().expect("checked is_object"),
            _ => {
                return Err(CallError::Load(format!(
                    "the default export has no `{coll_name}` object, but the manifest declares \
                     {} extension `{}`",
                    ext.world, ext.id
                )));
            }
        };
        let target = match coll.get::<_, Value>(ext.id.as_str()) {
            Ok(v) if v.is_object() => v.into_object().expect("checked is_object"),
            _ => {
                return Err(CallError::Load(format!(
                    "`{coll_name}[\"{}\"]` is missing from the default export",
                    ext.id
                )));
            }
        };
        for &name in ext.world.required_functions() {
            if target.get::<_, Function>(name).is_err() {
                return Err(CallError::Load(format!(
                    "`{coll_name}[\"{}\"]` has no `{name}` function",
                    ext.id
                )));
            }
        }
    }
    Ok(())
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
) -> rquickjs::Result<()> {
    let n = Object::new(ctx.clone())?;
    install_pure_natives(ctx, &n, info, &state)?;
    install_host_natives(ctx, &n, state)?;
    ctx.globals().set("__marin_native", n)?;
    eval_prelude(ctx, PURE_PRELUDE, PURE_PRELUDE_NAME)?;
    eval_prelude(ctx, HOST_PRELUDE, HOST_PRELUDE_NAME)?;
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

    // http
    let st = state.clone();
    n.set(
        "http",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, req: Object<'js>| -> rquickjs::Result<Object<'js>> {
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
                let resp = lock(&st)
                    .http_request(Request {
                        method,
                        url,
                        headers,
                        body,
                        timeout_ms,
                    })
                    .map_err(|e| throw(&ctx, e))?;
                let out = Object::new(ctx.clone())?;
                out.set("status", resp.status as u32)?;
                let hdrs = Array::new(ctx.clone())?;
                for (i, (k, v)) in resp.headers.iter().enumerate() {
                    let pair = Array::new(ctx.clone())?;
                    pair.set(0, k.as_str())?;
                    pair.set(1, v.as_str())?;
                    hdrs.set(i, pair)?;
                }
                out.set("headers", hdrs)?;
                out.set("body", TypedArray::<u8>::new_copy(ctx.clone(), &resp.body)?)?;
                Ok(out)
            },
        )?,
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
            || loc.starts_with("marin-plugin-sdk:")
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
