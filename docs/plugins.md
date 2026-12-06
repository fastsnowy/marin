# Writing marin plugins

A marin plugin is an ES module (JavaScript or TypeScript) paired with a TOML manifest.
marin runs each plugin inside an isolated QuickJS runtime, so the same source file runs on macOS, Windows, and Linux without native compilation.

## Plugin layouts

marin supports two plugin layouts:

1. **Folder plugin**: a directory containing `plugin.toml`, an entry module (`main.js` by default, or e.g. `entry = "main.ts"`), and an optional `settings.schema.json` file (or an inline `[settings_schema]` table inside `plugin.toml`).
2. **Single-file plugin**: a standalone `.js`, `.mjs`, `.ts`, or `.mts` file whose first comment is a `/* @marin-plugin ... */` TOML block containing the manifest fields (without `entry`).

### Folder layout

```text
my-plugin/
├── plugin.toml
├── main.ts
└── settings.schema.json
```

### Single-file layout with inline `[settings_schema]`

```ts
/* @marin-plugin
api_version = 1
id = "dev.example.invert"
name = "Invert"
version = "0.1.0"
app_min_version = "0.1.0"
description = "Inverts RGB frame pixels on capture."

[settings_schema]
type = "object"
additionalProperties = false

[settings_schema.properties.strength]
type = "number"
title = "Strength"
minimum = 0
maximum = 1
default = 1

[[extension]]
id = "invert"
world = "processor"
label = "Invert colors"
*/

import { definePlugin } from "marin-plugin-sdk";

let strength = 1;

export default definePlugin<{ strength?: number }>({
  configure(raw) {
    strength = typeof raw.strength === "number" ? raw.strength : 1;
  },
  processors: {
    invert: {
      accepts: () => ["rgb8"],
      process(frame) {
        if (strength <= 0) return;
        const data = frame.planes[0].data;
        for (let i = 0; i < data.length; i++) {
          data[i] = Math.round(data[i] * (1 - strength) + (255 - data[i]) * strength);
        }
      },
    },
  },
});
```

## TypeScript and `marin-plugin-sdk`

### Built-in TypeScript stripping (Sucrase) and module loader

