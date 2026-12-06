// The `Plugin` base class that `import { Plugin } from "marin"` exports, and the registry the
// host calls into. `N` is the native table: register / unregister / subscribe / loadData /
// saveData.
(function (N) {
"use strict";

const handlers = new Map();
const listeners = new Map();
const UNLOAD = Symbol("unload");
const FORMATS = ["yuv420p", "rgb8"];
const EVENTS = [
  "program-changed", "enrichment-changed", "playback-changed", "recording-started",
  "recording-finished", "capture-saved", "caption", "chapter-changed",
];

const key = (world, id) => `${world}:${id}`;
function text(v, what) {
  if (typeof v !== "string" || v.length === 0) throw new TypeError(`${what} must be a non-empty string`);
  return v;
}
function fn(v, what) {
  if (typeof v !== "function") throw new TypeError(`${what} must be a function`);
  return v;
}
function spec(v, what) {
  if (v === null || typeof v !== "object") throw new TypeError(`${what} expects an object`);
  return v;
}

class Plugin {
  #disposers = [];
  #unloaded = false;

  constructor(app, manifest) {
    this.app = app;
    this.manifest = manifest;
    this.settings = {};
  }

  onload() {}
  onunload() {}

  /** Runs `cleanup` when the plugin unloads. */
  register(cleanup) {
    this.#disposers.push(fn(cleanup, "register(cleanup)"));
  }

  /** Clears the interval when the plugin unloads; returns `id`. */
  registerInterval(id) {
    this.register(() => clearInterval(id));
    return id;
  }

  /** Calls `callback(event, ctx)` for each player event of `type` until the plugin unloads. */
  registerEvent(type, callback) {
    if (!EVENTS.includes(type)) {
      throw new TypeError(`registerEvent: unknown event ${JSON.stringify(type)} (one of ${EVENTS.join(", ")})`);
    }
    fn(callback, "registerEvent(type, callback)");
    let set = listeners.get(type);
    if (!set) {
      set = new Set();
      listeners.set(type, set);
    }
    if (set.size === 0) N.subscribe(type, true);
    const entry = { callback };
    set.add(entry);
    let on = true;
    const off = () => {
      if (!on) return;
      on = false;
      set.delete(entry);
      if (set.size === 0) N.subscribe(type, false);
    };
    this.register(off);
    return { off };
  }

  #add(world, s, handler, extra = {}) {
    const id = text(s.id, `${world} id`);
    const name = text(s.name, `${world} name`);
    const k = key(world, id);
    if (handlers.has(k)) throw new Error(`a ${world} with id "${id}" is already registered`);
    N.register({
      world,
      id,
      label: name,
      description: s.description == null ? null : String(s.description),
      format: extra.format ?? null,
      hotkeys: extra.hotkeys ?? [],
    });
    handlers.set(k, handler);
    let on = true;
    const unregister = () => {
      if (!on) return;
      on = false;
      handlers.delete(k);
      N.unregister(world, id);
    };
    this.register(unregister);
    return { id, unregister };
  }

  addCommand(s) {
    spec(s, "addCommand");
    const callback = fn(s.callback, "addCommand callback");
    const hotkeys = s.hotkeys == null ? [] : [...s.hotkeys].map(String);
    return this.#add("command", s, { run: (ctx) => callback(ctx) }, { hotkeys });
  }

  addPanel(s) {
    spec(s, "addPanel");
    const render = fn(s.render, "addPanel render");
    const onAction = s.onAction == null ? undefined : fn(s.onAction, "addPanel onAction");
    return this.#add("panel", s, { render: (ctx) => render(ctx), onAction });
  }

  addOverlay(s) {
    spec(s, "addOverlay");
    const render = fn(s.render, "addOverlay render");
    return this.#add("overlay", s, { render: (ctx) => render(ctx) });
  }

  addProcessor(s) {
    spec(s, "addProcessor");
    const process = fn(s.process, "addProcessor process");
    if (!FORMATS.includes(s.format)) {
      throw new TypeError(`addProcessor format must be "yuv420p" or "rgb8"`);
    }
    return this.#add("processor", s, { process: (frame, ctx) => process(frame, ctx) }, { format: s.format });
  }

  addEnricher(s) {
    spec(s, "addEnricher");
    const enrich = fn(s.enrich, "addEnricher enrich");
    return this.#add("enricher", s, { enrich: (program, ctx) => enrich(program, ctx) });
  }

  addSink(s) {
    spec(s, "addSink");
    const send = fn(s.send, "addSink send");
    return this.#add("sink", s, { send: (capture, ctx) => send(capture, ctx) });
  }

  addChapterProvider(s) {
    spec(s, "addChapterProvider");
    const provide = fn(s.provide, "addChapterProvider provide");
    return this.#add("chapter", s, { provide: (media, ctx) => provide(media, ctx) });
  }

  /** The object last saved with `saveData`, or null. */
  async loadData() {
    const t = N.loadData();
    return t == null ? null : JSON.parse(t);
  }

  /** Saves `data` (anything JSON can hold) to the plugin's data.json. */
  async saveData(data) {
    const t = JSON.stringify(data);
    if (t === undefined) throw new TypeError("saveData: the value has no JSON form");
    N.saveData(t);
  }

  async [UNLOAD]() {
    if (this.#unloaded) return;
    this.#unloaded = true;
    try {
      await this.onunload();
    } catch (e) {
      console.error("onunload threw:", e);
    }
    for (const d of this.#disposers.splice(0).reverse()) {
      try {
        d();
      } catch (e) {
        console.error("cleanup threw:", e);
      }
    }
  }
}

const hidden = (name, value) => Object.defineProperty(globalThis, name, { value });
hidden("__marin_Plugin", Plugin);
hidden("__marin_handler", (world, id) => {
  const h = handlers.get(key(world, id));
  if (!h) throw new Error(`no ${world} "${id}" is registered`);
  return h;
});
hidden("__marin_emit", (event, ctx) => {
  const set = listeners.get(event.type);
  if (!set || set.size === 0) return undefined;
  return Promise.all([...set].map((e) => e.callback(event, ctx))).then(() => undefined);
});
hidden("__marin_unload", (plugin) => plugin[UNLOAD]());
hidden("__marin_settings", (plugin, settings) => {
  plugin.settings = settings;
  if (typeof plugin.onSettingsChange === "function") return plugin.onSettingsChange(settings);
  return undefined;
});
})(globalThis.__marin_native);
