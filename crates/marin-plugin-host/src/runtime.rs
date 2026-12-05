//! QuickJS runtime for marin plugins: one isolated JS runtime + context per live plugin
//! instance, memory cap and wall-clock interrupt limits on every call, and crash isolation
//! (a throwing / timed-out / OOM instance is dropped and rebuilt on the next call).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rquickjs::{
    Array, Context as JsContext, Ctx, Error as JsError, Exception, Function, Module, Object,
    Runtime as JsRuntime, TypedArray, Value,
};

use crate::host_api::{HostState, PluginInfo};
use crate::manifest::{ExtensionId, Manifest, World};
use crate::types::{
    Capture, Corner, Enrichment, Frame, LogLevel, Method, OverlayItem, PanelRow, PanelView,
    PixelFormat, Plane, ProgramInfo, Request,
};
use crate::{CallError, Limits};

/// Max QuickJS call stack (2 MiB).
const MAX_STACK_BYTES: usize = 2 << 20;

/// Pure built-in Web-compatible helpers installed in every plugin context (including processors).
const PURE_PRELUDE: &str = r#"
globalThis.TextEncoder = class TextEncoder {
  encode(input = "") {
    return __marin_utf8_encode(String(input));
  }
};
globalThis.TextDecoder = class TextDecoder {
  decode(input) {
    if (input == null) return "";
    if (input instanceof Uint8Array) return __marin_utf8_decode(input);
    if (ArrayBuffer.isView(input)) {
      return __marin_utf8_decode(new Uint8Array(input.buffer, input.byteOffset, input.byteLength));
    }
    if (input instanceof ArrayBuffer) {
      return __marin_utf8_decode(new Uint8Array(input));
    }
    throw new TypeError("TextDecoder.decode expects a TypedArray or ArrayBuffer");
  }
};
globalThis.atob = function atob(b64) {
  const bytes = __marin_base64_decode(String(b64));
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
  return __marin_base64_encode(bytes);
};
"#;

/// Convenience wrappers around native host functions for non-processor plugins.
const HOST_PRELUDE: &str = r#"
globalThis.marin = {
  log(level, message) {
    __marin_log(String(level), String(message));
  },
  storage: {
    get(key) {
      return __marin_storage_get(String(key));
    },
    getText(key) {
      const bytes = __marin_storage_get(String(key));
      return bytes == null ? null : __marin_utf8_decode(bytes);
    },
    set(key, value) {
      const bytes = typeof value === "string" ? __marin_utf8_encode(value) : value;
      __marin_storage_set(String(key), bytes);
    },
  },
  http: {
    request(req) {
      const resp = __marin_http_request(req);
      resp.text = function text() {
        return __marin_utf8_decode(this.body);
      };
      resp.json = function json() {
        return JSON.parse(__marin_utf8_decode(this.body));
      };
      return resp;
    },
  },
};
globalThis.console = {
  debug(...args) { __marin_log("debug", args.map(String).join(" ")); },
  log(...args) { __marin_log("info", args.map(String).join(" ")); },
  info(...args) { __marin_log("info", args.map(String).join(" ")); },
  warn(...args) { __marin_log("warn", args.map(String).join(" ")); },
  error(...args) { __marin_log("error", args.map(String).join(" ")); },
};
"#;

pub(crate) struct Runtime {
    pub(crate) limits: Limits,
}

impl Runtime {
    pub(crate) fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Runtime { limits })
    }
}

struct Live {
    _rt: JsRuntime,
    ctx: JsContext,
    state: Arc<Mutex<HostState>>,
    epoch: Instant,
    deadline_ns: Arc<AtomicU64>,
    timed_out: Arc<AtomicBool>,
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
    runtime: Arc<Runtime>,
    slot: Mutex<Slot>,
}