Entry files ending in `.ts` or `.mts` have their TypeScript syntax stripped at load time by [Sucrase](https://github.com/alangpierce/sucrase) (`crates/marin-plugin-host/vendor/sucrase.js`, regenerated via `scripts/vendor-sucrase.sh`).

- Type checking does not run at load time; run `tsc --noEmit` during development.
- `import type`, `interface`, `type`, `as`, `satisfies`, `enum`, and constructor parameter properties work directly.
- Decorators are unsupported and fail to load. Value-holding `namespace` blocks are not supported; use plain objects or functions.
- Line numbers are preserved so runtime stack traces report the original `.ts` line.
- marin's QuickJS module loader embeds `marin-plugin-sdk` (`crates/marin-plugin-host/vendor/marin-plugin-sdk.js`, regenerated via `scripts/vendor-sdk.sh`), so `import { definePlugin, ... } from "marin-plugin-sdk"` works directly at runtime in both `.ts` and `.js` plugins without a bundler.
- Type-only imports (`import type { ... }`) are erased on load. Any runtime `import` specifier other than `"marin-plugin-sdk"` (such as third-party npm packages or relative `./other.js` files) is rejected at load time and must be bundled into the entry file.

### Official SDK (`marin-plugin-sdk`)

Install [`marin-plugin-sdk`](../sdk) in your plugin project for `tsc --noEmit` type checking and editor completion:

```sh
pnpm add -D marin-plugin-sdk
```

Import builders, types, and runtime helpers from `"marin-plugin-sdk"`:

```ts
import { definePlugin, stripAribMarkers, type PlayerContext } from "marin-plugin-sdk";
```

- **Zero-build workflow**: when your plugin only imports `"marin-plugin-sdk"`, point `plugin.toml` (`entry = "main.ts"`) or a single-file `.ts` / `.js` plugin directly at marin. QuickJS resolves `"marin-plugin-sdk"` from its built-in module, and `marin-plugin pack` excludes `node_modules` automatically.
- **Bundler workflow**: when your plugin also imports third-party npm packages or multiple local source files, bundle into a single ES module entry (`entry = "dist/main.js"`):
  ```sh
  esbuild src/main.ts --bundle --format=esm --outfile=dist/main.js
  ```
  You may keep `marin-plugin-sdk` bundled or pass `--external:marin-plugin-sdk` to use marin's built-in module.

`marin-plugin-sdk` provides:

- **Exact host types** (`marin-plugin-sdk` and `marin-plugin-sdk/types`): `PluginDefinition`, per-world handler interfaces, `MarinHostApi`, `PlayerContext`, `PluginEvent`, `PanelView`, `SettingsSchema`, and global `marin` typing.
- **Zero-overhead typed builders**: `definePlugin`, `defineProcessor`, `defineEnricher`, `defineSink`, `defineOverlay`, `definePanel`, `defineCommand`, `defineHook`, `defineChapterProvider`.
- **Runtime helpers** compatible with both QuickJS and Node.js:
  - `createJsonCache<T>(prefix, ttlSeconds)`: wraps `marin.storage.getJson`/`setJson` with TTL expiration and a 1 MiB UTF-8 byte-length guard.
  - `stripAribMarkers(input)` / `foldFullwidth(input)`: cleans enclosed ARIB symbols (`🈟`, `🈑`, `🅍`) and bracketed EPG flags (`[新]`, `［字］`), and folds fullwidth ASCII.
  - `extractSeriesTitle(raw)` / `extractEpisode(raw)`: splits raw Japanese/English EPG titles into work title and episode/subtitle.
  - `normalizeChannelName(raw)`: normalizes Japanese terrestrial/BS/CS service names for schedule matching.
  - `formatJstDate(unixSecs, dayBoundaryHour?)` / `parseRfc3339Unix(iso)`: formats JST dates (including late-night broadcast schedules such as `dayBoundaryHour = 5`) and parses RFC 3339 timestamps.
  - `normalizeHostPath(path, platform?)`: strips Windows `\\?\` / `\\?\UNC\` prefixes and converts Windows drive backslashes to forward slashes.
  - `bytesToBase64(bytes)` / `base64ToBytes(b64)`: binary Base64 conversion on `Uint8Array`.
  - `buildMultipartFormData(parts, boundary?)`: builds `multipart/form-data` bodies containing text fields and binary `Uint8Array` files (such as Discord webhooks or Misskey drive uploads).
  - `encodeDiscordIpcFrame(opcode, payload)` / `decodeDiscordIpcFrame(bytes)`: encodes and decodes 8-byte little-endian Discord local IPC frames for `marin.ipc`.

See [`sdk/examples/program-toolkit.ts`](../sdk/examples/program-toolkit.ts) for a complete single-file multi-world TypeScript plugin combining `overlay`, `panel`, `command`, and `hook`.

### Standalone types (`plugins/marin-plugin.d.ts`)

For standalone single-file `.ts` or `.js` plugins without `package.json`, copy [`plugins/marin-plugin.d.ts`](../plugins/marin-plugin.d.ts) next to your plugin:

- In `.ts`: `import type { PluginDefinition, PlayerContext } from "./marin-plugin";`
- In `.js`: add `/// <reference path="./marin-plugin.d.ts" />` and `/** @type {import("./marin-plugin").PluginDefinition} */` above `export default`.

## Module structure and lifecycle

Every plugin module must `export default` an object matching `PluginDefinition`:

```ts
export default {
  configure(settings) {},
  dispose() {},
  processors: {},
  enrichers: {},
  sinks: {},
  overlays: {},
  panels: {},
  commands: {},
  hooks: {},
  chapters: {},
};
```

- **Multi-world support**: one plugin can declare extensions across multiple worlds in `plugin.toml`. Each `[[extension]]` entry specifies its `id` and `world`, and the default export provides the matching handler at `<collection>[id]`.
- **Lazy instantiation**: marin parses manifests on discovery without executing JavaScript. A plugin runtime is created and configured on first use (or during `marin-plugin validate`).
- **`configure(settings)`**: optional. Called once per live instance before any extension method, receiving the validated settings object (`{}` if none). Throwing aborts initialization.
- **`dispose()`**: optional. Called (with a 500 ms deadline) before an instance is retired when settings change, when the plugin is explicitly disposed, or when the host shuts down. Dropping an instance also closes any open WebSocket and IPC handles.
- **`async` handlers**: `configure`, `dispose`, and all extension methods may be synchronous or `async`. Returned promises are driven to completion before the call returns. Because host I/O APIs are synchronous, a promise that never resolves fails the call immediately.

## Extension worlds

| `world` | Collection | Required methods | Context type | Deadline |
| --- | --- | --- | --- | --- |
| `processor` | `processors` | `accepts`, `process` | `PluginContext` / `ProcessorContext` | 2 s |
| `enricher` | `enrichers` | `enrich` | `PluginContext` | 2 s |
| `sink` | `sinks` | `send` | `PluginContext` | 30 s |
| `overlay` | `overlays` | `render` | `PlayerContext` | 2 s |
| `panel` | `panels` | `render` (`onAction` optional) | `PlayerContext` | 2 s (`render`), 30 s (`onAction`) |
| `command` | `commands` | `run` | `PlayerContext` | 30 s |
| `hook` | `hooks` | `onEvent` | `PlayerContext` | 30 s |
| `chapter` | `chapters` | `provide` | `PluginContext` | 30 s |

Every `PluginContext` carries `{ extensionId, plugin: { id, name, version }, app: { version, platform, pid } }`.
`PlayerContext` extends `PluginContext` with `{ program, nextProgram, enrichment, playback, captionText, chapters }`.
`playback` is a `PlaybackState`: `{ mode, paused, positionMs, durationMs, serviceItemId, recording, source }`. `source` is the file path or Mirakurun stream URL being played, the same string as `MediaInfo.source` and `CaptureMeta.source`, so a command or panel can find what a chapter extension stored for the current recording. It is `null` while idle and without `permissions.program`.

### 1. `processor`

Edits captured video frames before PNG/JPEG encoding.

```js
export default {
  processors: {
    luma_clamp: {
      accepts: () => ["yuv420p"],
      process(frame, ctx) {
        const y = frame.planes[0].data;
        for (let i = 0; i < y.length; i++) {
          if (y[i] < 16) y[i] = 16;
        }
      },
    },
  },
};
```

- `accepts(ctx)` returns an array containing `"yuv420p"`, `"rgb8"`, or both. The host places the processor at the earliest stage it accepts (`yuv420p` runs on the decoded frame before RGB conversion; `rgb8` runs on the packed RGB image).
- `frame` is `{ width, height, format, planes: [{ data: Uint8Array, stride }] }`. `yuv420p` has 3 planes (Y at full size, U and V at half width/height); `rgb8` has 1 packed RGB plane.
- Edit `planes[i].data` in place and return nothing, or return a `Frame` with the same `width`, `height`, and `format`.
- `ctx.program` contains `ProgramInfo` when `permissions.program = true`, otherwise `null`.
- Side-effect APIs (`storage`, `http`, `ws`, `ipc`, `guide`, `ui`, `clipboard`, `player`) are blocked while `accepts` or `process` runs. `console`, `marin.log`, and pure built-in globals remain available.

### 2. `enricher`

Supplies structured work and episode metadata before a capture file is named and saved. Requires `permissions.program = true`.

```js
export default {
  enrichers: {
    parser: {
      enrich(program) {
        if (!program.name) return null;
        return {
          work: "灯台守のマリン",
          episode: "7",
          subtitle: "霧の夜に",
          tags: ["アニメ"],
          extra: { station: program.service ?? "" },
        };
      },
    },
  },
};
```

- `program` is `ProgramInfo` (`name`, `service`, `broadcastTime`, `description`, `extended`, `genres`, `startAt`, `durationMs`, `serviceId`, `networkId`, `eventId`, `channelType`).
- Multiple enrichers merge in configured order: for `work`, `episode`, `subtitle`, and each `extra` key, the first non-empty string wins; `tags` are unioned in order of first appearance.

### 3. `sink`

Receives each capture after the host writes it to disk. Requires `permissions.capture = true`.

```js
export default {
  sinks: {
    webhook: {
      send(capture) {
        const res = marin.http.post("http://localhost:8080/captures", {
          json: { path: capture.path, mime: capture.mime, work: capture.meta.work },
        });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
      },
    },
  },
};
```

- `capture` is `{ path, mime, data: Uint8Array, meta: CaptureMeta }`.
- Without `permissions.program = true`, the host blanks `work`, `episode`, `subtitle`, `tags`, `extra`, `program`, `service`, and `source` on `capture.meta`.

### 4. `overlay`

Renders corner status badges over the video viewport.

```js
export default {
  overlays: {
    badge: {
      render(ctx) {
        if (!ctx.program?.name) return [];
        return [
          {
            corner: "top-right",
            text: ctx.program.name,
            subtext: ctx.playback.mode.toUpperCase(),
            accentRgba: 0x3db2ffff,
          },
        ];
      },
    },
  },
};
```

- `corner` is `"top-left"`, `"top-right"`, `"bottom-left"`, or `"bottom-right"`.
- `accentRgba` is an optional `0xRRGGBBAA` integer.

### 5. `panel`

Renders an interactive side panel and optionally handles button, input, and list item actions.

```js
let count = 0;

export default {
  panels: {
    counter: {
      render(ctx) {
        return {
          title: ctx.program?.name ?? "Counter",
          badges: [{ text: ctx.playback.mode.toUpperCase() }],
          progress: { value: 0.5, label: "50%" },
          rows: [{ label: "Clicks", value: String(count) }],
          inputs: [{ id: "q", label: "Note", actionId: "set-note", submitLabel: "Save" }],
          items: [{ title: "Reset to 0", action: { id: "reset", payload: { value: 0 } } }],
          actions: [{ id: "inc", label: "Increment", primary: true }],
          links: [{ label: "Documentation", url: "https://example.com" }],
          body: ctx.captionText,
        };
      },
      onAction(actionId, payload, ctx) {
        if (actionId === "inc") count += 1;
        if (actionId === "reset" && payload) count = payload.value;
      },
    },
  },
};
```

- Submitting a `PanelInput` invokes `onAction(input.actionId, { id: input.id, value }, ctx)`.
- Clicking a `PanelAction` or `PanelItem.action` invokes `onAction(action.id, action.payload ?? null, ctx)`.
- `PanelItem.secondaryAction` is a `PanelAction` (`{ id, label, primary?, payload? }`) drawn as a small button at the right end of the row, such as a delete button next to a seekable memo. Clicking it invokes `onAction` with its own `id` and `payload` only; the row's `action` does not run.

### 6. `command`

Runs an on-demand action invoked by the user.

```js
export default {
  commands: {
    copy_title: {
      run(ctx) {
        const title = ctx.program?.name ?? "(No program)";
        marin.clipboard.writeText(title);
        marin.ui.notify(`Copied: ${title}`);
      },
    },
  },
};
```

### 7. `hook`

Subscribes to player lifecycle events. Hook extensions must declare `events = [...]` in `plugin.toml`.

```js
export default {
  hooks: {
    logger: {
      onEvent(event, ctx) {
        if (event.type === "capture-saved") {
          marin.log("info", "saved capture:", event.path);
        } else if (event.type === "program-changed") {
          marin.log("info", "program:", event.program?.name);
        }
      },
    },
  },
};
```

Supported `HookEventKind` values and `PluginEvent` shapes:

| `event.type` | Event fields | Redacted without `program` |
| --- | --- | --- |
| `"program-changed"` | `program: ProgramInfo \| null` | `program` becomes `null` |
| `"enrichment-changed"` | `enrichment: Enrichment` | fields become empty |
| `"playback-changed"` | `playback: PlaybackState` | `playback.source` becomes `null` |
| `"recording-started"` | `path: string` | No |
| `"recording-finished"` | `path: string, durationMs: number \| null` | No |
| `"capture-saved"` | `path: string, meta: CaptureMeta` | `meta` program fields blanked |
| `"caption"` | `text: string, pts90k: number \| null` (the 90 kHz PTS of the audio heard while the caption showed) | `text` becomes `""` |
| `"chapter-changed"` | `chapter: ChapterInfo \| null` | No |
| `"tick"` | `nowMs: number` | No |

### 8. `chapter`

Supplies chapters for a media source; results from all chapter providers are merged and sorted by `startMs`.

```js
export default {
  chapters: {
    intro: {
      provide(media) {
        if (!media.durationMs || media.durationMs < 90_000) return [];
        return [
          { startMs: 0, endMs: 90_000, kind: "main", title: "Intro" },
          { startMs: 90_000, kind: "main", title: "Main" },
        ];
      },
    },
  },
};
```

- `kind` is `"main"`, `"commercial"`, or `"marker"`.

## Host API reference (`marin.*`)

Every plugin context exposes `marin` and web-compatible globals. Side-effect methods verify `[permissions]` first and throw if called without permission or while a processor runs.

### Metadata and logging

| API | Permission | Description |
| --- | --- | --- |
| `marin.apiVersion` | None | Constant `1`. |
| `marin.app` | None | Frozen `{ version, platform, pid }` (`platform` is `"macos"`, `"windows"`, `"linux"`, etc.). |
| `marin.plugin` | None | Frozen `{ id, name, version }` from the manifest. |
| `marin.log(level, ...args)` | None | Appends to the plugin ring buffer (200 entries max, 4096 bytes per line) and stderr. `level` is `"debug"`, `"info"`, `"warn"`, or `"error"`. |

Errors name the plugin line that called into marin. When a `marin.*` helper throws (a bad argument, a refused request), the location in the message is the first stack frame in the plugin's own file, such as `boom (at main.ts:42:7)`, not a line of marin's built-in scripts.

### Hashing (`marin.crypto`)

Pure functions, available in every world including `processor`, with no permission. A string input is hashed as its UTF-8 bytes; any other input than a string or `Uint8Array` throws a `TypeError`.

| API | Returns |
| --- | --- |
| `marin.crypto.sha256(input)` | The 32-byte digest as a `Uint8Array`. |
| `marin.crypto.sha256Hex(input)` | 64 lowercase hex digits. |
| `marin.crypto.sha256Base64(input)` | Padded standard base64 (44 characters). |

```js
const key = `memo-${marin.crypto.sha256Hex(ctx.playback.source ?? "")}`;
```

### Storage (`marin.storage`)

Requires `permissions.storage = true`. Data is stored in `<data_dir>/<plugin_id>/storage/`. Keys must be 1–128 characters of `[A-Za-z0-9._-]` and must not start with `.`. Values are capped at 1 MiB (`1,048,576` bytes) and written atomically.

- `marin.storage.get(key): Uint8Array | null`
- `marin.storage.getText(key): string | null`
- `marin.storage.getJson<T>(key): T | null`
- `marin.storage.set(key, value: string | Uint8Array | ArrayBuffer | ArrayBufferView): void`
- `marin.storage.setJson(key, value: unknown): void`
- `marin.storage.delete(key): boolean`
- `marin.storage.list(prefix?: string): string[]` (sorted)
- `marin.storage.clear(): number` (returns number of deleted keys)

### HTTP (`marin.http`)

Requires a matching pattern in `permissions.hosts`. Synchronous; `http://` and `https://` only; redirects are not followed; the `Host` header cannot be overridden; response bodies are capped at 16 MiB. Non-2xx statuses return normally without throwing.

- `marin.http.request(req): HttpResponse`
- `marin.http.get(url, opts?)`, `head`, `post`, `put`, `patch`, `delete`

Request options: `{ method?, url, query?, headers?, body?, json?, timeoutMs? }`. Passing `json` serializes the value and sets `content-type: application/json; charset=utf-8` unless already specified (`body` and `json` are mutually exclusive).
Response object: `{ status, ok, headers, rawHeaders, body: Uint8Array, text(), json() }`.

### WebSocket (`marin.ws`)

Requires a matching pattern in `permissions.hosts`. Supports `ws://` and `wss://` (TLS via rustls). Up to 8 concurrent connections per plugin instance; max 4 MiB per message.

- `marin.ws.connect(url, { headers?, timeoutMs? }?): number`
- `marin.ws.send(handle, data): void` (`string` sends a text frame; byte views send a binary frame)
- `marin.ws.recv(handle, timeoutMs?): WsMessage | null` (`timeoutMs` defaults to `0`; returns `null` on timeout, or `{ type: "text", data }`, `{ type: "binary", data: Uint8Array }`, or `{ type: "close", code, reason }`)
- `marin.ws.close(handle): boolean`
- `marin.ws.isOpen(handle): boolean`

### Local IPC (`marin.ipc`)

Requires a matching pattern in `permissions.ipc`. Connects to Unix domain sockets on macOS/Linux and named pipes on Windows. Up to 8 concurrent connections per plugin instance; max 1 MiB per `read`.

- `marin.ipc.connect(target, { timeoutMs? }?): number`
- `marin.ipc.write(handle, data): number`
- `marin.ipc.read(handle, maxBytes?, timeoutMs?): Uint8Array | null` (`maxBytes` defaults to `65536`; `timeoutMs` defaults to `0`; returns `null` on timeout and throws when the peer closes the stream)
- `marin.ipc.close(handle): boolean`
- `marin.ipc.isOpen(handle): boolean`

Target resolution order:
1. `HostConfig::ipc_overrides[target]` (set via `marin-plugin run --ipc-override <target>=<path>`).
2. Environment variable `MARIN_IPC_OVERRIDE_<TARGET>` (uppercase, `-` and `.` replaced with `_`).
3. Built-in well-known endpoints: `"discord-ipc"` probes `discord-ipc-0` through `discord-ipc-9`; `"discord-ipc-N"` (`0`–`9`) connects to that slot directly.

### Program guide (`marin.guide`)

Requires `permissions.program = true`. Reads from the host's current EPG snapshot (`limit` defaults to `50`, capped at `1000`).

- `marin.guide.services(): ServiceInfo[]`
- `marin.guide.nowNext(): NowNext[]`
- `marin.guide.programs(serviceId, { limit? }?): GuideEntry[]`
- `marin.guide.search(query, { limit? }?): GuideEntry[]`

### UI, clipboard, and player effects

Effects are queued during a call and executed by the app on its main thread:

- `marin.ui.notify(message, level = "info")` (`permissions.notify = true`; `level` is `"info"`, `"warn"`, or `"error"`; truncated at 1024 bytes).
- `marin.ui.saveFile({ suggestedName, content, mime? })` (`permissions.export = true`; `suggestedName` must be a plain filename of 1–255 chars without path separators; max 16 MiB).
- `marin.clipboard.writeText(text)` (`permissions.clipboard = true`; max 1 MiB).
- `marin.player` (`permissions.control = true`):
  - `pause()`, `resume()`, `togglePause()`
  - `seekMs(ms)`, `seekRelativeMs(deltaMs)`
  - `nextChapter()`, `prevChapter()`
  - `nextChannel()`, `prevChannel()`, `tune(serviceId)`
  - `capture()`, `toggleRecording()`
  - `refreshChapters()`, `refreshEnrichment()`
  - `openUrl(url)` (`http://` and `https://` only)

### Built-in pure globals

Available in every world, including `processor`:

- `console.{debug, log, info, warn, error}` (writes to the plugin log)
- `TextEncoder` and `TextDecoder` (UTF-8)
- `atob` and `btoa`
- `URL` and `URLSearchParams` (WHATWG URL parsing and query serialization)
- `structuredClone` (supports plain objects, arrays, `Date`, `RegExp`, `Map`, `Set`, `ArrayBuffer`, `DataView`, TypedArrays, `Error`, and cyclic references)
- `marin.crypto` (SHA-256; see above)

`plugins/marin-plugin.d.ts` and `marin-plugin-sdk` declare these globals, so a plugin type-checks with `tsc --strict --lib es2022` and no DOM types. In projects that also load DOM or Node types, those libraries' declarations take over for the shared names.

## Manifest, permissions, and settings schema

### `plugin.toml` format

Unknown keys anywhere in `plugin.toml` or `[permissions]` are rejected at load time.

```toml
api_version = 1                           # optional, defaults to 1 (only 1 is supported)
id = "dev.example.toolkit"                # 1-64 chars of [a-z0-9._-], starting with [a-z0-9], no ".."
name = "Example Toolkit"
version = "0.1.0"                         # semver
app_min_version = "0.1.0"                 # minimum marin version required
description = "Optional summary."
author = "Author Name"
license = "MIT"
homepage = "https://example.com"
repository = "https://github.com/owner/repo"
entry = "main.ts"                         # optional, defaults to "main.js" (folder plugins only)
settings_schema = "settings.schema.json"  # optional path, or use an inline [settings_schema] table

[permissions]
hosts = ["api.example.com", "localhost:41595"]
ipc = ["discord-ipc"]
storage = true
capture = false
program = true
clipboard = true
notify = true
export = false
control = false

[[extension]]
id = "panel"
world = "panel"
label = "Toolkit Panel"
description = "Optional extension description."

[[extension]]
id = "on-change"
world = "hook"
label = "Program Change Hook"
events = ["program-changed"]
```

### Permissions reference

All permissions default to `false` / empty.

| Key | Type | Grants |
| --- | --- | --- |
| `hosts` | `string[]` | Network access for `marin.http` and `marin.ws`. Patterns: `example.com`, `example.com:8080`, `*.example.com` (subdomains only), `[::1]:8080`, or `*`. |
| `ipc` | `string[]` | Local socket/pipe access for `marin.ipc`. Patterns: `1-64` of `[a-z0-9._-]` with an optional trailing `*` (e.g. `"discord-ipc"`, `"discord-ipc-*"`, `"*"`). |
| `storage` | `bool` | `marin.storage.*` access. |
| `capture` | `bool` | Required for plugins declaring any `sink` extension. |
| `program` | `bool` | Required for `enricher` extensions and `marin.guide.*`. Reveals program, enrichment, source, and caption fields in `PlayerContext`, `CaptureMeta`, `MediaInfo`, and `PluginEvent`. |
| `clipboard` | `bool` | `marin.clipboard.writeText`. |
| `notify` | `bool` | `marin.ui.notify`. |
| `export` | `bool` | `marin.ui.saveFile`. |
| `control` | `bool` | `marin.player.*`. |

A **processor-only** plugin (one whose extensions are all `world = "processor"`) may set `program = true` (or `capture = true`), but is rejected if it requests `hosts`, `ipc`, `storage`, `clipboard`, `notify`, `export`, or `control`. A multi-world plugin combining a processor with another world may declare those permissions and use them outside `accepts`/`process`.

### Settings schema and validation

Settings live in `<data_dir>/<plugin_id>/settings.json` as a JSON object. When settings are saved (`Host::set_settings` or `marin-plugin validate --settings`), marin validates them recursively against `settings_schema`:

- Validated keywords: `type` (single type or array of types: `"string"`, `"number"`, `"integer"`, `"boolean"`, `"array"`, `"object"`, `"null"`), `enum`, `minimum`, `maximum`, `minLength`, `maxLength`, `items`, `properties`, `required`, and `additionalProperties: false`.
- An optional property set to `null` is treated as unset.
- UI rendering keywords supported in marin's settings form:
  - `title` and `description`: field label and help text.
  - `default`: default value shown or prefilled in the form.
  - `format = "password"`: masked password/token input.
  - `format = "textarea"`: multi-line text input.
  - `format = "file-base64"`: file picker storing selected file bytes as Base64.
  - `enum` + optional `enumNames`: dropdown selector with display labels matching `enum` order.
  - `type = "array"` with `items`: list editor validated per item.
  - `minimum` / `maximum`: numeric bounds enforced on save.

## Sandbox, limits, and security boundaries

- **Resource caps**:
  - QuickJS heap limit: **256 MiB** per plugin instance; stack limit: **2 MiB**.
  - Call deadlines: **2 s** for module load + `configure`, `processor`, `enricher`, `overlay`, and `panel.render`; **30 s** for `sink`, `command`, `hook`, `panel.onAction`, and `chapter`; **500 ms** for `dispose()`.
  - HTTP timeout: **10 s** default per request (`timeoutMs` configurable up to **60 s**, bounded by the active call deadline).
  - Queue cap: up to **256** pending host effects before new effect calls are refused until drained.
- **Crash isolation**: an uncaught exception, timeout, or out-of-memory error fails only that call, logs the error, and drops the QuickJS instance. On the next call, marin creates a fresh runtime and re-runs `configure`.
- **Processor performance**: QuickJS is an interpreter. Touching a small region (such as `lgd-delogo`) takes minimal time, whereas looping over every pixel of a 1920x1080 RGB frame takes ~270 ms on Apple Silicon (measured with `crates/marin-plugin-host/examples/measure.rs`).
- **Intentionally out of scope**:
  - No direct filesystem read/write (`marin.storage` is key-value scoped to the plugin's data folder; `marin.ui.saveFile` delegates file export to the app).
  - No child process execution, shell commands, environment variable access, or native FFI/addons.
  - No raw TCP/UDP sockets, HTTP redirect following, or `Host` header spoofing.
  - No `fetch`, `setTimeout`, or `setInterval`; use `marin.http` for HTTP requests and subscribe to `events = ["tick"]` in a `hook` extension for periodic work.

## `marin-plugin` CLI

The `marin-plugin` CLI scaffolds, validates, executes, packages, and installs plugins locally using the same `marin-plugin-host` runtime and sandbox as the app.

### `init`

Creates a working plugin scaffold that passes `validate` immediately:

```sh
marin-plugin init dev.example.my-plugin
marin-plugin init dev.example.quick --world overlay --single-file
marin-plugin init dev.example.legacy --world sink --js --out ./plugins
```

Options: `--world <processor|enricher|sink|overlay|panel|command|hook|chapter>` (default `panel`), `--single-file`, `--js` (JavaScript instead of TypeScript), `--out <dir>`.

### `validate`

Parses the manifest, strips TypeScript, starts the module in QuickJS, runs `configure()`, verifies all declared extensions export their required functions, and checks settings against `settings_schema`:

```sh
marin-plugin validate ./dev.example.my-plugin
marin-plugin validate ./sdk/examples/program-toolkit.ts --settings '{"overlay_corner":"bottom-left"}'
marin-plugin validate ./my-plugin.zip --json
```

Options: `--settings <file|json>` (JSON string, `@path`, or file path), `--json`.

### `run`

Executes one extension in the QuickJS sandbox against mock or file inputs and prints the return value, queued `HostEffect` items, logs, and elapsed duration:

```sh
marin-plugin run ./sdk/examples/program-toolkit.ts --ext inspector --input '{"playback":{"mode":"live"}}'
marin-plugin run ./sdk/examples/program-toolkit.ts --ext inspector --action capture-now --json
marin-plugin run ./sdk/examples/program-toolkit.ts --ext activity-tracker --event '{"type":"program-changed","program":{"name":"A"}}'
marin-plugin run ./sdk/examples/program-toolkit.ts --ext activity-tracker --event '{"type":"program-changed","program":{"name":"A"}}' --event '{"type":"program-changed","program":{"name":"B"}}'
marin-plugin run ./plugins/lgd-delogo --format yuv420p --size 1920x1080
```

Options:
- `--ext <ext-id>`: target extension ID (optional when the plugin has only one extension).
- `--settings <file|json>`: settings passed to `configure()`.
- `--input <file|json>`: `ProgramInfo` (`processor`, `enricher`), `CaptureMeta` (`sink`), `PlayerContext` (`overlay`, `panel`, `command`, `hook`), or `MediaInfo` (`chapter`).
- `--guide <file|json>`: `GuideSnapshot` served by `marin.guide`.
- `--event <file|json>`: `PluginEvent` for `hook` extensions. Repeat it to deliver several events, in order, to one live instance, for testing deduplication, backoff or other state kept between events. With one `--event` the output is `{ event }`; with several it is `{ events: [...] }`. Every event must be one the hook subscribes to, and the run stops at the first event that fails, naming it (`event 2 of 3 ("caption"): ...`).
- `--action <action-id>` and `--payload <json>`: invoke `panel.onAction` before rendering.
- `--format <yuv420p|rgb8>` and `--size <WxH>`: synthetic frame options for `processor`.
- `--capture <image-file>`: image file passed to `sink`.
- `--ipc-override <target>=<path>`: repeatable override mapping an IPC target name to a local socket/pipe path.
- `--data-dir <dir>`: persist `settings.json` and `storage/` across CLI runs.
- `--dispose`: run `dispose()` before collecting effects and logs.
- `--json`: emit `{ ok, world, extension, durationMs, output, effects, logs }`.

### `pack`

Validates a plugin folder or single-file plugin and writes an installable `.zip` archive (excluding hidden files and `node_modules`):

```sh
marin-plugin pack ./dev.example.my-plugin
marin-plugin pack ./sdk/examples/program-toolkit.ts --out ./dist/program-toolkit.zip
```

### `install-dev`

Validates a plugin and copies it into marin's local `plugins` folder, preserving existing `plugin-data/<id>/` settings and storage:

```sh
marin-plugin install-dev ./dev.example.my-plugin
marin-plugin install-dev ./sdk/examples/program-toolkit.ts --dir /custom/plugins
```

Defaults to `$MARIN_STATE_DIR/plugins` when `MARIN_STATE_DIR` is set, otherwise the platform plugins directory:
- macOS: `~/Library/Application Support/marin/plugins/`
- Windows: `%APPDATA%\marin\plugins\`
- Linux: `${XDG_DATA_HOME:-~/.local/share}/marin/plugins/`

## Bundled examples

- [`sdk/examples/program-toolkit.ts`](../sdk/examples/program-toolkit.ts): single-file multi-world TypeScript plugin (`overlay`, `panel`, `command`, `hook`) with inline `[settings_schema]`.
- [`plugins/lgd-delogo`](../plugins/lgd-delogo): `yuv420p` frame processor removing transparent station logos from `.lgd` / `.lgd2` files (`format = "file-base64"`).
- [`plugins/syobocal-enricher`](../plugins/syobocal-enricher): enricher querying Syoboi Calendar with `marin.storage` caching and offline title fallback.
- [`plugins/eagle-sink`](../plugins/eagle-sink): sink sending saved captures to Eagle's local HTTP API.

`scripts/build-plugins.sh` packages the folder plugins under `plugins/` into `plugins/dist/`.

## Installing, updating, and sharing plugins

### Installing in marin

Open **設定 → プラグイン**:

- **URL から追加** accepts:
  - `owner/repo` or `https://github.com/owner/repo` (default branch)
  - `https://github.com/owner/repo/tree/<ref>/<path>` (subfolder)
  - `https://github.com/owner/repo/blob/<ref>/<file>.ts` (single file)
  - `https://github.com/owner/repo/releases` or `.../releases/tag/<tag>` (downloads a `.zip` release asset, preferring `*plugin*.zip`, or falls back to the release source archive)
  - Direct `http(s)` URL to a `.zip`, `.js`, or `.ts` file
- **ファイルから追加...** (or drag-and-drop onto the window) accepts a `.zip` archive. For local folder or single-file development without zipping, use `marin-plugin install-dev` or copy directly into the plugins folder via **フォルダを開く**.

marin stages downloads first (64 MiB download limit, 256 MiB unpacked limit, scanning up to 6 directories deep while skipping dot-folders and `node_modules`) and displays the plugin ID, version, and requested permissions before any code runs. Installed plugins start with their extensions disabled until enabled by the user.

### Updates and sharing

- Plugins installed from GitHub store provenance in `plugin-data/<id>/source.json` (`github_release`, `github_repo`, `github_tree`, `github_blob`, or `direct`).
- Update checks compare the remote manifest `version` against the installed version by semver and offer an update only when the remote version is higher. Updating preserves `settings.json` and `storage/`.
- To publish a plugin, host a single `.ts`/`.js` file or `plugin.toml` folder in a public GitHub repository, or attach a `.zip` created by `marin-plugin pack` to a GitHub Release, and increment `version` on each release.
