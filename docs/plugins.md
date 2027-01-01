# Plugins

marin plugins are written in TypeScript / TSX and run on Native Shell (`nsh` 0.9.0) QuickJS VMs.

- Host implementation: `crates/marin-plugins`, `crates/marin-shell/src/plugins/`
- Sample plugin: `plugins/hello`
- Bundled plugin: `plugins/capture-tone` (built into `crates/marin-shell/bundled/capture-tone/`)
- npm SDK: `sdk/` (`marin-plugin-sdk`)

## Quickstart

With an AI coding agent in an empty directory (no manual SDK install needed):

```text
Run `npx -y skills add fastsnowy/marin --skill marin-plugin-dev -y`, read `.agents/skills/marin-plugin-dev/SKILL.md`, and create a new marin plugin in this folder (including installing `marin-plugin-sdk`, type-checking, and verifying the build).

What to build: <describe your plugin here>
```

Manual setup with the npm SDK:

```sh
pnpm add -D marin-plugin-sdk typescript
# tsconfig.json: { "extends": "marin-plugin-sdk/tsconfig.base.json", "include": ["**/*.ts", "**/*.tsx"] }
pnpm tsc -p .
pnpm marin-plugin build . dist
pnpm marin-plugin dev .
```

The published `marin-plugin-sdk` package bundles this specification at
`node_modules/marin-plugin-sdk/docs/plugins.md`, the generated `.d.ts` files under
`node_modules/marin-plugin-sdk/generated/types/`, and the `marin-plugin-dev` agent skill
(`npx skills add fastsnowy/marin --skill marin-plugin-dev -y` or `npx skills sync -y`).

From this repository:

```sh
cargo run -p marin-plugins --bin marin-plugin -- types sdk/generated
npx -p typescript@5.9.3 tsc -p plugins
cargo run -p marin-plugins --bin marin-plugin -- build plugins/hello target/plugins/hello
cargo run --release -p marin-shell -- --install-plugin target/plugins/hello fixtures/sample.ts
cargo run -p marin-plugins --bin marin-plugin -- dev plugins/hello
```

See `sdk/README.md` for plugin directory layout and a minimal example.

## Architecture

```mermaid
flowchart TB
  subgraph marin["marin (Rust)"]
    shell["marin-shell<br/>player, capture window, filters"]
    plugin["marin_plugins::Plugin<br/>manifest, settings, capabilities, limits,<br/>shared state and host data"]
  end
  subgraph vms["one QuickJS VM per entry, each importing @marin/host"]
    main["main.js<br/>headless"]
    panel["panel.&lt;id&gt;.js<br/>AppView in a drawer"]
    overlay["overlay.&lt;id&gt;.js<br/>transparent AppView"]
    window["window.&lt;id&gt;.js<br/>AppView in its own window"]
  end
  shell -- "state, events, frames" --> plugin
  plugin -- "Bridge + Inbox: events, commands, provider calls" --> vms
  vms -- "Outgoing: run, notify, filters, panels, windows, settings" --> plugin
  plugin -- "actions, filters, UI" --> shell
```

- **`@marin/host`**: Native Shell module (`#[native_module("@marin/host")]`) exposing `Marin` alongside `nsh_base::registry()`. TypeScript declarations are generated directly from the Rust doc comments in `crates/marin-plugins/src/{api,host_module}.rs`.
- **Engine binding**: Headless engines receive their `Bridge` via `EngineConfig::context`. Views receive a launch token in `host.params.marin` and call `Marin.attach(host.params.marin)` first; the token stays valid across reloads until the `View` is dropped.
- **Per-engine state**: Listeners, commands, and providers live in thread-local storage on each engine thread. `attach` resets previous callbacks on reload.

## Manifest (`plugin.json`)

```json
{
  "id": "dev.marin.hello",
  "name": "Hello",
  "version": "0.2.0",
  "api": 2,
  "description": "Sample plugin",
  "main": "main.ts",
  "panels": [{ "id": "main", "title": "Hello", "entry": "Panel.tsx" }],
  "overlays": [{ "id": "title", "title": "番組名", "entry": "Overlay.tsx" }],
  "windows": [{ "id": "tone", "title": "色調補正", "entry": "Tone.tsx", "width": 360, "height": 320 }],
  "capabilities": {
    "network": { "hosts": ["api.example.com"] },
    "clipboard": true,
    "files": { "read": ["${dataDir}"], "write": [] },
    "ipc": ["discord-ipc-*"]
  },
  "settings": [{ "key": "greeting", "type": "string", "label": "あいさつ", "default": "こんにちは" }]
}
```