impl Plugin {
    pub(crate) fn new(info: PluginInfo, settings: String, runtime: Arc<Runtime>) -> Self {
        Plugin {
            info: Arc::new(info),
            runtime,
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

    pub(crate) fn settings(&self) -> String {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .settings
            .clone()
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
        if self.info.manifest.world != World::Processor {
            return Err(CallError::Plugin(world_mismatch()));
        }
        let id = ext.as_str().to_string();
        self.call(self.runtime.limits.call_time, move |ctx, exports| {
            let func: Function = exports.get("accepts")?;
            let val: Value = func.call((id,))?;
            let arr = val
                .into_array()
                .ok_or_else(|| rquickjs::Error::new_from_js("value", "array of pixel formats"))?;
            let mut out = Vec::new();
            for item in arr.iter::<String>() {
                let s = item?;
                if let Some(fmt) = PixelFormat::parse(&s) {
                    out.push(fmt);
                }
            }
            let _ = ctx;
            Ok(Ok(out))
        })
    }

    pub(crate) fn process(&self, ext: &ExtensionId, frame: &Frame) -> Result<Frame, CallError> {
        if self.info.manifest.world != World::Processor {
            return Err(CallError::Plugin(world_mismatch()));
        }
        let id = ext.as_str().to_string();
        self.call(self.runtime.limits.call_time, move |ctx, exports| {
            let func: Function = exports.get("process")?;
            let frame_obj = frame_to_js(&ctx, frame)?;
            let ret: Value = func.call((id, frame_obj.clone()))?;
            let result_obj = if ret.is_undefined() || ret.is_null() {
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
            Ok(frame_from_js(&result_obj))
        })
    }

    pub(crate) fn enrich(
        &self,
        ext: &ExtensionId,
        program: &ProgramInfo,
    ) -> Result<Enrichment, CallError> {
        if self.info.manifest.world != World::Enricher {
            return Err(CallError::Plugin(world_mismatch()));
        }
        let id = ext.as_str().to_string();
        self.call(self.runtime.limits.call_time, move |ctx, exports| {
            let func: Function = exports.get("enrich")?;
            let prog_obj = program_to_js(&ctx, program)?;
            let ret: Value = func.call((id, prog_obj))?;
            Ok(enrichment_from_js(ret))
        })
    }

    pub(crate) fn send(&self, ext: &ExtensionId, capture: &Capture) -> Result<(), CallError> {
        if self.info.manifest.world != World::Sink {
            return Err(CallError::Plugin(world_mismatch()));
        }
        let id = ext.as_str().to_string();
        self.call(self.runtime.limits.sink_time, move |ctx, exports| {
            let func: Function = exports.get("send")?;
            let cap_obj = capture_to_js(&ctx, capture)?;
            let _: Value = func.call((id, cap_obj))?;
            Ok(Ok(()))
        })
    }

    pub(crate) fn render_overlay(
        &self,
        ext: &ExtensionId,
        program: &ProgramInfo,
        elapsed_ms: u64,
    ) -> Result<Vec<OverlayItem>, CallError> {
        if self.info.manifest.world != World::Overlay {
            return Err(CallError::Plugin(world_mismatch()));
        }
        let blank = ProgramInfo::default();
        let prog = if self.info.manifest.permissions.program {
            program
        } else {
            &blank
        };
        let id = ext.as_str().to_string();
        self.call(self.runtime.limits.call_time, move |ctx, exports| {
            let func: Function = exports.get("render")?;
            let prog_obj = program_to_js(&ctx, prog)?;
            let ret: Value = func.call((id, prog_obj, elapsed_ms as f64))?;
            Ok(overlay_items_from_js(ret))
        })
    }

    pub(crate) fn render_panel(
        &self,
        ext: &ExtensionId,
        program: &ProgramInfo,
    ) -> Result<PanelView, CallError> {
        if self.info.manifest.world != World::Panel {
            return Err(CallError::Plugin(world_mismatch()));
        }
        let blank = ProgramInfo::default();
        let prog = if self.info.manifest.permissions.program {
            program
        } else {
            &blank
        };
        let id = ext.as_str().to_string();
        self.call(self.runtime.limits.call_time, move |ctx, exports| {
            let func: Function = exports.get("render")?;
            let prog_obj = program_to_js(&ctx, prog)?;
            let ret: Value = func.call((id, prog_obj))?;
            Ok(panel_view_from_js(ret))
        })
    }

    /// Runs `f` against the live JS instance with a fresh deadline. A trap, timeout, or OOM
    /// drops the instance so the next call starts from a clean one.
    fn call<R>(
        &self,
        budget: Duration,
        f: impl for<'js> FnOnce(Ctx<'js>, Object<'js>) -> rquickjs::Result<Result<R, CallError>>,
    ) -> Result<R, CallError> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.live.is_none() {
            let live = self.instantiate(&mut slot)?;
            slot.live = Some(live);
        }
        let live = slot.live.as_ref().expect("instantiated above");
        {
            let mut st = live.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.denied = None;
        }
        live.timed_out.store(false, Ordering::Relaxed);
        let now_ns = live.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        let budget_ns = budget.as_nanos().min(u64::MAX as u128) as u64;
        live.deadline_ns
            .store(now_ns.saturating_add(budget_ns), Ordering::Relaxed);
        let _guard = DeadlineGuard {
            deadline_ns: live.deadline_ns.clone(),
        };

        let result = live.ctx.with(|ctx| {
            let exports: Object = match ctx.globals().get("__marin_exports") {
                Ok(e) => e,
                Err(e) => return Err(classify_js_error(&ctx, e, &live.state, &live.timed_out)),
            };
            match f(ctx.clone(), exports) {
                Ok(Ok(val)) => Ok(val),
                Ok(Err(err)) => Err(err),
                Err(js_err) => Err(classify_js_error(
                    &ctx,
                    js_err,
                    &live.state,
                    &live.timed_out,
                )),
            }
        });

        match result {
            Ok(v) => Ok(v),
            Err(err) => {
                // Reset the JS instance on traps, timeouts, or OOM so future calls start clean.
                if matches!(
                    err,
                    CallError::Trap(_) | CallError::Timeout | CallError::OutOfMemory
                ) {
                    slot.live = None;
                }
                Err(err)
            }
        }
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
        rt.set_memory_limit(self.runtime.limits.memory_bytes);
        rt.set_max_stack_size(MAX_STACK_BYTES);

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

        let budget_ns = self
            .runtime
            .limits
            .call_time
            .as_nanos()
            .min(u64::MAX as u128) as u64;
        let now_ns = epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        deadline_ns.store(now_ns.saturating_add(budget_ns), Ordering::Relaxed);
        let _guard = DeadlineGuard {
            deadline_ns: deadline_ns.clone(),
        };

        let world = self.info.manifest.world;
        let module_name = self
            .info
            .manifest
            .entry
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plugin.js")
            .to_string();
        let settings_json = slot.settings.clone();

        ctx.with(|ctx| -> Result<(), CallError> {
            install_pure_helpers(&ctx).map_err(|e| {
                CallError::Load(format!("install helpers: {}", describe_error(&ctx, e)))
            })?;

            if world != World::Processor {
                install_host_api(&ctx, state.clone()).map_err(|e| {
                    CallError::Load(format!("install host api: {}", describe_error(&ctx, e)))
                })?;
            }

            let module = Module::declare(ctx.clone(), module_name, source).map_err(|e| {
                let err = classify_js_error(&ctx, e, &state, &timed_out);
                match err {
                    CallError::Timeout | CallError::OutOfMemory => err,
                    other => CallError::Load(format!("syntax/module error: {other}")),
                }
            })?;
            let (evaluated, promise) = module.eval().map_err(|e| {
                let err = classify_js_error(&ctx, e, &state, &timed_out);
                match err {
                    CallError::Timeout | CallError::OutOfMemory => err,
                    other => CallError::Load(format!("eval error: {other}")),
                }
            })?;
            promise.finish::<()>().map_err(|e| {
                let err = classify_js_error(&ctx, e, &state, &timed_out);
                match err {
                    CallError::Timeout | CallError::OutOfMemory => err,
                    other => CallError::Load(format!("module init error: {other}")),
                }
            })?;
            let ns = evaluated
                .namespace()
                .map_err(|e| CallError::Load(format!("namespace: {}", describe_error(&ctx, e))))?;

            check_required_exports(&ns, world)?;

            // Call `configure(settings)` if exported.
            if let Ok(configure) = ns.get::<_, Function>("configure") {
                let settings_val = ctx.json_parse(settings_json.as_bytes()).map_err(|e| {
                    CallError::Load(format!("settings json: {}", describe_error(&ctx, e)))
                })?;
                configure.call::<_, ()>((settings_val,)).map_err(|e| {
                    let err = classify_js_error(&ctx, e, &state, &timed_out);
                    match err {
                        CallError::Timeout | CallError::OutOfMemory | CallError::Denied(_) => err,
                        CallError::Trap(m) | CallError::Plugin(m) => {
                            CallError::Load(format!("configure: {m}"))
                        }
                        other => CallError::Load(format!("configure: {other}")),
                    }
                })?;
            }

            ctx.globals().set("__marin_exports", ns).map_err(|e| {
                CallError::Load(format!("store exports: {}", describe_error(&ctx, e)))
            })?;
            Ok(())
        })?;

        Ok(Live {
            _rt: rt,
            ctx,
            state,
            epoch,
            deadline_ns,
            timed_out,
        })
    }
}

fn check_required_exports<'js>(ns: &Object<'js>, world: World) -> Result<(), CallError> {
    let required: &[&str] = match world {
        World::Processor => &["accepts", "process"],
        World::Enricher => &["enrich"],
        World::Sink => &["send"],
        World::Overlay => &["render"],
        World::Panel => &["render"],
    };
    for &name in required {
        if ns.get::<_, Function>(name).is_err() {
            return Err(CallError::Load(format!(
                "plugin does not export required function `{name}` for world {world:?}"
            )));
        }
    }
    Ok(())
}

fn install_pure_helpers<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    let globals = ctx.globals();

