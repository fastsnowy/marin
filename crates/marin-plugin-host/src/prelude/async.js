// Timers and fetch for marin plugins. `N` is the native table: timerSet / timerClear / fetch.
// The host calls __marin_fire_timer(id) when a timer is due and __marin_complete(op, ok, value)
// when a request finishes.
(function (N) {
"use strict";

// ---- timers ----
const timers = new Map();
let nextTimer = 1;
function addTimer(cb, ms, args, repeat) {
  if (typeof cb !== "function") throw new TypeError("the timer callback must be a function");
  const id = nextTimer++;
  timers.set(id, { cb, args, repeat });
  try {
    N.timerSet(id, Number(ms) || 0, repeat);
  } catch (e) {
    timers.delete(id);
    throw e;
  }
  return id;
}
function clearTimer(id) {
  if (timers.delete(Number(id))) N.timerClear(Number(id));
}
globalThis.setTimeout = (cb, ms, ...args) => addTimer(cb, ms, args, false);
globalThis.setInterval = (cb, ms, ...args) => addTimer(cb, ms, args, true);
globalThis.clearTimeout = clearTimer;
globalThis.clearInterval = clearTimer;
globalThis.queueMicrotask = (cb) => {
  if (typeof cb !== "function") throw new TypeError("queueMicrotask expects a function");
  Promise.resolve().then(cb);
};
Object.defineProperty(globalThis, "__marin_fire_timer", {
  value(id) {
    const t = timers.get(id);
    if (!t) return;
    if (!t.repeat) timers.delete(id);
    try {
      t.cb(...t.args);
    } catch (e) {
      console.error("timer callback threw:", e);
    }
  },
});

// ---- events (for AbortSignal) ----
class Event {
  constructor(type) { this.type = String(type); this.target = null; }
}
class EventTarget {
  #listeners = new Map();
  addEventListener(type, fn, opts) {
    if (typeof fn !== "function") return;
    const list = this.#listeners.get(type) ?? [];
    if (list.some((l) => l.fn === fn)) return;
    list.push({ fn, once: !!(opts && opts.once) });
    this.#listeners.set(type, list);
  }
  removeEventListener(type, fn) {
    const list = this.#listeners.get(type);
    if (list) this.#listeners.set(type, list.filter((l) => l.fn !== fn));
  }
  dispatchEvent(event) {
    event.target = this;
    const handler = this["on" + event.type];
    if (typeof handler === "function") handler.call(this, event);
    for (const l of [...(this.#listeners.get(event.type) ?? [])]) {
      if (l.once) this.removeEventListener(event.type, l.fn);
      l.fn.call(this, event);
    }
    return true;
  }
}
globalThis.Event ??= Event;
globalThis.EventTarget ??= EventTarget;

function abortError(reason) {
  if (reason !== undefined) return reason;
  const e = new Error("This operation was aborted");
  e.name = "AbortError";
  return e;
}
class AbortSignal extends EventTarget {
  constructor() { super(); this.aborted = false; this.reason = undefined; this.onabort = null; }
  throwIfAborted() { if (this.aborted) throw this.reason; }
  static abort(reason) { const c = new AbortController(); c.abort(reason); return c.signal; }
  static timeout(ms) {
    const c = new AbortController();
    setTimeout(() => {
      const e = new Error("The operation timed out");
      e.name = "TimeoutError";
      c.abort(e);
    }, ms);
    return c.signal;
  }
}
class AbortController {
  constructor() { this.signal = new AbortSignal(); }
  abort(reason) {
    const s = this.signal;
    if (s.aborted) return;
    s.aborted = true;
    s.reason = abortError(reason);
    s.dispatchEvent(new Event("abort"));
  }
}
globalThis.AbortSignal = AbortSignal;
globalThis.AbortController = AbortController;

// ---- fetch ----
const utf8 = new TextEncoder();
function toBytes(body) {
  if (body == null) return undefined;
  if (typeof body === "string") return utf8.encode(body);
  if (body instanceof Uint8Array) return body;
  if (ArrayBuffer.isView(body)) return new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
  if (body instanceof ArrayBuffer) return new Uint8Array(body);
  if (body instanceof URLSearchParams) return utf8.encode(body.toString());
  throw new TypeError("the body must be a string, URLSearchParams, ArrayBuffer or typed array");
}

class Headers {
  #list = [];
  constructor(init) {
    if (init == null) return;
    if (init instanceof Headers) init = [...init];
    else if (!Array.isArray(init) && typeof init === "object") init = Object.entries(init);
    for (const [k, v] of init) this.append(k, v);
  }
  append(name, value) { this.#list.push([String(name).toLowerCase(), String(value)]); }
  set(name, value) { this.delete(name); this.append(name, value); }
  delete(name) { const n = String(name).toLowerCase(); this.#list = this.#list.filter(([k]) => k !== n); }
  has(name) { const n = String(name).toLowerCase(); return this.#list.some(([k]) => k === n); }
  get(name) {
    const n = String(name).toLowerCase();
    const vals = this.#list.filter(([k]) => k === n).map(([, v]) => v);
    return vals.length ? vals.join(", ") : null;
  }
  forEach(fn, thisArg) { for (const [k, v] of this) fn.call(thisArg, v, k, this); }
  *entries() {
    const names = [...new Set(this.#list.map(([k]) => k))].sort();
    for (const k of names) yield [k, this.get(k)];
  }
  *keys() { for (const [k] of this.entries()) yield k; }
  *values() { for (const [, v] of this.entries()) yield v; }
  [Symbol.iterator]() { return this.entries(); }
  /** Every header line as sent, in order (for the host). */
  get __pairs() { return this.#list.map(([k, v]) => [k, v]); }
}

class Body {
  #bytes;
  constructor(bytes) { this.#bytes = bytes ?? new Uint8Array(0); this.bodyUsed = false; }
  #take() {
    if (this.bodyUsed) return Promise.reject(new TypeError("the body has already been read"));
    this.bodyUsed = true;
    return Promise.resolve(this.#bytes);
  }
  async bytes() { return new Uint8Array(await this.#take()); }
  async arrayBuffer() { const b = await this.#take(); return b.buffer.slice(b.byteOffset, b.byteOffset + b.byteLength); }
  async text() { return new TextDecoder().decode(await this.#take()); }
  async json() { return JSON.parse(await this.text()); }
  get __bytes() { return this.#bytes; }
}

class Request extends Body {
  constructor(input, init = {}) {
    const from = input instanceof Request ? input : null;
    const body = init.body !== undefined ? toBytes(init.body) : from && from.__hasBody ? from.__bytes : undefined;
    super(body);
    this.url = from ? from.url : new URL(String(input)).href;
    this.method = String(init.method ?? from?.method ?? "GET").toUpperCase();
    this.headers = new Headers(init.headers ?? from?.headers);
    this.signal = init.signal ?? from?.signal ?? null;
    this.timeoutMs = init.timeoutMs ?? from?.timeoutMs;
    if (init.body instanceof URLSearchParams && !this.headers.has("content-type")) {
      this.headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
    } else if (typeof init.body === "string" && !this.headers.has("content-type")) {
      this.headers.set("content-type", "text/plain;charset=UTF-8");
    }
    this.__hasBody = body !== undefined;
  }
  clone() { return new Request(this); }
}

class Response extends Body {
  constructor(body, init = {}) {
    super(toBytes(body));
    this.status = init.status ?? 200;
    this.statusText = init.statusText ?? "";
    this.headers = new Headers(init.headers);
    this.ok = this.status >= 200 && this.status < 300;
    this.url = init.url ?? "";
    this.redirected = false;
    this.type = "basic";
  }
  clone() {
    return new Response(this.__bytes, { status: this.status, statusText: this.statusText, headers: this.headers, url: this.url });
  }
  static json(data, init = {}) {
    const headers = new Headers(init.headers);
    if (!headers.has("content-type")) headers.set("content-type", "application/json");
    return new Response(JSON.stringify(data), { ...init, headers });
  }
}
globalThis.Headers = Headers;
globalThis.Request = Request;
globalThis.Response = Response;

const ops = new Map();
Object.defineProperty(globalThis, "__marin_complete", {
  value(op, ok, value) {
    const p = ops.get(op);
    if (!p) return;
    ops.delete(op);
    if (ok) p.resolve(value);
    else p.reject(value);
  },
});

globalThis.fetch = function fetch(input, init) {
  return new Promise((resolve, reject) => {
    const req = new Request(input, init);
    const signal = req.signal;
    if (signal && signal.aborted) throw signal.reason;
    const op = N.fetch({
      method: req.method,
      url: req.url,
      headers: req.headers.__pairs,
      body: req.__hasBody ? req.__bytes : undefined,
      timeoutMs: req.timeoutMs == null ? -1 : Number(req.timeoutMs),
    });
    const onAbort = () => {
      if (ops.delete(op)) reject(signal.reason);
    };
    ops.set(op, {
      resolve(raw) {
        if (signal) signal.removeEventListener("abort", onAbort);
        resolve(new Response(raw.body, { status: raw.status, headers: raw.headers, url: req.url }));
      },
      reject(message) {
        if (signal) signal.removeEventListener("abort", onAbort);
        reject(new TypeError(`fetch failed: ${message}`));
      },
    });
    if (signal) signal.addEventListener("abort", onAbort);
  });
};
})(globalThis.__marin_native);
