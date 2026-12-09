# plugins-next: TSX plugins on Native Shell's JS runtime (P1)

Status: spike, 2026-12-09. Code: `crates/marin-plugins`, `plugins-next/`, `sdk-next/`.
Evidence: `docs/plugins-next-evidence/`.

## Recommendation

Build P2 on this design. Every part the task asked about works on nsh 0.8.1's own runtime with
no extra JS engine:

- headless logic, with one event hook and one enricher;
- a panel and a transparent overlay over `marin-video`;
- per-plugin capabilities and limits, enforced by nsh;
- signed `.nshpkg` packages;
- bundling and type checking from Rust, with no Node at build time.

Retire `marin-plugin-host` (rquickjs) at cutover. That also ends the `JS_*` symbol clash.

Pixel processing is the exception. JS is fine for small regions of a frame (a logo box costs
3.5–3.8 ms) but not for whole frames (69 ms against a 16.7 ms budget). Ship the heavy frame
processors as native Rust code that plugins configure, and keep a JS processor for small regions
only. A WASM path is an open question, not a requirement.

## Architecture

```
            marin (Rust)                                 one QuickJS VM per box below
 ┌───────────────────────────────┐   Bridge (per engine)   ┌──────────────────────────────┐
 │ marin_plugins::Plugin          │ ── events, enrich, ──▶ │ main.js   headless Engine    │
 │  manifest, capabilities,       │    frames (tokio mpsc) │           (no window)        │
 │  limits, Shared player state   │ ◀── notify, commands ─ │ panel.js  AppView (panel)    │
 │                                │    (std mpsc)          │ overlay.js AppView,          │
 └───────────────────────────────┘                         │           transparent        │
                                                           └──────────────────────────────┘
                                   all import "@marin/host" (nsh #[module] Marin)
```

- **`@marin/host`.** An nsh UI set (`#[native_module("@marin/host")]`) with one `#[module]`,
  `Marin`. It is served to every plugin engine next to `nsh_base::registry()`
  (`marin_plugins::ui_sets()`).
- **Engine to plugin binding.** A headless engine gets its `Bridge` through
  `EngineConfig::context` (`engine_context::<Bound>()`). macOS `AppView` does not expose the
  engine context, so a view gets a one-time random token in its launch parameters
  (`HostChannel::set_params`), and its code calls `Marin.attach(host.params.marin)`.
- **Event delivery.** Each engine has its own thread, so per-engine JS state (listeners, the
  enricher, the processor) lives in a thread-local. The first `on` / `provide*` call starts a task
  (`CallCx::start`) that drains the inbox. Each listener call is `call_async` and is awaited, so
  every call gets its own JS turn and its own time budget. Spike finding: with `post`, a listener
  that hit the call budget cut off the whole turn and dropped the events queued behind it (see
  `a_call_past_its_budget_is_cut_off_and_the_plugin_goes_on`).

## API shape (`@marin/host`)

Declarations are generated from the Rust doc comments (`marin-plugin-next types`).

| Function | Kind | Purpose |
| --- | --- | --- |
| `attach(token)` | sync | Binds a panel or overlay view to its plugin. |
| `id()`, `player()`, `program()` | sync | Plugin id, `PlayerState` (service, title, paused, positionMs, recording), the guide's programme. |
| `notify(text, level?)` | sync | A notice over the video. |
| `registerCommand(id, label)` | sync | Adds a command; running it emits `command` `{ id }`. |
| `on(event, listener)` | sync, returns `() => void` | `player`, `tune`, `command`, `recording`, … |
| `provideEnricher(program => metadata)` | sync | The function can be async (`fetch`). |
| `provideFrameProcessor((frame, w, h) => frame)` | sync | Gets yuv420p bytes as a `Uint8Array`. |

How today's plugin features map to this API:

| Today (`marin-plugin-host`) | plugins-next |
| --- | --- |
| Panels, overlays | `panel` / `overlay` TSX entries, each in its own `AppView` (below). |
| Commands, shortcuts | `registerCommand` plus the `command` event. P2: the player's keymap lists them the way `keymap::plugin_commands` does today. |
| Event hooks (player, recording) | `on(...)`; the host emits through `Plugin::emit` / `set_player`. |
| Enrichers | `provideEnricher`; the host calls `Plugin::enrich(program, timeout)`. |
| Sinks (eagle-sink) | P2: a `provideSink(capture)` with the bytes as a `Uint8Array`, the same pattern as frames; `fetch` with `network` capabilities covers the upload. |
| Chapter providers | P2: `provideChapters(program) => Chapter[]`, the same pattern as the enricher. |
| Frame processors | `provideFrameProcessor` for small regions; native processors for whole frames (below). |
| Timers, fetch | nsh's own `setTimeout` / `setInterval` / `fetch`, checked against capabilities. |
| Settings forms | Open: nsh `Storage` per plugin, plus a panel or a schema-driven form (see open questions). |

## Lifecycle