    let utf8_encode = Function::new(ctx.clone(), |ctx: Ctx<'js>, s: String| {
        TypedArray::<u8>::new_copy(ctx, s.as_bytes())
    })?;
    globals.set("__marin_utf8_encode", utf8_encode)?;

    let utf8_decode = Function::new(ctx.clone(), |bytes: TypedArray<'js, u8>| -> String {
        match copy_typed_array_bytes(&bytes) {
            Some(vec) => String::from_utf8_lossy(&vec).into_owned(),
            None => String::new(),
        }
    })?;
    globals.set("__marin_utf8_decode", utf8_decode)?;

    let b64_decode = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>, input: String| match decode_base64(&input) {
            Ok(bytes) => TypedArray::<u8>::new_copy(ctx, &bytes),
            Err(msg) => Err(Exception::throw_message(&ctx, &msg)),
        },
    )?;
    globals.set("__marin_base64_decode", b64_decode)?;

    let b64_encode = Function::new(ctx.clone(), |bytes: TypedArray<'js, u8>| -> String {
        match copy_typed_array_bytes(&bytes) {
            Some(vec) => encode_base64(&vec),
            None => String::new(),
        }
    })?;
    globals.set("__marin_base64_encode", b64_encode)?;

    ctx.eval::<(), _>(PURE_PRELUDE)?;
    Ok(())
}