Validation rules (`Manifest::parse`, unknown fields rejected):

- `id`: reverse-DNS, 3–64 characters of `a-z 0-9 . -` containing at least one dot.
- `version`: `major.minor.patch[-pre]`.
- `api`: must equal `2` (`API_VERSION`).
- `minMarinVersion` (optional): `major.minor.patch[-pre]`. marin refuses to load or install the plugin when the running marin version is older than this value.
- Entries: at least one of `main`, `panels`, `overlays`, or `windows`. View `id` values are 1–32 characters of `a-z 0-9 -`, unique per kind. Output bundles are `main.js`, `panel.<id>.js`, `overlay.<id>.js`, and `window.<id>.js`.
- `panels` entries take an optional `place`: `player` (default) or `capture`.
- `windows` entries take an optional `width` and `height` in points (200–2000, default 420×560), and `alwaysOnTop: true` to open floating above other windows (default `false`). marin 0.3.0 and older refuse a manifest with `alwaysOnTop`.
- `capabilities` (required; `{}` grants access only to the plugin's own engines and data directory):
  - `network`: `nsh` network rules (`{ "hosts": [...] }` or `{ "http": [...] }`).
  - `clipboard`: boolean.
  - `files`: mapped to `nsh` `fs` (`{ "read": [...], "write": [...] }`, supporting `${dataDir}`, `${home}`, etc.).
  - `ipc`: array of allowed local socket/pipe names (1–100 characters of `A-Z a-z 0-9 . _ -`, with an optional trailing `*` prefix wildcard such as `"discord-ipc-*"`; bare `"*"` is rejected).
  - Other `nsh` capabilities (`process`, `webview`, `application`, etc.) are rejected.

## Settings

Plugins declare a `settings` array in `plugin.json`; marin renders the form in **設定 → プラグイン**, validates values in Rust, stores them in `<state>/plugins/<id>/settings.json` (atomic write), and isolates `nsh` runtime storage under `<state>/plugins/<id>/data/`.

| Field key | Meaning |
| --- | --- |
| `key` | 1–64 characters of `a-z 0-9 _`, unique. |
| `type` | `string`, `secret`, `number`, `integer`, `boolean`, `select`, `file`, `folder`. |
| `label`, `description` | Form label and help text. |
| `default` | Validated against the field; defaults to `""`, `0` (or `min`), `false`, or first option. |
| `min`, `max` | Bounds for `number` and `integer`. |
| `multiline` | Multi-line textarea for `string`. |
| `options` | Choices `[{ "value", "label" }]` (required for `select`). |
| `extensions` | File picker filter extensions for `file` (e.g. `["lgd", "lgd2"]`). |

Saved values that no longer match the schema after an update fall back to defaults, and removed keys are dropped. JS reads current values via `Marin.settings()` and subscribes to updates via `Marin.on("settings", ...)`.

A `folder` field shows a folder picker; its value is an absolute path (or `""`). The plugin's `fs` / `fs/promises` may read and write under the folder the user picked, and `delogo` may read `.lgd` files there, without a `capabilities.files` entry. Its `default` must be `""` or under `${dataDir}` (`"${dataDir}/logos"`), which `Marin.settings()` hands over as an absolute path under `<state>/plugins/<id>/data/`. Engines get the folder's access when they start, so changing it loads the plugin again: `main` restarts and open panels, overlays and windows reload. `Marin.setSettings` cannot point a `folder` elsewhere (it throws), only keep its value or reset it to its default with `""`. The plugin's row on the settings page lists the picked folder under its file read and write permissions.

```json
"settings": [{ "key": "logos", "type": "folder", "label": "ロゴの保存先", "default": "${dataDir}/logos" }]
```

## `@marin/host` API v2

v2 exposes what marin's windows show and what they let the user do, through a few uniform surfaces instead of one hook per feature. Player control and marin's settings need no capability: an enabled plugin is trusted with the player, and the install dialog and the plugin's row on the settings page say so (宣言不要). `setAppSetting` reaches every field of `settings.json`, folders and server URLs included, and the change is saved. Local IPC (`ipcConnect`) requires a matching entry in `capabilities.ipc`.

| Surface | Functions |
| --- | --- |
| Binding | `attach(token)` (panels, overlays, windows), `id()`, `hostVersion(): string` |
| State | `state(): State`, `on("state", ...)` |
| Actions | `run(action: Action)`, `commands(): CommandInfo[]` |
| Data | `services(): Service[]`, `programs(networkId, serviceId): Program[]`, `normalizeTitle(title): NormalizedTitle`, `appSettings()` (marin's `settings.json`, snake_case), `settings()` / `setSettings(values)` (the plugin's own) |
| Library | `recordings(source): Promise<Recording[]>`, `captures(): Promise<CaptureFile[]>` |
| Reservations | `reservations(): Promise<Reservation[]>`, `reserve(networkId, serviceId, eventId): Promise<Reservation>`, `cancelReservation(id)` |
| Updates | `checkUpdate(): Promise<AppUpdate>`, `installUpdate(): Promise<boolean>` (the settings' 情報 page) |
| Events | `on(name, listener) => stop`, `postMessage(data)` (to the plugin's other engines) |
| UI | `registerCommand(spec, run)` (palette and keymap; `shortcuts` take keys and the mouse buttons `mousemiddle`, `mouseback`, `mouseforward`), `addButton({ id, label, place }, run)`, `openPanel(id)` / `closePanel(id)`, overlays, `openWindow(id)` / `closeWindow(id)`, `setWindowAlwaysOnTop(id, alwaysOnTop)` / `windowAlwaysOnTop(id): boolean`, `notify(text, level?)` |
| Capture | `captureImage(options?): Promise<CaptureImage \| null>`, `captureImages(options?): Promise<CaptureImage[]>` (`options.caption`: `"none"` / `"burned"` for `captureImage` (1 image), plus `"both"` for `captureImages` (1–2 images); omit to follow the capture window's setting) |
| Frames | `sampleFrames(region, { count?, everyMs?, timeoutMs? }): Promise<FrameSample[]>` (regions of the frames shown, read only) |
| Pipelines | `provideEnricher`, `provideTitleNormalizer`, `provideChapters`, `provideSink`, `setFilters(filters)`, `pluginOrder()` (the order enabled plugins load and their filters run; change it with `run({ type: "setPluginOrder" })`), `provideRegionProcessor` |
| System | `openUrl(url)` (http/https), `revealPath(path)` (a folder opened, or a file selected, in Finder / File Explorer; only paths the plugin may reach: its data directory, under `capabilities.files` roots or a `folder` setting, or a `file` setting's file; others throw), `ipcConnect(name, onData, onClose)` (requires `capabilities.ipc`), `ipcWrite(handle, bytes)`, `ipcClose(handle)`, plus nsh's `fetch` / WebSocket / files / clipboard per `capabilities` |

### State

`State` is everything the player shows: `mode` (`idle` / `live` / `file` / `recorded`), `title`, `paused`, `busy`, `failed`, `positionMs`, `durationMs`, `broadcastTimeMs` (TOT-based Unix ms of the frame on screen), `timeshift` (`oldestMs`, `liveMs`, `atMs`, `atLive`), `chapters`, `tracks` (video, audio and caption streams, the picks), `service`, `program`, `enrichment` (merged from the enrichers), `recording` (`elapsedMs`, `stopAtMs`, `stopping`), `capturing`, `capture` (the capture window's selected frame and timeline viewport while it is open: `index`, `count`, `offsetMs`, `positionMs`, `broadcastTimeMs`, `shuttleRate`, `viewStartMs`, `viewEndMs`, `domainStartMs`, `domainEndMs`, `zoomSpanMs`, `alwaysOnTop`), `guide` (the programme guide window's view while it is open: `band`, `topMs`, `reservedOnly`, `reservationsOpen`, `dateJumpOpen`, `selectedNetworkId`, `selectedServiceId`, `selectedEventId`), `settingsWindow` (the settings window while it is open: `alwaysOnTop`), `source`, `volume`, `muted` and `alwaysOnTop` (the player window).

`state` is emitted when anything but the time fields changes, or when a time field (`positionMs`, `broadcastTimeMs`, `timeshift`, `recording.elapsedMs`) moves by 1 s or more: about once a second while playing.

### Actions (`Marin.run`)

| `type` | Fields | Does |
| --- | --- | --- |
| `command` | `command: BuiltinCommand` | Any keymap command (`toggle-pause`, `capture`, `quick-capture`, `open-guide`, `save-frame`, ... all 50), in the window its context belongs to. `commands()` lists them with labels and current keys. |
| `command` | `plugin`, `command` | A plugin's command, as `commands()` lists it. |
| `setPaused` | `paused` | Pause or resume. |
| `setVolume` | `volume` (0–1) | Set the volume. |
| `setMuted` | `muted` | Mute or unmute. |
| `toggleFullscreen` | | Enter or leave full screen. |
| `retry` | | Tune or open again after a failure. |
| `seekTo` | `positionMs` | A position of a file or recording; while live, a `timeshift` position. |
| `seekBy` | `ms` | Relative seek. |
| `goLive` | | Back to the live edge. |
| `tune` | `networkId`, `serviceId` | Tune a service of `services()`. |
| `openFile` | `path` | Open a local TS file. |
| `selectTracks` | `videoPid?`, `audioPid?`, `dualMono?`, `captionPid?` (`null`: captions off), `captionLanguage?` | Pick streams. |
| `playRecording` | `source` (`local`, `epgstation`, `konomitv`), `id`, `newWindow?` | Play a recording of `recordings(source)`, as the library does. With `newWindow: true` it plays in a new player window, as the library's 再生 ▾ › 新しいウインドウで再生 does: a separate marin process that plays only that recording. |
| `captureNow` | | Open a capture session on the frame on screen without waiting for the frames after it (the capture window's 現在の再生位置). |
| `selectCaptureFrame` | `index` | Select a frame of the open capture window's session (`state.capture.count` frames). |
| `seekCapture` | `positionMs` | Open the capture window's session around a position: a file or recording's time, or `Timeshift` ms while live (`state.capture.positionMs` is the selected frame's place in a file or recording). |
| `quickCapture` | `copyOnly?` | Save (or with `copyOnly: true`, copy to the clipboard) the frame on screen without opening the capture window. |
| `setCaptureZoom` | `spanMs?`, `startMs?` | Set the open capture window's visible timeline viewport: `spanMs` sets the visible span in ms (centered on the playhead unless `startMs` places the left edge), `startMs` alone moves the current span, and omitting both fits the full available range. |
| `panCapture` | `deltaMs` | Pan the open capture window's visible timeline viewport by `deltaMs` (positive: later, negative: earlier), clamped to the available timeline range. |
| `setCaptureShuttle` | `rate` | Set the open capture window's preview playback / shuttle rate (`0` pauses, `1` plays 1×, negative plays in reverse). |
| `seekGuide` | `atMs?`, `networkId?`, `serviceId?`, `eventId?` | Scroll the open programme guide window so `atMs` (Unix ms) sits at its top edge (with `networkId` and `serviceId`, also switch to that service's band and column), or with `networkId`, `serviceId` and `eventId` reveal (30 min below the top) and select that programme in the guide. |
| `setAppSetting` | `key`, `value` | Change one of marin's settings (`appSettings()` keys); a value that does not fit is refused. |
| `openSettings` | `page?` (`appearance`, `connection`, `playback`, `capture`, `fileName`, `keyboard`, `plugins`, `about`) | Open the settings window at a page. |
| `setAlwaysOnTop` | `window` (`player`, `capture`, `settings`), `alwaysOnTop` | Float one of marin's windows above other windows, or stop it, as its pin button does. The player's is the `always_on_top` setting; the capture and settings windows must be open, and keep the choice until marin quits. |
| `setPluginOrder` | `order` | Puts the enabled plugins in this order: they load in it and their filters run in it. |

Settings that `setVolume`, `setMuted` and `setAppSetting` change are saved once they stop changing for 0.5 s.

`run` throws on a malformed action or unknown command; a failure on the host side (no such service, bad setting) shows as an error notice.

### Library, Reservations and Updates

`recordings(source)` lists what the library window lists for one source, newest first: `local` scans the recording folder (`id` is the file's path), `epgstation` and `konomitv` ask the recorder for its latest 200 (`id` is the recorder's). It rejects when that recorder is not set up or does not answer. `playable` is false for a recorder's encoded (non MPEG-TS) recordings, which `playRecording` refuses with an error notice. `captures()` lists the capture folder's images with the metadata marin wrote into them.

`reservations()`, `reserve` and `cancelReservation` use the recorder the guide reserves with (EPGStation, else KonomiTV) and reject with its error. After `reserve` or `cancelReservation`, an open guide fetches its reservations again.

`checkUpdate()` reads the latest release's `latest.json`, as the 情報 page's 最新版を確認 button does, and resolves with `current`, `latest`, `available` and `url` (the release page). `available` is true when the latest version is higher than the running one (semver); a build made outside a release reports `current` ending in `-dev` and `available: false`. It rejects when GitHub does not answer or the manifest's signature does not match. A release build also checks once about 5 s after it starts (not in a library recording's own player window) unless `check_updates_at_start` (情報 › 起動時に更新を確認) is off; when a newer release is out, the player shows a notice and the settings sidebar marks 情報.

`installUpdate()` does what the 更新して再起動 button does: when the latest release is newer, it downloads that platform's archive, checks it against the SHA-256 in the signed `latest.json`, and unpacks it beside marin. Then marin quits and starts the new version, and the promise resolves `true`. While a recording is running, marin keeps running and swaps in the update when it quits; the promise resolves `false`, as it does when marin is already up to date. It rejects on a build made outside a release, in a library recording's own player window (a separate process; update from the main window), when marin's folder is not writable (the user updates from the release page instead), and on a bad signature or download. Older marin versions lack it; plugins that call it set `minMarinVersion` to the first marin release that has it.

### Programme Titles

marin reads the series and episode of an EPG title with its own rules (`normalizeTitle(title)` returns them, with the `key` the library groups by): characters fold as KonomiTV's `formatString` folds them (full-width ASCII and the ideographic space to half width except `！？＊～`, `♯` to `#`, `〜` to `～`) and half-width katakana to full width; broadcast markers go as EPGStation and EDCB remove them (every `[...]`, the enclosed characters `🈑` `㊙` ..., and `(再)`, `〈吹〉`, `【字】`); `アニメ「作品」` / `金曜ロードショー「作品」` are `作品` (a frame name before a plain title, `アニメ　作品`, stays); the episode part (`#12`, `♯12`, `第12話`, `「subtitle」`, `▽`, `◆`) goes; and a season (`第2期`, `Season 2`) stays part of the series. The library groups series names whose keys match (spaces, punctuation and case aside, `第2期` / `第二期` / `Season 2` / `2nd Season` as one season) and names the group as its newest entry does.

`provideTitleNormalizer((title) => TitleParts | null)` replaces those rules for the titles it answers: `series` and `episode` it leaves out stay marin's, and `null` leaves the title to marin. Enabled normalizers are asked in turn until one answers. Its series:

- groups recordings (by their title) and captures (by their metadata's `program`) in the library window and in `recordings()` / `captures()`, over folder names and recorders' series titles;
- fills `state.enrichment.work` / `episode` where no enricher names them, so the series folder a recording is saved in and capture metadata match the library.

The library asks once per scan with every title in one message; an open library window applies a newly enabled normalizer on its next 更新.

### Events and Delivery

| Event | Payload | Kind |
| --- | --- | --- |
| `state` | `State` | state |
| `settings` | `SettingValues` | state |
| `tuned` | `Service` | discrete |
| `opened` | `{ mode, source }` | discrete |
| `stopped` | none | discrete |
| `recordingStarted`, `recordingStopped` | `{ path, durationMs? }` | discrete |
| `captureSaved` | `{ path, mime, width, height, program? }` | discrete |
| `caption` | `{ text, broadcastTimeMs? }` (empty `text`: cleared) | discrete |
| `appSettings` | marin's settings, as `appSettings()` | state |
| `message` | what another engine of the plugin passed to `postMessage` | discrete |

- `emit` never blocks the player thread and only enqueues to engines listening for that event.
- Each engine has a FIFO inbox (`DEFAULT_QUEUE = 256`). Each callback runs in its own `call_async` turn with its own call budget; a timeout aborts only that turn.
- Every enabled plugin's engines get them, whether or not it has a `main`.
- **State events coalesce**: a newer `state`, `settings` or `appSettings` event replaces an unread one without consuming queue capacity.
- **Discrete events, commands, and calls** are rejected when 256 non-state messages are queued (`Plugin::dropped()`). Provider calls run off the player thread with a 5 s host timeout.
- Enricher results across enabled plugins merge first-field-wins (`tags` concatenated) and populate `state.enrichment`, capture metadata (overriding marin's title-extracted `work` / `episode` defaults), filename previews, and programme details.

### Buttons

`Marin.addButton({ id, label, place }, run)` (a label of 1–32 characters) adds a button to the player's control bar (`place: "player"`, `run(null)`) or the capture window's bottom bar (`"capture"`). A capture button renders the selected frame as **コピーのみ** would (caption burned when the caption mode burns it), encodes it in the capture format, and calls `run` with a `CaptureImage`:

| Field | Meaning |
| --- | --- |
| `data`, `mime` | Encoded bytes (`image/png` or `image/jpeg`, both with the capture metadata). |
| `name` | The file name a save would use. |
| `path` | The same bytes in `<temp>/marin-capture-actions/<unique>/<name>`, for apps that import by path (such as Eagle's `addFromPath`). Removed by a later press once 10 minutes old. |
| `width`, `height`, `captioned`, `broadcastTimeMs`, `program`, `enrichment` | Image size, whether a caption was burned in, the frame's TOT time, and the programme playing with its merged enrichment. |

Nothing is written to the capture folder. The capture window shows the button busy until `run` settles (up to 30 s), then `<label>: 完了` or the error it threw. A player button's error shows as an error notice.

### Local IPC

`ipcConnect(name, onData, onClose)` connects to another app's local socket and returns a handle: on macOS a Unix domain socket `name` in `$XDG_RUNTIME_DIR`, `$TMPDIR`, `$TMP`, `$TEMP` or `/tmp` (the first that accepts), on Windows the named pipe `\\.\pipe\<name>`. `name` is 1–100 of `A-Z a-z 0-9 . _ -` and must match an entry in `capabilities.ipc` (exact name or trailing `*` prefix wildcard such as `"discord-ipc-*"`). `onData` gets each chunk read as a `Uint8Array`; `onClose` runs once when either side closes. Connections close with the VM that opened them. Discord Rich Presence (`discord-ipc-0`) is the motivating client.

## Frame Processing

- **Native filters (`Marin.setFilters`)**:
  - `delogo` (`{ lgd, logoIndex?, strength?, offsetX?, offsetY? }`) removes AviUtl `.lgd` / `.lgd2` logos in place on `yuv420p` frames before platform presentation. A logo-removal plugin is a `file` setting and two lines of `main`:

    ```ts
    // plugin.json: "settings": [{ "key": "lgd", "type": "file", "label": ".lgd", "extensions": ["lgd", "lgd2"] }]
    const apply = (s: SettingValues) => Marin.setFilters(s.lgd ? [{ name: "delogo", params: { lgd: String(s.lgd) } }] : []);
    apply(Marin.settings());
    Marin.on("settings", apply);
    ```
  - `color` (`{ brightness?: -100..100, contrast?: 0..200, saturation?: 0..200, gamma?: 0.1..10 }`, defaults `0`, `100`, `100`, `1`) adjusts limited-range luma and chroma through lookup tables. A plane whose parameters are neutral is left untouched.
  - `sharpen` (`{ amount?: 0..300 }`, default `100`) adds `amount`% of the luma's difference from its 3×3 Gaussian blur back to the luma (unsharp mask); chroma is left alone and `0` leaves the frame untouched. About 2 ms for 1440×1080 in release builds.
  - `scope` (`"all"` default, `"playback"`, `"capture"`) picks the frames a spec runs on: the frames shown, or captures and the capture window's preview.
  - The enabled plugins load, and their filters run, in the order set in 設定 → プラグイン → プラグインの順序 (drag a row). It is saved in `plugins/host.json` (`enabled`) and applies to both the frames shown and captures. Enabled plugins left out by `setPluginOrder` follow in their earlier order (and anything outside `enabled` follows by id), so calling `setFilters` again does not move them. `Marin.pluginOrder()` reads the order (plugin ids, first to last) and `Marin.run({ type: "setPluginOrder", order })` changes it. The JS region processor still runs after every native filter, whatever the order.
  - Each engine (`main`, a panel, an overlay, a window) keeps its own filters: `setFilters` replaces only that engine's, and they go when it ends (a window closed, a panel switched away), as its commands and buttons do. A filter that should outlive a window belongs to `main`, which the window can tell with `postMessage` or `setSettings`.
  - When a plugin changes its filters, the capture window shows the selected frame through the new ones at once (decoded at full resolution once, then filtered again per change), and decodes its session through them again 400 ms after the changes stop.
  - On the playback video thread, filters share an 8.3 ms per-frame budget (`FilterChain::apply_within`). Any filter whose previous execution exceeded the remaining budget is skipped for that frame and its estimated cost halves until retried.
  - Captures build an independent filter chain without a deadline so every capture frame is filtered deterministically.
  - `marin --filters FILE.json` loads a `FilterSpec[]` file directly without a plugin.
- **Frame samples (`Marin.sampleFrames`)**: copies a region (at most 512×512) of up to 300 of the next frames shown, as decoded and before any filter, as yuv420p `FrameSample`s (`data`, `width`, `height`, `ptsMs`). The video thread only copies; the promise resolves once all are in, or with those in when `timeoutMs` (default 30 s) passes, as it does while paused. For analysis (a logo's `.lgd`, levels) rather than changing the picture.
- **JS region processor (`Marin.provideRegionProcessor`)**:
  - Restricted to `MAX_REGION_PIXELS` (`512×512`), clipped to even chroma boundaries. Runs after native filters within the remaining frame budget; timeouts or size mismatches leave the frame unchanged.

## Panels, Overlays, and Windows

Each view runs in its own `AppView` and QuickJS VM, receiving marin's active light/dark theme as shadcn `cssVars` (`bg-background`, `text-foreground`, `bg-primary`, etc.).

- **Panels**: Mounted in the drawer of the window their `place` names, opened by its puzzle button or by `Marin.openPanel(id)`: the player's floats over the video's right side, the capture window's is a column right of the preview. One panel VM runs per drawer; switching tabs, closing the drawer, or closing the capture window drops the VM, its token, and any commands it registered. The drawer's reload button reloads the bundle from disk. A capture panel reads the selected frame with `Marin.captureImage()` and shows it with `URL.createObjectURL(new Blob([image.data], { type: image.mime }))` as an `Image`'s `src`.
- **Overlays**: Transparent views covering the video area while the plugin is enabled.
  - macOS: hosted inside a transparent `NSView` whose `hitTest:` returns `nil` so clicks pass through to player controls (display-only).
  - Windows: hosted in an owned, frameless, transparent top-level window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`) tracking the player client rect on `WM_MOVE` / `WM_SIZE`. The mouse passes through to the player (display-only).
- **Windows**: Top-level marin windows with a standard title bar (the manifest's `title`), opened only by the plugin with `Marin.openWindow(id)`, typically from a command, a button, or a panel. Each open window runs its own VM; it closes when the user closes it, on `Marin.closeWindow(id)`, or when the plugin is turned off or removed. When the plugin is replaced (an update or a `marin-plugin dev` rebuild), open windows close and open again from the new bundle. A window opens inside the work area of the player's monitor, beside the player when there is room, so that a player pinned above it does not hide it. The pin button in its title bar (the caption strip on Windows) and `Marin.setWindowAlwaysOnTop(id, alwaysOnTop)` float it above other windows; the last choice wins over the manifest's `alwaysOnTop` and holds until marin quits, across closing, reopening and hot reloads. `Marin.windowAlwaysOnTop(id)` reads it. The hello sample's `tone` window drives a capture-scoped `color` filter with `nsh/base` sliders.

## Runtime Limits

| Limit | Default |
| --- | --- |
| JS heap | 64 MiB |
| Per-call CPU budget | 500 ms (excludes async `fetch` / timer waits) |
| Bundle load budget | 5 s |
| Max UI nodes | 20,000 |

## Storage, Distribution, and CLI

Under `MARIN_STATE_DIR` (or the OS application data directory):

| Path | Contents |
| --- | --- |
| `plugins/<id>/bundle/` | Installed `plugin.json` and JS bundles from GitHub Releases, or a bundled plugin's (written on each start where it differs). |
| `plugins/<id>/source.json` | Source `owner/repo` (or `owner/repo/<name>` for a monorepo's plugin) and release tag for update checks. |
| `plugins/<id>/settings.json`, `data/` | User settings and plugin storage (preserved across updates). |
| `plugins-dev/<id>/` | Unsigned built folders loaded when developer mode is enabled. |
| `plugins/host.json` | Enabled plugin IDs in the order they load and their filters run, and developer mode state. |

Launch marin with `--no-plugins` to start in safe mode without loading any plugins.

### Bundled Plugins

marin embeds the built output of the plugins in `crates/marin-shell/bundled/` and writes it to `plugins/<id>/bundle/` on start. A bundled plugin is off until the user turns it on, cannot be removed (only turned off), is not checked for updates, and refuses a GitHub release with its id. `cargo test -p marin-plugins --test bundled` fails until the built output matches its source; rebuild with:

```sh
cargo run -p marin-plugins --no-default-features --features tooling --bin marin-plugin -- build plugins/capture-tone crates/marin-shell/bundled/capture-tone
```

`dev.marin.capture-tone` (キャプチャ色調補正) adds a 色調補正 panel to the capture window. Its sliders save the plugin's settings (brightness, contrast, saturation, gamma, sharpness), and `main` turns them into capture-scoped `color` and `sharpen` filters, so the preview and saved captures change and playback does not. The values persist until reset in the panel or on the settings page.

### Publishing and Updating

Plugins are distributed unsigned via GitHub Releases (`GET /repos/{owner}/{repo}/releases/latest`). Attach the flat output of `marin-plugin build` (`plugin.json`, `main.js`, `panel.<id>.js`, `overlay.<id>.js`, `window.<id>.js`) as release assets:

```sh
marin-plugin build . dist --release
gh release create v1.0.0 dist/*
```

A monorepo publishes each plugin under tags of its name, `<name>@v1.2.0` (or `<name>@1.2.0`, `<name>-v1.2.0`), with the same flat assets; users add it as `owner/repo/<name>`, a link to its folder (`https://github.com/owner/repo/tree/main/plugins/<name>`) or to one of its releases. marin lists the repository's latest 100 releases (`GET /repos/{owner}/{repo}/releases`) and installs the highest version tagged with that name that is neither a draft nor a pre-release:

```sh
marin-plugin build . dist --release   # dist/<name>/ for each plugin
gh release create hello@v1.0.0 dist/hello/*
```

Before installing or applying an update that adds capabilities, marin displays the plugin ID, source repository, and requested capabilities for confirmation. `MARIN_GITHUB_API` overrides the GitHub API base URL for testing. `MARIN_UPDATE_URL` points marin's own update check at another `latest.json`, which must still be signed with the release key.

### CLI (`marin-plugin`) and SDK Release

- `marin-plugin build <src> <out> [--release]`: Validates `plugin.json`, bundles all entries via `nsh-bundler`, and writes the output directory. When `<src>` has no `plugin.json`, builds every plugin found under it (skipping `node_modules`, `dist`, `target`, dotfolders, `<out>` and built copies) into `<out>/<folder name>/`, and fails if two plugin folders share a name.
- `marin-plugin types <dir>`: Emits `nsh` and `@marin/host` `.d.ts` files plus `tsconfig.base.json`.
- `marin-plugin dev [<src>...]`: Watches each plugin at or under each `<src>` (default `.`). Polls its folder (300 ms, ignoring dotfiles, `node_modules`, `dist`, `target`) and the files its last build read outside it (a workspace package it imports through `node_modules`), builds into a temporary directory, and atomically swaps `plugins-dev/<id>/` for marin's 500 ms dev watcher to hot-reload.

Imports resolve from a `node_modules` folder above the importing file, so a pnpm, npm or Yarn workspace works as is: workspace packages (linked into `node_modules`) and hoisted dependencies are bundled into each plugin.

To publish a new `marin-plugin-sdk` release to npm: bump `version` across `sdk/package.json` (`version` and `optionalDependencies`) and `sdk/npm/*/package.json` (verified by `node sdk/scripts/stage-cli.mjs --check`), then push tag `sdk-v<version>` to trigger `.github/workflows/publish-sdk.yml`.