1. **Install.** Either copy a built folder (`plugin.json`, `main.js`, `panel.js`, `overlay.js`)
   or verify a `.nshpkg` (`Plugin::open_package`), which unpacks to `<dir>/<id>/<sha256>/`.
2. **Enable.** `start_headless()` runs `main.js`. Panels and overlays are views created when the
   UI shows them: `AppOptions { host: plugin.view_channel(), limits, transparent, .. }` and
   `view.load(plugin.bundle(surface))`.
3. **Run.** The host pushes state and events. The plugin answers enrich and frame calls and sends
   notices and commands, which the host drains with `take_outgoing()`.
4. **Disable.** Drop the `Engine` and stop the views. Each VM goes away with its engine.

## Capabilities and limits

- A plugin declares nsh capabilities in `plugin.json` `capabilities`, in the same JSON format as
  `nsh.json`. A plugin without the key would be granted everything, so P2 should require it.
- The user's grant is `Plugin::granted` (`Policy::granted`). A request must pass both the
  declaration and the grant, and nsh checks every redirect hop.
- A refused `fetch` rejects with `code: "ERR_ACCESS_DENIED"`, `permission: "network"`
  (test `fetch_outside_declared_hosts_is_refused`).
- `Plugin::limits` applies `nsh_engine::Limits` per VM: heap, stack, load and call budgets,
  nodes, ops. When a call exceeds its budget it is cut off and the plugin keeps running (test
  `a_call_past_its_budget_is_cut_off_and_the_plugin_goes_on`).
- Release bundles are hardened by nsh: no `eval` or `Function`, and frozen prototypes.

## Packaging and signing

- `build::package(out, build, key, cert)` writes a `.nshpkg`. `main.js` is the package source;
  `plugin.json`, `panel.js` and `overlay.js` are assets, which the signature covers. The
  capabilities go in the signed header.
- `Plugin::open_package(bytes, trust, dir)` checks, through `TrustStore::verify`:
  - the certificate chain to a trusted root;
  - revocations;
  - the signature and file hashes;
  - the app id and build (rollback).

  It uses the header's capabilities.
- Test `a_signed_package_runs_and_a_tampered_one_is_refused` checks three cases: a valid package
  runs, one flipped byte is refused, and an unknown root is refused.
- Packages ship source only; no bytecode is compiled yet. Keys and certificates work as
  `nsh keygen` / `nsh certify` make them (an offline root plus release keys).

## How panels and overlays mount

- nsh 0.8.1 cannot mount a TSX subtree inside a Rust root. A JS bundle runs as the app of its own
  `AppView` (one engine and VM per view). So each surface is its own `AppView`.
  - **Panel.** An `AppView` placed beside the video.
  - **Overlay.** An `AppView` with `AppOptions::transparent = true`, stacked over the view that
    holds the `marin-video` native component. The plugin's root uses
    `style={{ pointerEvents: "box-none" }}`, so only its own controls take input.
- The `shell_demo` example reuses `crates/marin-shell/src/{video,render,meter}.rs` read-only
  through `#[path]`. It plays `fixtures/sample.ts` with the hello plugin's panel and overlay;
  the screenshot is `docs/plugins-next-evidence/panel-overlay.png`.
- For D1: the shell's own Rust root, the video view, and the plugin views are sibling `NSView`s.
  P2 needs a layout owner (the shell window) that places them. Rust-root code can't place a
  plugin view.

## Headless model

- `Plugin::start_headless` uses `nsh_engine::Engine::start` with:
  - `nsh_core::ApproxTextEngine` and a sink that discards mount batches and records errors;
  - nsh's ureq network stack (`nsh_engine::net::network()`, feature `net`).
- Timers, `fetch`, promises and capabilities behave as they do in a view. `nsh-testing`'s
  headless driver was not needed; it targets tests, not production.
- Logs: `docs/plugins-next-evidence/headless.log`.
  - hello: the command registered, two hook notices, and an enrich answer in 1.3 ms.
  - syobocal port: a live fetch from `cal.syoboi.jp` in about 480 ms.
- Port finding: today's syobocal-enricher matches nothing. `json.php` ignores `Start` and returns
  entries without `Title`, which `parseScheduleJson` skips. The plugin falls back to parsing the
  programme name. The old `plugins/syobocal-enricher` has the same logic, so the bug is in the
  plugin, not the runtime.

## Frame processors

`cargo run --release -p marin-plugins --example frame_bench` times a 1440×1080 yuv420p frame
(2.33 MB) as a full round trip: copy into a `Uint8Array`, JS, copy back.

| Work | ms per frame (mean / p95) |
| --- | --- |
| Round trip, JS returns the frame untouched | 0.81 / 0.90 |
| Delogo blend over a 320×120 box (lgd-delogo-like) | 3.77 / 4.33 |
| Invert the whole Y plane in JS | 69.7 / 71.1 |
| Invert the whole Y plane in Rust | 0.14 |

The budget at 59.94 fps is 16.7 ms, and processing shares that budget with decoding and drawing.