fn install_host_api<'js>(ctx: &Ctx<'js>, state: Arc<Mutex<HostState>>) -> rquickjs::Result<()> {
    let globals = ctx.globals();

    {
        let st = state.clone();
        let log_fn = Function::new(ctx.clone(), move |level: String, message: String| {
            let lvl = LogLevel::parse(&level).unwrap_or(LogLevel::Info);
            st.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .log(lvl, message);
        })?;
        globals.set("__marin_log", log_fn)?;
    }

    {
        let st = state.clone();
        let get_fn = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: String| -> rquickjs::Result<Value<'js>> {
                let res = st
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .storage_get(&key);
                match res {
                    Ok(Some(bytes)) => Ok(TypedArray::<u8>::new_copy(ctx, &bytes)?.into_value()),
                    Ok(None) => Ok(Value::new_null(ctx)),
                    Err(e) => Err(Exception::throw_message(&ctx, &e.to_string())),
                }
            },
        )?;
        globals.set("__marin_storage_get", get_fn)?;
    }

    {
        let st = state.clone();
        let set_fn = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: String, value: Value<'js>| -> rquickjs::Result<()> {
                let bytes = value_to_bytes(&ctx, value)?;
                let res = st
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .storage_set(&key, &bytes);
                match res {
                    Ok(()) => Ok(()),
                    Err(e) => Err(Exception::throw_message(&ctx, &e.to_string())),
                }
            },
        )?;
        globals.set("__marin_storage_set", set_fn)?;
    }

    {
        let st = state.clone();
        let http_fn = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, req_val: Object<'js>| -> rquickjs::Result<Object<'js>> {
                let method_str: Option<String> = req_val.get("method").ok();
                let method = match method_str {
                    Some(m) => Method::parse(&m).ok_or_else(|| {
                        Exception::throw_message(&ctx, &format!("unsupported HTTP method {m:?}"))
                    })?,
                    None => Method::Get,
                };
                let url: String = req_val.get("url").map_err(|_| {
                    Exception::throw_message(&ctx, "http request requires a string `url`")
                })?;

                let mut headers = Vec::new();
                if let Ok(hdr_val) = req_val.get::<_, Value>("headers")
                    && !hdr_val.is_undefined()
                    && !hdr_val.is_null()
                {
                    if let Some(arr) = hdr_val.as_array() {
                        for entry in arr.iter::<Array>() {
                            let pair = entry?;
                            let k: String = pair.get(0)?;
                            let v: String = pair.get(1)?;
                            headers.push((k, v));
                        }
                    } else if let Some(obj) = hdr_val.as_object() {
                        for prop in obj.props::<String, String>() {
                            let (k, v) = prop?;
                            headers.push((k, v));
                        }
                    }
                }

                let body = match req_val.get::<_, Value>("body") {
                    Ok(v) if !v.is_undefined() && !v.is_null() => Some(value_to_bytes(&ctx, v)?),
                    _ => None,
                };

                let res = st
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .http_request(Request {
                        method,
                        url,
                        headers,
                        body,
                    });
                match res {
                    Ok(resp) => {
                        let out = Object::new(ctx.clone())?;
                        out.set("status", resp.status as u32)?;
                        let hdr_obj = Object::new(ctx.clone())?;
                        for (k, v) in &resp.headers {
                            hdr_obj.set(k.as_str(), v.as_str())?;
                        }
                        out.set("headers", hdr_obj)?;
                        out.set("body", TypedArray::<u8>::new_copy(ctx.clone(), &resp.body)?)?;
                        Ok(out)
                    }
                    Err(e) => Err(Exception::throw_message(&ctx, &e.to_string())),
                }
            },
        )?;
        globals.set("__marin_http_request", http_fn)?;
    }

    ctx.eval::<(), _>(HOST_PRELUDE)?;
    Ok(())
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

