# Writing marin plugins

A marin plugin is a folder holding a `manifest.json` and an ES module (TypeScript or JavaScript) whose default export is a class extending `Plugin` from `"marin"`.
In `onload()` the plugin registers what it offers: commands, panels, overlays, frame processors, metadata enrichers, capture sinks, chapter providers and player event callbacks.
marin runs each plugin in an isolated QuickJS runtime, so the same files run on macOS, Windows and Linux without native compilation.

```text
my-plugin/
├── manifest.json
├── main.ts            entry module ("main" in the manifest; default main.js)
├── src/               more modules, imported by relative path
└── settings.schema.json
```

```ts
import { Plugin } from "marin";
import { summary } from "./src/summary";

export default class MyPlugin extends Plugin {
  async onload() {
    this.addCommand({
      id: "copy-summary",
      name: "Copy program summary",
      hotkeys: ["mod+shift+c"],
      callback: (ctx) => this.app.clipboard.writeText(summary(ctx)),
    });
    this.registerEvent("program-changed", (event) => {
      if (event.program?.name) this.app.ui.notify(`Now airing: ${event.program.name}`);
    });
  }
}
```

## Getting started

`marin-plugin-sdk` on npm ships both the TypeScript SDK and the `marin-plugin` CLI (prebuilt for macOS `arm64`, Windows `x64` and Linux `x64`), so you can create, check and link plugins against a prebuilt marin app with Node.js (>= 22) alone — no marin source checkout or Rust toolchain needed.

```sh
npx marin-plugin-sdk init dev.example.my-plugin                # esbuild project (npm packages allowed)
npx marin-plugin-sdk init dev.example.quick --template minimal # no build step
```

**esbuild template** (default, like obsidian-sample-plugin): `manifest.json` (with `"main": "main.js"`), `package.json`, `esbuild.config.mjs`, `tsconfig.json`, `src/main.ts`, `src/format.ts`.
The SDK is installed as `marin` (`"marin": "npm:marin-plugin-sdk@^0.2.0"`), providing `"marin"` types and placing `marin-plugin` in `node_modules/.bin`.

**minimal template**: `manifest.json` (with `"main": "main.ts"`), `main.ts` and `src/format.ts`, loaded by marin as they are.

Both templates include `AGENTS.md` and `.claude/skills/marin-plugin/SKILL.md`, which describe the plugin API to coding agents (source: [`sdk/agent/plugin-guide.md`](../sdk/agent/plugin-guide.md)).

The local development loop (esbuild template):

```sh
cd dev.example.my-plugin
npm install
npm run install-dev   # typechecks, builds main.js, validates and links the folder into marin
npm run dev           # rebuilds main.js on every change
```

marin watches its `plugins` folder: a newly linked or copied plugin shows up automatically without a manual reload; turn it on with its switch in **設定 → プラグイン**.
For linked plugins, marin restarts that plugin whenever a loaded module changes on disk (such as `main.js` after `npm run dev` rebuilds it), and reloads all plugins when `manifest.json` changes.

## Modules and npm packages

- A plugin can import `"marin"` and relative paths inside its folder: `./src/util`, `../data.json`.
  An import without an extension tries the path as given, then `.ts`, `.mts`, `.js`, `.mjs`, `.json`, then `/index.ts`, `/index.mts`, `/index.js`, `/index.mjs`.
  A path that leaves the plugin folder, through `..` or a symbolic link, is refused.