- JS works for small regions and for capture-time processing (one frame).
- JS is ruled out for whole-frame live filters.
- Proposal: native processors in Rust (delogo, crop, color) that a plugin enables and configures
  from TSX (`Marin.useProcessor("delogo", { mask })`), plus the JS hook for small regions.
- WASM (wasmtime or wasmer) for third-party native-speed filters is the remaining open question.
  It means another runtime and its own sandbox story. Defer it until a plugin needs it.

## Linking

Output: `docs/plugins-next-evidence/linking.txt`.

- `marin-player-core` feature `legacy-plugins` gates:
  - `app_state`, `enrich`, `plugin_bridge`, `plugin_ui`, `plugins`, `ui_plugins`;
  - the plugin keymap parts;
  - the legacy `Settings` fields. Without the feature these are kept as raw JSON through
    `#[serde(flatten)]`, so a save doesn't lose them.
- marin-capture also depended on `marin-plugin-host` (its save pipeline). It gets the same
  feature. Without it, `no_plugins.rs` supplies an empty pipeline.
- marin-app turns both features on.
- marin-shell:
  - `default = ["js"]` (`nsh-platform-macos/js`);
  - the `--plugins` rquickjs check moved behind `legacy-plugins`. This needed two `#[cfg]` lines
    in `main.rs`; the rest is `Cargo.toml`.
- `cargo tree -i rquickjs -p marin-shell` matches nothing. The default binary has one QuickJS:
  quickjs-jit's two crates, whose lib targets are named `rquickjs_sys` and `rquickjs_core`, and
  189 `_JS_` symbols. With `--features legacy-plugins` it has a second pair, which is the clash.
- Caveat: Cargo unifies features across a workspace build. Once marin-shell depends on
  `marin-player-core`, `cargo build --workspace` turns `legacy-plugins` on there through
  marin-app. marin-shell turns that into a compile error (`marin_player_core::LEGACY_PLUGINS`
  under `js`), so workspace commands run as `--workspace --exclude marin-shell` plus
  `-p marin-shell`, until the legacy host is retired.

## Tooling

- `marin-plugin-next` (`crates/marin-plugins`, feature `tooling`) has two commands:
  - `build <src> <out> [--release]` bundles each entry with `nsh-bundler` as a library (rolldown
    plus nsh's JSX compiler; no Node). It builds against `nsh` and `@marin/host`.
  - `types <dir>` writes `nsh_js::type_definitions` for the same UI sets, plus a
    `tsconfig.base.json`.
- `tooling` switches on `nsh-core/declarations` and nsh-bundler. Hosts that only run plugins
  (marin-shell) leave it off.
- A plugin author imports from `nsh` (View, Text, signal, mount, host, fetch, timers) and from
  `@marin/host` (Marin, PlayerState). Any TypeScript 5.x checks against `sdk-next/generated`:
  `plugins-next/tsconfig.json`, where `tsc -p plugins-next` passes.
- The SDK lives in `sdk-next/` (README, generated declarations) and the samples in
  `plugins-next/`. The `nsh` CLI itself is not used: `nsh build` and `nsh publish` don't know the
  `@marin/host` specifier unless the host's crate is built into the CLI.
- `Cargo.lock` pins rolldown, oxc_resolver and oxc_index to nsh-cli 0.8.1's lock. Newer patch
  releases break nsh-bundler 0.8.1.

## Ported plugin

`plugins-next/syobocal-enricher` is today's syobocal-enricher on `@marin/host`:
- `match.js` is copied unchanged;
- the cache is in memory;
- `capabilities.network` allows only `GET https://cal.syoboi.jp`.

`plugins-next/hello` covers every surface: commands, hooks, enricher, frame processor, panel and
overlay.

## Open questions

1. **Settings.** Do plugins get a schema-driven form drawn by the shell, as today, or do they
   render their own settings in a panel? Per-plugin data could use nsh `Storage`, which needs an
   `AppOptions::storage` / `EngineConfig::storage` per plugin.
2. **Typed events.** `on(event, listener)` passes `unknown`. Typed overloads per event name, or
   `#[derive(JsObject)]` payloads, would give TSX types.
3. **Memory.** One VM per surface: what does an idle engine cost, and how many plugins are
   enabled at once? This was not measured.
4. **Windows.** `nsh-platform-windows` `AppView` is a child HWND. Does a transparent overlay
   above a D3D or Metal video child composite correctly there (W1)?
5. **Hot reload.** nsh's dev server (`AppSource::DevServer`, feature `dev`) for plugin authors.
6. **Packages.** Who runs the root key, whether third-party plugins need marin's signature (a
   re-sign through `nsh_package::resign`), and how revocation lists are distributed.
7. **Sinks and capture bytes.** Should sinks get a file path, bytes, or both? A 4 MB PNG copy into
   JS is cheap compared with an upload.
8. **Time budget.** A plugin that blocks for longer than the call budget stalls only its own
   engine thread. Shared state goes through mutexes held briefly, so the player never waits on JS.
   Should the default limits for plugins be tighter (for example 500 ms per call)?
