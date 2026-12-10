# Plugins

marin plugins are written in TypeScript / TSX and run on Native Shell (`nsh` 0.9.0) QuickJS VMs.

- Host implementation: `crates/marin-plugins`, `crates/marin-shell/src/plugins/`
- Sample plugins: `plugins/` (`hello`, `delogo`, `syobocal-enricher`)
- npm SDK: `sdk/` (`marin-plugin-sdk`)

## Quickstart

With the npm SDK in a plugin directory:

```sh
pnpm add -D marin-plugin-sdk typescript
# tsconfig.json: { "extends": "marin-plugin-sdk/tsconfig.base.json", "include": ["**/*.ts", "**/*.tsx"] }
pnpm tsc -p .
pnpm marin-plugin build . dist
pnpm marin-plugin dev .
```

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

```
             marin (Rust)                                 one QuickJS VM per entry
  ┌───────────────────────────────┐  Bridge + Inbox        ┌──────────────────────────────┐
  │ marin_plugins::Plugin          │  events, commands, ──▶ │ main.js        headless      │
  │  manifest, settings,           │  provider calls        │ panel.<id>.js  AppView       │
  │  capabilities, limits,         │ ◀── Outgoing: notify,  │ overlay.<id>.js AppView      │
  │  shared player state           │  commands, filters     │                (transparent) │
  └───────────────────────────────┘                         └──────────────────────────────┘
                                    all import "@marin/host" (nsh #[module] Marin)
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
  "api": 1,
  "description": "Sample plugin",
  "main": "main.ts",
  "panels": [{ "id": "main", "title": "Hello", "entry": "Panel.tsx" }],
  "overlays": [{ "id": "title", "title": "番組名", "entry": "Overlay.tsx" }],
  "windows": [{ "id": "tone", "title": "色調補正", "entry": "Tone.tsx", "width": 360, "height": 320 }],
  "capabilities": {
    "network": { "hosts": ["api.example.com"] },
    "clipboard": true,
    "files": { "read": ["${dataDir}"], "write": [] }
  },
  "settings": [{ "key": "greeting", "type": "string", "label": "あいさつ", "default": "こんにちは" }]
}
```

Validation rules (`Manifest::parse`, unknown fields rejected):