- `.ts` / `.mts` files have their types stripped at load by [Sucrase](https://github.com/alangpierce/sucrase), each file on its own: there is no type checking at load (run `tsc --noEmit`), decorators and value-holding `namespace` blocks are unsupported, and line numbers are kept so stack traces name the right `.ts` line.
- `.json` files import as their parsed value (`import data from "./data.json"`).
- Dynamic `import("./x.js")` works the same way.
- Bare specifiers (`lodash`, `node:fs`) are refused at load with a hint: bundle npm packages into the entry file with esbuild and keep `marin` external, as the esbuild template does.
- There is no Node.js API (`fs`, `path`, `process`, `Buffer`, `require`). npm packages that use only standard JavaScript and the web APIs below (such as `date-fns`, `zod`) work; ones that need Node built-ins do not.
- Prepared module sources are cached by path, size and modification time, so restarting a plugin does not strip its TypeScript again.

## `manifest.json`

Unknown keys anywhere in the manifest are rejected at load.

```json
{
  "id": "dev.example.toolkit",
  "name": "Example Toolkit",
  "version": "0.1.0",
  "minAppVersion": "0.1.0",
  "description": "Optional summary.",
  "author": "Author Name",
  "authorUrl": "https://example.com",
  "license": "MIT",
  "homepage": "https://example.com",
  "repository": "https://github.com/owner/repo",
  "main": "main.ts",
  "settingsSchema": "settings.schema.json",
  "permissions": {
    "hosts": ["api.example.com", "localhost:41595"],
    "ipc": ["discord-ipc"],
    "storage": true,
    "capture": false,
    "program": true,
    "clipboard": true,
    "notify": true,
    "export": false,
    "control": false
  }
}
```

- `id`: 1-64 of `[a-z0-9._-]`, starting with `[a-z0-9]`, no `..`. It names the plugin's data folder.
- `version` and `minAppVersion` are semver; a plugin that needs a newer marin does not load.
- `main` defaults to `main.js` and must stay inside the folder.
- `settingsSchema` is a path to a JSON file in the folder or an inline JSON Schema object (see [Settings](#settings)).

### Permissions

All permissions default to off. Each `marin.*` call and `fetch` checks them when called and throws `permission denied: ...` naming the missing one.

| Key | Type | Grants |
| --- | --- | --- |
| `hosts` | `string[]` | `fetch` and `marin.ws` to these hosts. Patterns: `example.com`, `example.com:8080`, `*.example.com` (subdomains only), `[::1]:8080`, or `*`. |
| `ipc` | `string[]` | `marin.ipc` local sockets and pipes. Patterns: 1-64 of `[a-z0-9._-]` with an optional trailing `*` (`"discord-ipc"`, `"discord-ipc-*"`, `"*"`). |
| `storage` | `bool` | `marin.storage.*`. (`loadData` / `saveData` need no permission.) |
| `capture` | `bool` | Required to register a sink (`addSink` throws without it). |
| `program` | `bool` | Required to register an enricher. Program info, the guide (`marin.guide`), enrichment, captions and source paths in contexts, captures, media info and events; without it they arrive blanked. |
| `clipboard` | `bool` | `marin.clipboard.writeText`. |
| `notify` | `bool` | `marin.ui.notify`. |
| `export` | `bool` | `marin.ui.saveFile`. |
| `control` | `bool` | `marin.player.*`. |

marin shows the requested permissions before installing a plugin. What a plugin registers is only known once it runs.

## The `Plugin` class and lifecycle

```ts
import { Plugin } from "marin";

interface Settings { greeting?: string }

export default class MyPlugin extends Plugin<Settings> {
  async onload() {}                       // register here
  onSettingsChange(settings: Settings) {} // after the user saves settings
  onunload() {}                           // before the instance retires
}
```

- marin parses manifests without running any plugin code. A newly installed plugin is off; turning it on (the switch in 設定 → プラグイン, remembered across launches) constructs the class, sets `this.settings` to the saved settings (`{}` if none) and awaits `onload()`. Enabled plugins start when marin launches.
- `this.app` is marin's host API (the same object as the global `marin`); `this.manifest` is `{ id, name, version }`.
- Every `add*` call returns `{ id, unregister() }`. Registrations can be added and removed at any time (from a timer, an event, a command); marin's menus, settings and shortcuts follow.
- `register(cleanup)`, `registerInterval(setInterval(...))` and `registerEvent(...)` are undone automatically on unload, after `onunload()`.
- `loadData()` returns what `saveData(data)` saved last (the plugin's `data.json`, up to 4 MiB, written atomically), or `null`.
- A settings change calls `onSettingsChange(settings)` on the running instance (it is not restarted).
- Unload happens when the plugin is turned off, reloaded, uninstalled or marin quits; `onunload()` gets 500 ms.
- A failed `onload()` (an exception, a timeout) leaves the plugin stopped with nothing registered; its log says why.
- An uncaught exception or timeout in a call, or running out of memory, fails that call and drops the instance. An enabled plugin restarts (on its next call, or after 1 s / 5 s / 30 s); after 3 crashes within a minute it stays stopped until it is turned off and on again.

## Registrations

| Method | Called as | Time limit |
| --- | --- | --- |
| `addProcessor({ id, name, format, process })` | `process(frame, ctx)` on each capture | 2 s |
| `addEnricher({ id, name, enrich })` | `enrich(program, ctx)` before a capture is named | 2 s |
| `addSink({ id, name, send })` | `send(capture, ctx)` after a capture is saved | 30 s |
| `addOverlay({ id, name, render })` | `render(ctx)` about once a second | 2 s |
| `addPanel({ id, name, render, onAction? })` | `render(ctx)` about once a second; `onAction(actionId, payload, ctx)` | 2 s / 30 s |
| `addCommand({ id, name, hotkeys?, callback })` | `callback(ctx)` when the user runs it | 30 s |
| `addChapterProvider({ id, name, provide })` | `provide(media, ctx)` when a recording opens | 30 s |
| `registerEvent(type, callback)` | `callback(event, ctx)` for each player event of `type` | 30 s |

Every spec takes an `id` (1-64 of `[a-z0-9._-]`, unique per kind within the plugin), a `name` shown in marin and an optional `description`.
Registering an id twice throws. Handlers may be `async` except processors.
marin refers to an extension as `plugin-id/extension-id`, for example in its saved pipeline and shortcuts.

Commands are available while their plugin runs. Processors, enrichers, sinks, overlays, panels and chapter providers are also switched on one by one in marin, and processors, enrichers, sinks and chapter providers run in the order the user sets.

Contexts: every handler gets `{ extensionId, plugin: { id, name, version }, app: { version, platform, pid } }`.
`PlayerContext` (overlays, panels, commands, events) adds `{ program, nextProgram, enrichment, playback, captionText, chapters }`.
`playback` is `{ mode, paused, positionMs, durationMs, serviceItemId, recording, source }`; `source` is the file path or Mirakurun stream URL playing (the same string as `MediaInfo.source` and `CaptureMeta.source`), `null` while idle and without `permissions.program`.

### Processors

```ts
this.addProcessor({
  id: "luma-clamp",
  name: "Clamp black level",
  format: "yuv420p",
  process(frame) {
    const y = frame.planes[0].data;
    for (let i = 0; i < y.length; i++) if (y[i] < 16) y[i] = 16;
  },
});
```

- `format` is `"yuv420p"` (runs on the decoded frame before RGB conversion) or `"rgb8"` (runs on the packed RGB image).
- `frame` is `{ width, height, format, planes: [{ data: Uint8Array, stride }] }`: `yuv420p` has 3 planes (Y full size, U and V at half width and height), `rgb8` one packed plane.
- Edit `planes[i].data` in place and return nothing, or return a frame with the same `width`, `height` and `format`.
- `ctx.program` is the `ProgramInfo` with `permissions.program`, otherwise `null`.
- Processors must be synchronous and have no side effects: `fetch`, timers, `marin.storage`, `loadData`/`saveData` and every other side-effect API throw while one runs (`console` and pure helpers work). A promise that does not settle right away fails the call.
- QuickJS is an interpreter: touching a small region (as `lgd-delogo` does) is quick, looping over every pixel of a 1920x1080 RGB frame takes about 270 ms on Apple Silicon (`crates/marin-plugin-host/examples/measure.rs`).

### Enrichers

```ts
this.addEnricher({
  id: "parser",
  name: "Work and episode",
  enrich: async (program) => (program.name ? { work: "灯台守のマリン", episode: "7", subtitle: "霧の夜に", tags: ["アニメ"], extra: {} } : null),
});
```

- Requires `permissions.program`.
- `program` is `ProgramInfo` (`name`, `service`, `broadcastTime`, `description`, `extended`, `genres`, `startAt`, `durationMs`, `serviceId`, `networkId`, `eventId`, `channelType`).
- Several enrichers merge in the configured order: for `work`, `episode`, `subtitle` and each `extra` key the first non-empty string wins; `tags` are unioned in order of first appearance.

### Sinks

```ts
this.addSink({
  id: "webhook",
  name: "Send to webhook",
  send: async (capture) => {
    const res = await fetch("http://localhost:8080/captures", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ path: capture.path, mime: capture.mime, work: capture.meta.work }),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
  },
});
```

- Requires `permissions.capture`.
- `capture` is `{ path, mime, data: Uint8Array, meta: CaptureMeta }`.
- Without `permissions.program`, `meta.work`, `episode`, `subtitle`, `tags`, `extra`, `program`, `service` and `source` are blanked.

### Overlays

```ts
this.addOverlay({
  id: "badge",
  name: "Program badge",
  render: (ctx) => (ctx.program?.name ? [{ corner: "top-right", text: ctx.program.name, subtext: ctx.playback.mode, accentRgba: 0x3db2ffff }] : []),
});
```

`corner` is `"top-left"`, `"top-right"`, `"bottom-left"` or `"bottom-right"`; `accentRgba` is an optional `0xRRGGBBAA` integer.

### Panels

```ts
let count = 0;
this.addPanel({
  id: "counter",
  name: "Counter",
  render: (ctx) => ({
    title: ctx.program?.name ?? "Counter",
    badges: [{ text: ctx.playback.mode.toUpperCase() }],
    progress: { value: 0.5, label: "50%" },
    rows: [{ label: "Clicks", value: String(count) }],
    inputs: [{ id: "q", label: "Note", actionId: "set-note", submitLabel: "Save" }],
    items: [{ title: "Reset to 0", action: { id: "reset", payload: { value: 0 } } }],
    actions: [{ id: "inc", label: "Increment", primary: true }],
    links: [{ label: "Documentation", url: "https://example.com" }],
    body: ctx.captionText,
  }),
  onAction: (actionId, payload) => {
    if (actionId === "inc") count += 1;
    if (actionId === "reset") count = (payload as { value: number }).value;
  },
});
```

- Submitting a `PanelInput` calls `onAction(input.actionId, { id: input.id, value }, ctx)`.
- Clicking a `PanelAction` or a `PanelItem.action` calls `onAction(action.id, action.payload ?? null, ctx)`.
- `PanelItem.secondaryAction` is a small button at the right end of the row (such as delete next to a memo); clicking it calls `onAction` with its own `id` and `payload` only.

### Commands

```ts
this.addCommand({
  id: "copy-title",
  name: "Copy title",
  hotkeys: ["mod+shift+c"],
  callback: (ctx) => {
    this.app.clipboard.writeText(ctx.program?.name ?? "");
    this.app.ui.notify("Copied");
  },
});
```

Commands appear in the player's plugin menu, on the plugin's settings page and in the keyboard settings. `hotkeys` are default shortcuts (`mod` is ⌘ on macOS and Ctrl elsewhere); the user can change or remove them.

### Chapter providers

```ts
this.addChapterProvider({
  id: "intro",
  name: "Intro",
  provide: (media) =>
    media.durationMs && media.durationMs >= 90_000
      ? [{ startMs: 0, endMs: 90_000, kind: "main", title: "Intro" }, { startMs: 90_000, kind: "main", title: "Main" }]
      : [],
});
```

`kind` is `"main"`, `"commercial"` or `"marker"`. The answers of all enabled chapter providers are merged and sorted by `startMs`.

### Player events

```ts
this.registerEvent("capture-saved", (event) => {
  marin.log("info", "saved capture:", event.path);
});
```

| `event.type` | Event fields | Without `program` |
| --- | --- | --- |
| `"program-changed"` | `program: ProgramInfo \| null` | `program` becomes `null` |
| `"enrichment-changed"` | `enrichment: Enrichment` | fields become empty |
| `"playback-changed"` | `playback: PlaybackState` | `playback.source` becomes `null` |
| `"recording-started"` | `path: string` | unchanged |
| `"recording-finished"` | `path: string, durationMs: number \| null` | unchanged |
| `"capture-saved"` | `path: string, meta: CaptureMeta` | `meta` program fields blanked |
| `"caption"` | `text: string, pts90k: number \| null` (the 90 kHz PTS of the audio heard while the caption showed) | `text` becomes `""` |
| `"chapter-changed"` | `chapter: ChapterInfo \| null` | unchanged |

Events are delivered in order on one worker. For periodic work use `this.registerInterval(setInterval(...))`.

## Timers, `fetch` and the event loop

A plugin instance keeps running between calls.
Its timers and requests run on an event loop: while a call waits on a promise, marin runs the instance's due timers and finished requests until the promise settles; between calls, one host thread wakes the instance when a timer is due or a request finishes.

- `setTimeout`, `setInterval`, `clearTimeout`, `clearInterval` and `queueMicrotask` behave as in browsers. An exception in a timer callback is logged, not thrown.
- `fetch(input, init)` returns a `Response` (`status`, `ok`, `headers`, `url`, `text()`, `json()`, `arrayBuffer()`, `bytes()`, `clone()`); `Headers`, `Request`, `Response.json()` and `AbortController` / `AbortSignal` (`AbortSignal.timeout(ms)`) are available.
  - Only `http://` and `https://`, and only hosts in `permissions.hosts`; redirects are not followed; the `Host` header cannot be set; response bodies are read in full, up to 16 MiB; non-2xx statuses resolve normally.
  - `init.timeoutMs` bounds the whole request (default 10 s, at most 60 s). Requests run on host I/O threads, several at a time.
- A call's promise that nothing pending can settle (no timer, no request) fails at once with "the returned promise never settled". One that is still waiting when the call's time limit passes fails as a timeout, which restarts the instance.
- Code between awaits runs under the same time limit; a loop that never yields is stopped there.

Add `"types": ["marin/globals"]` to a tsconfig that compiles without DOM or Node types to get these globals' types (the esbuild template does).

## Host API (`this.app` / `marin`)

### Metadata and logging

| API | Description |
| --- | --- |
| `marin.apiVersion` | `2`. |
| `marin.app` | Frozen `{ version, platform, pid }` (`platform`: `"macos"`, `"windows"`, `"linux"`, ...). |
| `marin.plugin` | Frozen `{ id, name, version }`. |
| `marin.log(level, ...args)` | Appends to the plugin's log (200 entries, 4096 bytes per line) and stderr. `level` is `"debug"`, `"info"`, `"warn"` or `"error"`. `console.*` writes there too. |

An error thrown by a `marin.*` helper names the plugin line that called it, such as `boom (at src/util.ts:42:7)`.

### Hashing (`marin.crypto`)

Pure, available everywhere (processors included), no permission. Strings are hashed as UTF-8.

| API | Returns |
| --- | --- |
| `marin.crypto.sha256(input)` | The 32-byte digest as a `Uint8Array`. |
| `marin.crypto.sha256Hex(input)` | 64 lowercase hex digits. |
| `marin.crypto.sha256Base64(input)` | Padded standard base64. |

### Storage (`marin.storage`)

Requires `permissions.storage`. Stored under `<data dir>/<plugin id>/storage/`. Keys are 1-128 of `[A-Za-z0-9._-]` not starting with `.`; values are at most 1 MiB, written atomically.

`get(key): Uint8Array | null`, `getText(key)`, `getJson<T>(key)`, `set(key, value)`, `setJson(key, value)`, `delete(key): boolean`, `list(prefix?): string[]` (sorted), `clear(): number`.

For one JSON document per plugin, `this.loadData()` / `this.saveData()` need no permission.

### WebSocket (`marin.ws`)

Requires a matching pattern in `permissions.hosts`. `ws://` and `wss://` (rustls). Up to 8 connections per instance, 4 MiB per message. Synchronous and polled:

`connect(url, { headers?, timeoutMs? }?): number`, `send(handle, data)` (a string sends a text frame, bytes a binary frame), `recv(handle, timeoutMs = 0): WsMessage | null` (`{ type: "text", data }`, `{ type: "binary", data }` or `{ type: "close", code, reason }`), `close(handle): boolean`, `isOpen(handle): boolean`.

### Local IPC (`marin.ipc`)

Requires a matching pattern in `permissions.ipc`. Unix domain sockets on macOS/Linux, named pipes on Windows. Up to 8 connections per instance, 1 MiB per read. Synchronous and polled:

`connect(target, { timeoutMs? }?): number`, `write(handle, data): number`, `read(handle, maxBytes = 65536, timeoutMs = 0): Uint8Array | null` (throws when the peer closes), `close(handle)`, `isOpen(handle)`.

Targets resolve in order: `HostConfig::ipc_overrides[target]` (`marin-plugin run --ipc-override <target>=<path>`), the environment variable `MARIN_IPC_OVERRIDE_<TARGET>` (upper case, `-` and `.` as `_`), then built-ins: `"discord-ipc"` probes `discord-ipc-0` to `-9`, `"discord-ipc-N"` connects to that slot.

### Program guide (`marin.guide`)

Requires `permissions.program`. Reads marin's current EPG snapshot (`limit` defaults to 50, at most 1000).

`services(): ServiceInfo[]`, `nowNext(): NowNext[]`, `programs(serviceId, { limit? }?): GuideEntry[]`, `search(query, { limit? }?): GuideEntry[]`.

### UI, clipboard and player

Effects are queued and carried out by the app on its main thread.

- `marin.ui.notify(message, level = "info")` (`permissions.notify`; truncated at 1024 bytes).
- `marin.ui.saveFile({ suggestedName, content, mime? })` (`permissions.export`; a plain file name of 1-255 characters; at most 16 MiB).
- `marin.clipboard.writeText(text)` (`permissions.clipboard`; at most 1 MiB).
- `marin.player` (`permissions.control`): `pause()`, `resume()`, `togglePause()`, `seekMs(ms)`, `seekRelativeMs(deltaMs)`, `nextChapter()`, `prevChapter()`, `nextChannel()`, `prevChannel()`, `tune(serviceId)`, `capture()`, `toggleRecording()`, `refreshChapters()`, `refreshEnrichment()`, `openUrl(url)` (`http://` / `https://` only).

### Globals

Everywhere, processors included: `console`, `TextEncoder` / `TextDecoder` (UTF-8), `atob` / `btoa`, `URL` / `URLSearchParams`, `structuredClone` (plain objects, arrays, `Date`, `RegExp`, `Map`, `Set`, `ArrayBuffer`, `DataView`, typed arrays, `Error`, cycles), `Event` / `EventTarget`, and outside processors the timer and `fetch` globals above.

### Helpers from `"marin"`

`createJsonCache<T>(prefix, ttlSeconds)` (TTL cache on `marin.storage`), `stripAribMarkers`, `foldFullwidth`, `extractSeriesTitle`, `extractEpisode`, `normalizeChannelName`, `formatJstDate(unixSecs, dayBoundaryHour?)`, `parseRfc3339Unix`, `normalizeHostPath`, `bytesToBase64` / `base64ToBytes`, `buildMultipartFormData(parts, boundary?)`, `encodeDiscordIpcFrame` / `decodeDiscordIpcFrame`, plus every type (`PlayerContext`, `ProgramInfo`, `PanelView`, `Frame`, `PluginEvent`, `PluginEventOf<K>`, the `*Spec` types, ...).

## Settings

Settings live in `<data dir>/<plugin id>/settings.json` as a JSON object and reach the plugin as `this.settings`.
When they are saved (in marin, or with `marin-plugin validate --settings` / `run --settings`), marin validates them against `settingsSchema`:

- Checked keywords: `type` (one type or an array of `"string"`, `"number"`, `"integer"`, `"boolean"`, `"array"`, `"object"`, `"null"`), `enum`, `minimum`, `maximum`, `minLength`, `maxLength`, `items`, `properties`, `required`, `additionalProperties: false`. An optional property set to `null` counts as unset.
- The settings form in marin uses `title`, `description`, `default`, `format = "password"` (masked), `format = "textarea"`, `format = "file-base64"` (a file picker storing the file as Base64), `enum` with optional `enumNames`, arrays with `items`, and `minimum` / `maximum`.

## Sandbox and limits

- QuickJS heap: 256 MiB per instance; stack: 2 MiB.
- Time limits: 2 s for processors, enrichers, overlay and panel renders; 30 s for `onload()`, sinks, commands, panel actions, events and chapter providers; 500 ms for `onunload()`; 2 s for timer callbacks and request callbacks run between calls.
- Up to 256 pending host effects before further effect calls are refused until the app drains them.
- No filesystem access (`marin.storage` and `loadData`/`saveData` are scoped to the plugin's data folder, `marin.ui.saveFile` hands the file to the app), no processes, environment variables, native code, raw TCP/UDP or Node.js APIs.

## `marin-plugin` CLI

Included in `marin-plugin-sdk`: run `npx marin-plugin <command>` inside a project with `"marin"` installed, `npx marin-plugin-sdk <command>` anywhere, or `cargo run -p marin-plugin-cli -- <command>` when working in the marin repository. Set `MARIN_PLUGIN_BINARY` to override the binary path on platforms without a prebuilt package.

### `init`

```sh
npx marin-plugin-sdk init dev.example.my-plugin [--template esbuild|minimal] [--out <dir>]
```

See [Getting started](#getting-started).

### `validate`

Loads a plugin folder or `.zip` the way the app does, resolves its imports, starts it (running `onload()`), lists what it registered and checks the settings against `settingsSchema`:

```sh
marin-plugin validate ./my-plugin
marin-plugin validate ./my-plugin --settings '{"greeting":"Hi"}'
marin-plugin validate ./my-plugin.zip --json
```

### `run`

Starts a plugin and runs one registered extension the way marin calls it, or delivers player events to its callbacks, then prints the result, the effects it queued, its logs and the time taken:

```sh
marin-plugin run ./my-plugin --list
marin-plugin run ./my-plugin --ext copy-title --input '{"program":{"name":"A"}}'
marin-plugin run ./my-plugin --ext now --action reset --payload '{"n":1}'
marin-plugin run ./my-plugin --event '{"type":"program-changed","program":{"name":"A"}}' --event '{"type":"caption","text":"x"}'
marin-plugin run ./my-plugin --ext later --wait 2000
marin-plugin run ./plugins/lgd-delogo --format yuv420p --size 1920x1080
```

Options: `--list`, `--ext <id>` (optional when the plugin registered one), `--settings`, `--input` (`ProgramInfo` for processors and enrichers, `CaptureMeta` for sinks, `PlayerContext` for overlays, panels, commands and events, `MediaInfo` for chapters), `--guide <GuideSnapshot>`, `--event` (repeatable; delivered in order to one live instance, stopping at the first failure), `--action` / `--payload` (panels), `--format` / `--size` (processors), `--capture <image>` (sinks), `--ipc-override <target>=<path>`, `--data-dir <dir>` (keep settings, storage and `data.json` across runs), `--wait <ms>` (keep timers and requests running before collecting results), `--dispose` (unload before collecting), `--json`.

`<file|json>` arguments take JSON text, `@path` or the path of an existing file.

### `pack`

Validates a plugin folder and writes an installable `.zip` under `<plugin-id>/`.
A project with a `package.json` is packed as released: `manifest.json`, the built entry file, the settings schema file, `LICENSE*` and `README*` (with a warning when a file under `src/` is newer than the build). Any other folder is packed whole, without hidden files and `node_modules`.

```sh
marin-plugin pack ./my-plugin [--out ./dist/my-plugin.zip]
```

### `install-dev`

Validates a plugin and copies (or with `--link`, links) it into marin's plugins folder, replacing an installed plugin with the same id and keeping its `plugin-data/<id>/` settings and data:

```sh
marin-plugin install-dev ./my-plugin --link
marin-plugin install-dev ./my-plugin.zip --dir /custom/plugins
```

The default folder is `$MARIN_STATE_DIR/plugins` when `MARIN_STATE_DIR` is set, otherwise:

- macOS: `~/Library/Application Support/marin/plugins/`
- Windows: `%APPDATA%\marin\plugins\`
- Linux: `${XDG_DATA_HOME:-~/.local/share}/marin/plugins/`

## Bundled examples

- [`plugins/syobocal-enricher`](../plugins/syobocal-enricher): an enricher split into `main.js` and `src/match.js`, querying Syoboi Calendar with `fetch` and caching in `marin.storage`, with an offline title fallback.
- [`plugins/eagle-sink`](../plugins/eagle-sink): a sink posting saved captures to Eagle's local HTTP API.
- [`plugins/lgd-delogo`](../plugins/lgd-delogo): a `yuv420p` processor removing transparent station logos using `.lgd` / `.lgd2` files (`format = "file-base64"`).
- [`sdk/examples/program-toolkit`](../sdk/examples/program-toolkit): a TypeScript plugin combining an overlay, a panel with inputs and actions, a command and event callbacks.

`scripts/build-plugins.sh` lays out the folder plugins under `plugins/` as installable folders in `plugins/dist/`.

## Installing, updating and sharing

### Installing in marin

In **設定 → プラグイン**:

- **URL から追加** accepts `owner/repo` or `https://github.com/owner/repo` (default branch), `https://github.com/owner/repo/tree/<ref>/<path>` (a folder), `https://github.com/owner/repo/releases` or `.../releases/tag/<tag>` (a `.zip` release asset, preferring `*plugin*.zip`, else the source archive), or a direct `http(s)` link to a `.zip`.
- **ファイルから追加...** (or dropping a file on the window) accepts a `.zip`. For a local folder, use `marin-plugin install-dev`.

marin stages downloads first (64 MiB download limit, 256 MiB unpacked, folders searched up to 6 levels deep skipping dot-folders and `node_modules`) and shows each plugin's id, version and permissions before installing. Installed plugins start turned off.

### Updates and sharing

- Plugins installed from GitHub remember where they came from (`plugin-data/<id>/source.json`). An update check compares the remote manifest's `version` by semver and offers an update only when it is higher; updating keeps `settings.json`, `data.json` and `storage/`.
- To publish a plugin, put its folder in a public GitHub repository, or attach a `.zip` made by `marin-plugin pack` to a GitHub Release, and raise `version` with each release.
