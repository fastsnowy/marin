# Writing a marin plugin

marin is a desktop TV player. Its plugins are ES modules (TypeScript or JavaScript) that run in
an isolated QuickJS runtime inside the app, not in Node.js or a browser.

## Layout

```text
manifest.json   id, name, version, minAppVersion, main, permissions, settingsSchema
main.ts         entry module (manifest "main"; default "main.js")
src/*.ts        more modules, imported by relative path
```

- Imports that work: `"marin"` and relative paths inside the plugin folder (`./src/util`,
  `../data.json`). `.ts` / `.mts` types are stripped at load; there is no type checking at load.
- npm packages: bundle them with esbuild into the entry file (`npm run build` in a project made by
  `marin-plugin init`), keeping `marin` external. Bare imports are refused at load.
- There is no Node.js API (`fs`, `path`, `process`, `Buffer`, `require`). Packages that need them
  do not work; packages that use only standard JavaScript and web APIs do.

## manifest.json

```json
{
  "id": "dev.example.my-plugin",
  "name": "My Plugin",
  "version": "0.1.0",
  "minAppVersion": "0.1.0",
  "main": "main.ts",
  "description": "What it does.",
  "permissions": { "hosts": ["api.example.com"], "storage": true, "program": true },
  "settingsSchema": "settings.schema.json"
}
```

Unknown keys are errors. Permissions (all off by default):

| key | grants |
| --- | --- |
| `hosts` | `fetch` and `marin.ws` to these hosts (`example.com`, `host:port`, `*.example.com`, `*`) |
| `ipc` | `marin.ipc` local sockets/pipes (`discord-ipc`, `discord-ipc-*`) |
| `storage` | `marin.storage` key-value store |
| `capture` | required for `addSink` |
| `program` | required for `addEnricher`; program info, guide, enrichment, captions, source paths |
| `clipboard` / `notify` / `export` / `control` | `marin.clipboard`, `marin.ui.notify`, `marin.ui.saveFile`, `marin.player` |

`settingsSchema` (a path or an inline JSON Schema object) drives the settings form in the app;
the saved object arrives as `this.settings`.

## The Plugin class

```ts
import { Plugin } from "marin";

export default class MyPlugin extends Plugin {
  async onload() {
    // Register everything here. Each add* returns { id, unregister() }.
    this.addCommand({ id: "copy-title", name: "Copy title", hotkeys: ["mod+shift+c"],
      callback: (ctx) => this.app.clipboard.writeText(ctx.program?.name ?? "") });
    this.addPanel({ id: "now", name: "Now playing",
      render: (ctx) => ({ title: ctx.program?.name ?? "—", rows: [] }),
      onAction: (actionId, payload, ctx) => {} });
    this.addOverlay({ id: "badge", name: "Badge",
      render: (ctx) => [{ corner: "top-right", text: "Hi" }] });
    this.addEnricher({ id: "meta", name: "Fill metadata",
      enrich: async (program) => ({ work: program.name, episode: null, tags: [] }) });
    this.addSink({ id: "upload", name: "Upload", send: async (capture) => {} });
    this.addProcessor({ id: "invert", name: "Invert", format: "rgb8",
      process: (frame) => { const d = frame.planes[0].data; for (let i = 0; i < d.length; i++) d[i] = 255 - d[i]; } });
    this.addChapterProvider({ id: "intro", name: "Intro", provide: async (media) => [] });
    this.registerEvent("program-changed", (event, ctx) => {});
    this.registerInterval(setInterval(() => {}, 60_000));
    this.register(() => { /* cleanup on unload */ });
    const saved = await this.loadData();   // data.json, or null
    await this.saveData({ ...saved });
  }
  onSettingsChange(settings) {}          // after the user saves new settings
  onunload() {}                          // registrations, intervals and events are cleaned up for you
}
```

- Ids are 1-64 of `a-z 0-9 . _ -`. Registering the same id twice throws.
- Events: `program-changed`, `enrichment-changed`, `playback-changed`, `recording-started`,
  `recording-finished`, `capture-saved`, `caption`, `chapter-changed`.
- Processors get `frame = { width, height, format, planes: [{ data: Uint8Array, stride }] }`
  (`yuv420p`: 3 planes, `rgb8`: 1 packed plane). Edit in place or return a frame of the same
  shape. They must be synchronous and may not use `fetch`, timers, storage or any other side
  effect. Looping over every pixel of a 1080p frame takes ~270 ms; touch only what you need.
- Handlers may be `async`. Time limits per call: 2 s for render, process and enrich; 30 s for
  commands, sinks, panel actions, events, chapters and `onload`. A plugin that crashes or runs
  past its limit restarts; after 3 crashes in a minute it stays stopped.

## APIs

Globals: `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal`,
`setTimeout`, `setInterval`, `clearTimeout`, `clearInterval`, `queueMicrotask`, `URL`,
`URLSearchParams`, `TextEncoder`, `TextDecoder`, `atob`, `btoa`, `structuredClone`, `console`.

`this.app` (also the global `marin`):

- `storage.get/getText/getJson/set/setJson/delete/list/clear` (sync, 1 MiB per value)
- `ws.connect/send/recv/close/isOpen`, `ipc.connect/write/read/close/isOpen` (sync, polled)
- `guide.services/nowNext/programs/search`
- `ui.notify(message, level)`, `ui.saveFile({ suggestedName, content, mime })`
- `clipboard.writeText(text)`
- `player.pause/resume/togglePause/seekMs/seekRelativeMs/nextChapter/prevChapter/nextChannel/prevChannel/tune/capture/toggleRecording/refreshChapters/refreshEnrichment/openUrl`
- `crypto.sha256/sha256Hex/sha256Base64`, `log(level, ...args)`, `app`, `plugin`

`"marin"` also exports helpers: `stripAribMarkers`, `foldFullwidth`, `extractSeriesTitle`,
`extractEpisode`, `normalizeChannelName`, `formatJstDate`, `parseRfc3339Unix`,
`createJsonCache`, `bytesToBase64`, `base64ToBytes`, `buildMultipartFormData`,
`encodeDiscordIpcFrame`, `decodeDiscordIpcFrame`, and every type (`PlayerContext`,
`ProgramInfo`, `PanelView`, `Frame`, ...).

## Check your work

`marin-plugin` comes with `marin-plugin-sdk` (`npx marin-plugin ...`, or via `npm run` scripts in
the esbuild template).

```sh
npm run validate                                # esbuild template: tsc + build + validate
npm run install-dev                             # esbuild template: build + link into marin
npm run dev                                     # esbuild template: rebuilds main.js on change
npx marin-plugin validate .                     # loads, runs onload, lists what it registered
npx marin-plugin run . --list                   # same list
npx marin-plugin run . --ext copy-title         # runs one registered extension
npx marin-plugin run . --ext now --action refresh
npx marin-plugin run . --event '{"type":"program-changed","program":{"name":"A"}}'
npx marin-plugin run . --ext upload --wait 2000 # keeps timers running 2 s before reporting
npx marin-plugin install-dev . --link           # marin detects it and reloads when files change
npm run pack                                    # esbuild template: build + pack into <id>-<ver>.zip
```

Common mistakes: importing an npm package without bundling it; using Node APIs; forgetting a
permission (the call fails with "permission denied" and names it); doing slow work in a
processor; returning a promise from a processor.