fn program_to_js<'js>(ctx: &Ctx<'js>, program: &ProgramInfo) -> rquickjs::Result<Object<'js>> {
    let obj = Object::new(ctx.clone())?;
    obj.set("name", program.name.as_deref())?;
    obj.set("service", program.service.as_deref())?;
    obj.set("broadcastTime", program.broadcast_time.as_deref())?;
    Ok(obj)
}

fn enrichment_from_js<'js>(val: Value<'js>) -> Result<Enrichment, CallError> {
    if val.is_undefined() || val.is_null() {
        return Ok(Enrichment::default());
    }
    let obj = val
        .into_object()
        .ok_or_else(|| CallError::BadOutput("enrich() must return an object".into()))?;
    let work = opt_string(&obj, "work")?;
    let episode = opt_string(&obj, "episode")?;
    let mut tags = Vec::new();
    if let Ok(v) = obj.get::<_, Value>("tags")
        && !v.is_undefined()
        && !v.is_null()
    {
        let arr = v
            .into_array()
            .ok_or_else(|| CallError::BadOutput("enrichment.tags must be an array".into()))?;
        for item in arr.iter::<String>() {
            tags.push(item.map_err(|_| {
                CallError::BadOutput("enrichment.tags must contain strings".into())
            })?);
        }
    }
    Ok(Enrichment {
        work,
        episode,
        tags,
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

    let meta = Object::new(ctx.clone())?;
    let m = &capture.meta;
    meta.set("work", m.work.as_deref())?;
    meta.set("episode", m.episode.as_deref())?;
    let tags = Array::new(ctx.clone())?;
    for (i, t) in m.tags.iter().enumerate() {
        tags.set(i, t.as_str())?;
    }
    meta.set("tags", tags)?;
    meta.set("program", m.program.as_deref())?;
    meta.set("service", m.service.as_deref())?;
    meta.set("source", m.source.as_str())?;
    meta.set("pts90k", m.pts90k as f64)?;
    meta.set("broadcastTime", m.broadcast_time.as_deref())?;
    meta.set("capturedAt", m.captured_at.as_str())?;
    meta.set("width", m.width)?;
    meta.set("height", m.height)?;

    obj.set("meta", meta)?;
    Ok(obj)
}

fn overlay_items_from_js<'js>(val: Value<'js>) -> Result<Vec<OverlayItem>, CallError> {
    if val.is_undefined() || val.is_null() {
        return Ok(Vec::new());
    }
    let arr = val
        .into_array()
        .ok_or_else(|| CallError::BadOutput("overlay render() must return an array".into()))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr.iter::<Object>() {
        let obj =
            item.map_err(|_| CallError::BadOutput("overlay item must be an object".into()))?;
        let corner_str: String = obj
            .get("corner")
            .map_err(|_| CallError::BadOutput("overlay item missing string `corner`".into()))?;
        let corner = Corner::parse(&corner_str).ok_or_else(|| {
            CallError::BadOutput(format!("invalid overlay corner {corner_str:?}"))
        })?;
        let text: String = obj
            .get("text")
            .map_err(|_| CallError::BadOutput("overlay item missing string `text`".into()))?;
        let subtext = opt_string(&obj, "subtext")?;
        let accent_rgba = match obj.get::<_, Value>("accentRgba") {
            Ok(v) if v.is_undefined() || v.is_null() => None,
            Ok(v) => {
                if let Some(n) = v.as_number() {
                    Some(n as u32)
                } else {
                    return Err(CallError::BadOutput(
                        "overlay item `accentRgba` must be a number".into(),
                    ));
                }
            }
            Err(_) => None,
        };
        out.push(OverlayItem {
            corner,
            text,
            subtext,
            accent_rgba,
        });
    }
    Ok(out)
}

fn panel_view_from_js<'js>(val: Value<'js>) -> Result<PanelView, CallError> {
    let obj = val
        .into_object()
        .ok_or_else(|| CallError::BadOutput("panel render() must return an object".into()))?;
    let title: String = obj
        .get("title")
        .map_err(|_| CallError::BadOutput("panel view missing string `title`".into()))?;
    let mut rows = Vec::new();
    if let Ok(v) = obj.get::<_, Value>("rows")
        && !v.is_undefined()
        && !v.is_null()
    {
        let arr = v
            .into_array()
            .ok_or_else(|| CallError::BadOutput("panel view `rows` must be an array".into()))?;
        for item in arr.iter::<Object>() {
            let r = item.map_err(|_| CallError::BadOutput("panel row must be an object".into()))?;
            let label: String = r
                .get("label")
                .map_err(|_| CallError::BadOutput("panel row missing `label`".into()))?;
            let value: String = r
                .get("value")
                .map_err(|_| CallError::BadOutput("panel row missing `value`".into()))?;
            rows.push(PanelRow { label, value });
        }
    }
    let body = opt_string(&obj, "body")?;
    Ok(PanelView { title, rows, body })
}

fn opt_string<'js>(obj: &Object<'js>, key: &str) -> Result<Option<String>, CallError> {
    match obj.get::<_, Value>(key) {
        Ok(v) if v.is_undefined() || v.is_null() => Ok(None),
        Ok(v) => v
            .as_string()
            .and_then(|s| s.to_string().ok())
            .map(Some)
            .ok_or_else(|| CallError::BadOutput(format!("field `{key}` must be a string or null"))),
        Err(_) => Ok(None),
    }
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
    if let Some(denied) = state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .denied
        .take()
    {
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

fn describe_error<'js>(ctx: &Ctx<'js>, err: JsError) -> String {
    if matches!(err, JsError::Exception) {
        let caught = ctx.catch();
        if let Some(exc) = caught.as_exception() {
            let message = exc.message().unwrap_or_default();
            if !message.is_empty() {
                return message;
            }
            if let Some(stack) = exc.stack() {
                let first = stack.lines().next().unwrap_or("").trim();
                if !first.is_empty() {
                    return first.to_string();
                }
            }
        }
        if let Some(s) = caught.as_string()
            && let Ok(text) = s.to_string()
        {
            return text;
        }
    }
    err.to_string()
}

fn world_mismatch() -> String {
    "the host called an export of another world".into()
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