- `id`: reverse-DNS, 3–64 characters of `a-z 0-9 . -` containing at least one dot.
- `version`: `major.minor.patch[-pre]`.
- `api`: must equal `1` (`API_VERSION`).
- Entries: at least one of `main`, `panels`, `overlays`, or `windows`. View `id` values are 1–32 characters of `a-z 0-9 -`, unique per kind. Output bundles are `main.js`, `panel.<id>.js`, `overlay.<id>.js`, and `window.<id>.js`.
- `windows` entries take an optional `width` and `height` in points (200–2000, default 420×560).
- `capabilities` (required; `{}` grants access only to the plugin's own engines and data directory):
  - `network`: `nsh` network rules (`{ "hosts": [...] }` or `{ "http": [...] }`).
  - `clipboard`: boolean.
  - `files`: mapped to `nsh` `fs` (`{ "read": [...], "write": [...] }`, supporting `${dataDir}`, `${home}`, etc.).
  - Other `nsh` capabilities (`process`, `webview`, `application`, etc.) are rejected.

## Settings

Plugins declare a `settings` array in `plugin.json`; marin renders the form in **設定 → プラグイン**, validates values in Rust, stores them in `<state>/plugins/<id>/settings.json` (atomic write), and isolates `nsh` runtime storage under `<state>/plugins/<id>/data/`.

| Field key | Meaning |
| --- | --- |
| `key` | 1–64 characters of `a-z 0-9 _`, unique. |
| `type` | `string`, `secret`, `number`, `integer`, `boolean`, `select`, `file`. |
| `label`, `description` | Form label and help text. |
| `default` | Validated against the field; defaults to `""`, `0` (or `min`), `false`, or first option. |
| `min`, `max` | Bounds for `number` and `integer`. |
| `multiline` | Multi-line textarea for `string`. |
| `options` | Choices `[{ "value", "label" }]` (required for `select`). |
| `extensions` | File picker filter extensions for `file` (e.g. `["lgd", "lgd2"]`). |

Saved values that no longer match the schema after an update fall back to defaults, and removed keys are dropped. JS reads current values via `Marin.settings()` and subscribes to updates via `Marin.on("settings", ...)`.

## `@marin/host` API v1

| Function | Purpose |
| --- | --- |
| `attach(token)` | Binds a panel or overlay view to its plugin (`host.params.marin`). |
| `id()`, `player()`, `program()`, `settings()` | Plugin ID, current `PlayerState`, active EPG `Program \| null`, and `SettingValues`. |
| `notify(text, level?: "info" \| "warn" \| "error")` | Toast notice over the player (truncated at 512 characters). |
| `registerCommand(spec, run)` | Registers `{ id, label, shortcuts? }` using marin keymap syntax (e.g. `secondary-shift-h`). |
| `openWindow(id)`, `closeWindow(id)` | Opens (or brings forward) and closes one of the manifest's `windows`; an undeclared id throws. |
| `on(event, listener) => () => void` | Subscribes to typed events; returns an unsubscribe callback. |
| `provideEnricher(program => Enrichment \| null \| Promise<...>)` | Supplies programme metadata (`work`, `episode`, `subtitle`, `tags`, `extra`). |
| `provideChapters(media => Chapter[] \| Promise<...>)` | Supplies timeline chapters (`main`, `commercial`, `marker`). |
| `provideSink(file => void \| Promise<void>)` | Receives saved captures (with `Uint8Array` bytes) and finished recordings (path only). |
| `registerCaptureAction({ id, label }, image => void \| Promise<void>)` | Adds a button to the capture window; receives the selected frame as `CaptureImage`. |
| `setFilters(FilterSpec[])` | Configures native whole-frame filters (`delogo`, `color`). |
| `provideRegionProcessor(region, (frame, w, h) => Uint8Array)` | Processes a `yuv420p` crop up to `512×512` pixels in JS. |

### Events and Delivery

| Event | Payload | Kind |
| --- | --- | --- |
| `player` | `PlayerState` (`mode`, `service`, `title`, `paused`, `positionMs`, `durationMs`, `recording`, `broadcastTimeMs`) | state |
| `program` | `Program \| null` | state |
| `settings` | `SettingValues` | state |
| `recording` | `{ state: "started" \| "stopped", path, durationMs? }` | discrete |
| `captureSaved` | `{ path, mime, width, height, program? }` | discrete |
| `tune` | `{ service, networkId?, serviceId? }` | discrete |

- `emit` never blocks the player thread and only enqueues to engines listening for that event.
- Each engine has a FIFO inbox (`DEFAULT_QUEUE = 256`). Each callback runs in its own `call_async` turn with its own call budget; a timeout aborts only that turn.
- `player` is emitted when a field other than `positionMs` / `broadcastTimeMs` changes, or when either moves by 1 s or more (about once a second while playing). `broadcastTimeMs` is the TOT-based Unix time of the frame on screen, so it follows timeshift and recordings.
- **State events coalesce**: a newer `player`, `program`, or `settings` event replaces an unread event of the same name without consuming queue capacity.
- **Discrete events, commands, and calls** are rejected when 256 non-state messages are queued (`Plugin::dropped()`). Provider calls run off the player thread with a 5 s host timeout.
- Enricher results across enabled plugins merge first-field-wins (`tags` concatenated) and populate capture metadata, filename previews, and programme details.

## Capture Actions

`Marin.registerCaptureAction({ id, label }, run)` adds a button to the capture window's bottom bar while the engine or view that registered it runs. Pressing it renders the selected frame as **コピーのみ** would (caption burned when the caption mode burns it), encodes it in the capture format, and calls `run` with a `CaptureImage`:

| Field | Meaning |
| --- | --- |
| `data`, `mime` | Encoded bytes (`image/png` with the capture metadata, or `image/jpeg`). |
| `name` | The file name a save would use. |
| `path` | The same bytes in `<temp>/marin-capture-actions/<unique>/<name>`, for apps that import by path (such as Eagle's `addFromPath`). Removed by a later action once 10 minutes old. |
| `width`, `height`, `broadcastTimeMs`, `program`, `enrichment` | Image size, the frame's TOT time, and the programme playing with its merged enrichment. |

Nothing is written to the capture folder. The window shows the button busy until `run` settles (up to 30 s), then `<label>: 完了` or the error it threw.

## Frame Processing

- **Native filters (`Marin.setFilters`)**:
  - `delogo` (`{ lgd, logoIndex?, strength?, offsetX?, offsetY? }`) removes AviUtl `.lgd` / `.lgd2` logos in place on `yuv420p` frames before platform presentation.
  - `color` (`{ brightness?: -100..100, contrast?: 0..200, saturation?: 0..200, gamma?: 0.1..10 }`, defaults `0`, `100`, `100`, `1`) adjusts limited-range luma and chroma through lookup tables. A plane whose parameters are neutral is left untouched.
  - `scope` (`"all"` default, `"playback"`, `"capture"`) picks the frames a spec runs on: the frames shown, or captures and the capture window's preview.
  - When a plugin changes its filters, the capture window shows the selected frame through the new ones at once (decoded at full resolution once, then filtered again per change), and decodes its session through them again 400 ms after the changes stop.
  - On the playback video thread, filters share an 8.3 ms per-frame budget (`FilterChain::apply_within`). Any filter whose previous execution exceeded the remaining budget is skipped for that frame and its estimated cost halves until retried.
  - Captures build an independent filter chain without a deadline so every capture frame is filtered deterministically.
  - `marin --filters FILE.json` loads a `FilterSpec[]` file directly without a plugin.
- **JS region processor (`Marin.provideRegionProcessor`)**:
  - Restricted to `MAX_REGION_PIXELS` (`512×512`), clipped to even chroma boundaries. Runs after native filters within the remaining frame budget; timeouts or size mismatches leave the frame unchanged.

## Panels, Overlays, and Windows

Each view runs in its own `AppView` and QuickJS VM, receiving marin's active light/dark theme as shadcn `cssVars` (`bg-background`, `text-foreground`, `bg-primary`, etc.).

- **Panels**: Mounted in the player's right-hand drawer when the puzzle button is clicked. One panel VM runs at a time; switching tabs or closing the drawer drops the VM, its token, and any commands it registered. The drawer's reload button reloads the bundle from disk.
- **Overlays**: Transparent views covering the video area while the plugin is enabled.
  - macOS: hosted inside a transparent `NSView` whose `hitTest:` returns `nil` so clicks pass through to player controls (display-only).
  - Windows: hosted in an owned, frameless, transparent top-level window (`WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`) tracking the player client rect on `WM_MOVE` / `WM_SIZE`.
- **Windows**: Top-level marin windows with a standard title bar (the manifest's `title`), opened only by the plugin with `Marin.openWindow(id)`, typically from a command or a capture action. Each open window runs its own VM; it closes when the user closes it, on `Marin.closeWindow(id)`, or when the plugin is turned off or removed. When the plugin is replaced (an update or a `marin-plugin dev` rebuild), open windows close and open again from the new bundle. The hello sample's `tone` window drives a capture-scoped `color` filter with `nsh/base` sliders.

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
| `plugins/<id>/bundle/` | Installed `plugin.json` and JS bundles from GitHub Releases. |
| `plugins/<id>/source.json` | Source `owner/repo` and release tag for update checks. |
| `plugins/<id>/settings.json`, `data/` | User settings and plugin storage (preserved across updates). |
| `plugins-dev/<id>/` | Unsigned built folders loaded when developer mode is enabled. |
| `plugins/host.json` | Enabled plugin IDs and developer mode state. |

### Publishing and Updating

Plugins are distributed unsigned via GitHub Releases (`GET /repos/{owner}/{repo}/releases/latest`). Attach the flat output of `marin-plugin build` (`plugin.json`, `main.js`, `panel.<id>.js`, `overlay.<id>.js`) as release assets:

```sh
marin-plugin build . dist --release
gh release create v1.0.0 dist/*
```

Before installing or applying an update that adds capabilities, marin displays the plugin ID, source repository, and requested capabilities for confirmation. `MARIN_GITHUB_API` overrides the GitHub API base URL for testing.

### CLI (`marin-plugin`) and SDK Release

- `marin-plugin build <src> <out> [--release]`: Validates `plugin.json`, bundles all entries via `nsh-bundler`, and writes the output directory.
- `marin-plugin types <dir>`: Emits `nsh` and `@marin/host` `.d.ts` files plus `tsconfig.base.json`.
- `marin-plugin dev [<src>]`: Polls source files (300 ms, ignoring dotfiles, `node_modules`, `dist`, `target`), builds into a temporary directory, and atomically swaps `plugins-dev/<id>/` for marin's 500 ms dev watcher to hot-reload.

To publish a new `marin-plugin-sdk` release to npm: bump `version` across `sdk/package.json` (`version` and `optionalDependencies`) and `sdk/npm/*/package.json` (verified by `node sdk/scripts/stage-cli.mjs --check`), then push tag `sdk-v<version>` to trigger `.github/workflows/publish-sdk.yml`.
