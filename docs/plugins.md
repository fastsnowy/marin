# Plugins: TSX on Native Shell's JS runtime

Status: API v1 fixed in P2a, 2026-12-09; the shell host landed in P2c. The npm SDK
(`marin-plugin-sdk` 0.3.0) ships the declarations and the `build` / `types` CLI. `dev` is built
in the repository and not yet in a published SDK; `new` and `check` (P2d) are not built yet.
Code: `crates/marin-plugins`, `plugins/` (samples), `sdk/`. Evidence: `docs/plugins-next-evidence/`
(the folder keeps its P1/P2 name).

Plugins are written in TSX and run on nsh 0.9.0's QuickJS runtime, with no other JS engine.
They are not compatible with the earlier rquickjs plugin API (`manifest.json` and a `Plugin`
class), which F2 removed together with its SDK and plugins. Those plugins (syobocal-enricher,
lgd-delogo, eagle-sink) will be rebuilt on this API separately. The samples in `plugins/` are
`hello`, `delogo` and a syobocal spike port.

## Writing a plugin today

With the npm SDK, in a plugin's folder:

```sh
pnpm add -D marin-plugin-sdk typescript
# tsconfig.json: { "extends": "marin-plugin-sdk/tsconfig.base.json", "include": ["**/*.ts", "**/*.tsx"] }
pnpm tsc -p .
pnpm marin-plugin build . dist
```

From the repo:

```sh
# Declarations of nsh and @marin/host, and a tsconfig.base.json that resolves them
cargo run -p marin-plugins --bin marin-plugin -- types sdk/generated
# Type check (any TypeScript 5.x; plugins/tsconfig.json extends sdk/generated)
npx -p typescript@5.9.3 tsc -p plugins
# Bundle main.js, panel.<id>.js, overlay.<id>.js and plugin.json
cargo run -p marin-plugins --bin marin-plugin -- build plugins/hello target/plugins/hello
# Install the built folder (developer mode) and start marin
cargo run --release -p marin-shell -- --install-plugin target/plugins/hello fixtures/sample.ts
# Or rebuild into marin's developer folders on each change; marin reloads the plugin
cargo run -p marin-plugins --bin marin-plugin -- dev plugins/hello
```

The layout of a plugin and a short example are in `sdk/README.md`.

## Decisions at a glance

| Question | Decision |
| --- | --- |
| Manifest | `plugin.json` with `api: 1`, `main`, `panels[]`, `overlays[]`, required `capabilities` (`network`, `clipboard`, `files`), `settings[]`. Validated on load. |
| Settings forms | A declarative schema in the manifest, rendered by marin's settings window (P2c). The host stores the values per plugin and delivers them. |
| Events | Six typed events via `Marin.on` overloads, so `tsc` rejects unknown names and wrong payloads. Each engine has a bounded inbox. State events coalesce and are never dropped. Discrete events are dropped when the inbox is full. `emit` never blocks. |
| Extension points | Commands with shortcuts, enricher, sink, chapter provider, notifications, native filters, region processor. Each has a host call path on `Plugin` and a test. |
| Frames | Whole-frame work runs in native Rust filters that a plugin selects with `Marin.setFilters` (name, params, region). JS only gets regions of up to 512×512. marin ships `delogo`, which runs on the video thread under a per-frame deadline and on captures (P2b). |
| Views | `Plugin::open_view` returns everything the shell needs for an `AppView`: host channel and params, bundle, transparency, limits, data dir. Lifecycle: open, reload and close. |
| Limits | 64 MiB heap, 500 ms per call, 5 s to load and 20,000 nodes per VM. Measured cost: see Limits. |
| Distribution | Unsigned, as in Obsidian. The author attaches the `marin-plugin build` output to a GitHub Release; the user enters the repository, sees the plugin and its capabilities, and installs. marin checks the latest release for a newer `version` and updates on a button press. Built folders load only in developer mode. See Distribution and updates. |

## Architecture

```
            marin (Rust)                                 one QuickJS VM per box below
 ┌───────────────────────────────┐  Bridge + Inbox (per   ┌──────────────────────────────┐
 │ marin_plugins::Plugin          │  engine): events,  ──▶ │ main.js        headless      │
 │  manifest, settings,           │  commands, calls       │                Engine        │
 │  capabilities, limits,         │ ◀── Outgoing: notify,  │ panel.<id>.js  AppView       │
 │  shared player state           │  commands, filters     │ overlay.<id>.js AppView,     │
 └───────────────────────────────┘                         │                transparent   │
                                                           └──────────────────────────────┘
                                   all import "@marin/host" (nsh #[module] Marin)
```

- **`@marin/host`.** An nsh UI set (`#[native_module("@marin/host")]`) with one `#[module]`, `Marin`.
  It is served to every plugin engine next to `nsh_base::registry()` (`marin_plugins::ui_sets()`).
  Its TypeScript declarations are generated from the Rust doc comments.
- **Binding an engine to its plugin.** A headless engine gets its `Bridge` through
  `EngineConfig::context`. A view gets a random token in its launch parameters and calls
  `Marin.attach(host.params.marin)`. The token stays valid until the host drops the `View`, so a
  reload can attach again.
- **Per-engine JS state** lives in a thread-local, because each engine has its own thread:
  listeners, commands and providers. `attach` resets it, so a reloaded VM never sees its
  predecessor's callbacks.
- `marin-plugins` must not depend on `marin-player-core`. With Cargo feature unification, that
  dependency was what pulled the rquickjs host into its test binaries while that host existed. The
  shell is what joins plugins to the player and the keymap.

## Manifest (`plugin.json`)

```json
{
  "id": "dev.marin.hello",
  "name": "Hello",
  "version": "0.2.0",
  "api": 1,
  "description": "…",
  "main": "main.ts",
  "panels": [{ "id": "main", "title": "Hello", "entry": "Panel.tsx" }],
  "overlays": [{ "id": "title", "title": "番組名", "entry": "Overlay.tsx" }],
  "capabilities": {
    "network": { "hosts": ["api.example.com"] },
    "clipboard": true,
    "files": { "read": ["${dataDir}"], "write": [] }
  },
  "settings": [{ "key": "greeting", "type": "string", "label": "あいさつ", "default": "こんにちは" }]
}
```

`Manifest::parse` refuses unknown keys and reports every problem at once:

- `id` is reverse-DNS: 3–64 of `a-z 0-9 . -`, with at least one dot.
- `version` is `major.minor.patch[-pre]`.
- `api` must equal `API_VERSION` (1).
- The manifest has at least one entry.
- View ids are 1–32 of `a-z 0-9 -` and unique per kind.
- The settings schema is valid (see below).

**Entries.** `main` is headless logic. `panels` and `overlays` are views, each a TSX file with an
id and a title. The bundles are `main.js`, `panel.<id>.js` and `overlay.<id>.js`.

**Capabilities** are required. `{}` reaches nothing beyond the plugin's own engines and data
directory. P1 found that a missing key granted everything, so the key can't be left out now.
The allowed keys are a subset of nsh's capability JSON:

- `network`: nsh's own `network` object (`hosts`, or `http` rules with methods and schemes).
- `clipboard`: a boolean.
- `files`: becomes nsh's `fs`. Its roots are `read` and `write` lists such as `${dataDir}` or
  `${home}/Pictures`.

`Capabilities::to_nsh` builds the JSON that `Bundle::with_capabilities_json` uses. Other nsh capabilities (process, webview, application, …) are refused. A
request must pass both the declaration and the user's grant (`Plugin::granted`), and nsh checks
every redirect hop.

## Settings

**Decision: a declarative schema that the host renders.** The alternative was a settings panel
written by the plugin in TSX. Reasons for the schema:

- Plugins without a view need settings too. syobocal-enricher, eagle-sink and lgd-delogo are
  headless or filter-only, so a panel would mean UI written only for settings.
- The form is drawn before any VM starts. A disabled plugin, or one that fails to load, can still
  be configured.
- Values are checked in Rust before the plugin sees them. A plugin can't save a value that breaks
  its own schema.
- marin's settings window keeps one look, one keyboard model and Japanese labels.
- The host knows which fields are secrets and which are file paths. P2c can mask secrets and move
  them into the OS keychain (deferred, below). A `file` field's path can go to a native filter
  with no `files` capability in JS.
- The three settings schemas of the earlier plugins carry over one to one, so their rebuilds
  need no redesign.

A plugin that needs a richer UI (lists, previews) builds a panel and keeps that data in its own
storage. The schema covers the configuration.

**Schema.** `settings` is an ordered list of fields:

| Field key | Meaning |
| --- | --- |
| `key` | 1–64 of `a-z 0-9 _`, unique. |
| `type` | `string`, `secret`, `number`, `integer`, `boolean`, `select`, `file`. |
| `label`, `description` | Shown in the form (Japanese). |
| `default` | Checked against the field. Without one: `""`, `0` (or `min`), `false`, or the first option. |
| `min`, `max` | `number` and `integer`. |
| `multiline` | `string`: a text area. |
| `options` | `select`: `[{ "value", "label" }]`, required. |
| `extensions` | `file`: the extensions the picker offers. |

**Storage and delivery.**

- The host calls `Plugin::set_data_dir(<marin data>/plugins/<id>)`.
- Saved values go to `settings.json` there, which the host owns and writes atomically through a
  temp file and a rename.
- The plugin's own nsh storage goes to `data/`. `View::data_dir` and the headless engine's
  `EngineConfig::data_dir` point there.
- `Plugin::settings()` returns the saved values over the defaults. A saved value that no longer
  fits its field, after a plugin update, falls back to the default. Keys the manifest no longer
  has are dropped.
- `Plugin::set_settings(values)` validates and returns every error. It saves, updates what
  `Marin.settings()` returns, and emits the `settings` event.
- In JS, `Marin.settings(): SettingValues` returns `Record<string, string | number | boolean>`;
  `Marin.on("settings", …)` delivers changes.

## `@marin/host` API v1

| Function | Purpose |
| --- | --- |
| `attach(token)` | Binds a view to its plugin. A view calls it first. |
| `id()`, `player()`, `program()`, `settings()` | Plugin id, `PlayerState`, the guide's `Program \| null`, `SettingValues`. |
| `notify(text, level?: "info" \| "warn" \| "error")` | A notice over the player, cut at 512 characters. |
| `registerCommand(spec: CommandSpec, run)` | `spec`: `{ id, label, shortcuts? }`. Shortcuts are in marin's keymap syntax (`secondary-shift-h`) and checked when registered. |
| `on(event, listener) => () => void` | Typed events (below). |
| `provideEnricher(program => Enrichment \| null \| Promise<…>)` | Programme metadata. |
| `provideChapters(media => Chapter[] \| Promise<…>)` | Chapters for the timeline. |
| `provideSink(file => void \| Promise<void>)` | A saved capture or recording. |
| `setFilters(FilterSpec[])` | Native whole-frame filters. |
| `provideRegionProcessor(region, (frame, w, h) => Uint8Array)` | JS on a region of at most 512×512. |

The data types are generated from `crates/marin-plugins/src/api.rs` into
`sdk/generated/types/@marin/host.d.ts`: `PlayerState`, `Program`, `Enrichment`, `Chapter`,
`MediaInfo`, `SinkFile`, `Recording`, `CaptureSaved`, `Tune`, `CommandSpec`, `FilterSpec` and
`Region`. They follow the earlier SDK's shapes (`ProgramInfo`, `Enrichment`, `ChapterInfo`), so rebuilt
plugins keep their logic. Values the plugin returns are converted with nsh's `JsObject` rules:
a wrong shape is an error for that call, not a crash.

## Typed events and delivery

| Event | Payload | Kind |
| --- | --- | --- |
| `player` | `PlayerState` (mode, service, title, paused, positionMs, durationMs, recording) | state |
| `program` | `Program \| null` | state |
| `settings` | `SettingValues` | state |
| `recording` | `{ state: "started" \| "stopped", path, durationMs? }` | discrete |
| `captureSaved` | `{ path, mime, width, height, program? }` | discrete |
| `tune` | `{ service, networkId?, serviceId? }` | discrete |

**Typing.** `Marin.on` has one overload per event (`#[overload]` with string-literal types), so
the declarations carry no catch-all `string` signature. `plugins/type-checks.ts` pins this
with `@ts-expect-error` lines: an unknown event name, a wrong listener parameter, a missing field,
a wrong notification level, a wrong enricher or chapter result, and a command without a label.
`tsc -p plugins` fails if any of them stops being an error. In Rust, `Plugin::emit` takes
the `Event` enum.

**Delivery rules** (`bridge::Inbox`):

1. `emit` queues the event only for engines with a listener for that name, and never blocks. It
   takes a mutex that the engine thread holds only for a pop.
2. Each engine has one FIFO inbox (`Plugin::queue`, default 256) for events, commands and calls.
   Messages run in order. Each listener call is its own `call_async` and is awaited, so it gets
   its own JS turn and its own time budget.
3. **State events coalesce.** A new `player`, `program` or `settings` event replaces the queued
   one of the same name and moves to the back. State events don't count toward the capacity, so
   the newest state always arrives, and at most three are ever queued.
4. **Discrete events, commands and calls** are refused when the inbox already holds `queue` of
   them. A refused event is counted (`Plugin::dropped()`). A refused call fails at once with "the
   plugin is busy".
5. If a listener runs past the call budget, only that call is cut off. The next message is
   delivered. This is the P1 drop bug: with `post`, one cut-off turn dropped everything queued
   behind it.

Tests:

- `a_slow_listener_gets_the_newest_state_and_discrete_events_in_order_up_to_the_queue` (a 2 ms
  listener, 300 player and 300 recording events, `queue = 64`). It checks four things:
  - the last state arrives;
  - fewer than 300 player events run;
  - recordings arrive in order;
  - delivered plus dropped is exactly 300.

  When coalescing is turned off, the test fails (checked by mutation).
- `a_call_past_its_budget_is_cut_off_and_the_plugin_goes_on`: the P1 drop bug.

## Extension points

| Point | Plugin side | Host call path | Test (`tests/headless.rs`) |
| --- | --- | --- | --- |
| Commands and shortcuts | `registerCommand(spec, run)` | `Plugin::commands()` → keymap and palette. `Outgoing::Commands` means "bind again". `Plugin::run_command(id)` runs it on the engine that registered it. | `commands_register_with_their_shortcuts_and_run_by_id` |
| Enricher | `provideEnricher` | `Plugin::enrich(&Program, timeout) -> Option<Enrichment>` | `the_enricher_gets_a_programme_and_returns_typed_metadata` |
| Sink | `provideSink` | `Plugin::sink(SinkFile, timeout)` | `the_sink_gets_a_capture_with_its_bytes_and_a_recording_by_path` |
| Chapter provider | `provideChapters` | `Plugin::chapters(&MediaInfo, timeout) -> Vec<Chapter>` | `the_chapter_provider_answers_for_a_file` |
| Notifications | `notify(text, level)` | `Plugin::take_outgoing()` → `Outgoing::Notify` | `notifications_carry_their_level_and_are_cut_to_length` |
| Native filters | `setFilters` | `Outgoing::Filters` → `FilterChain::set` | `a_plugin_selects_native_filters_and_processes_a_small_region_in_js` |
| Region processor | `provideRegionProcessor` | `Plugin::process_region(&mut YuvFrame, timeout)` | same |
| Events | `on(...)` | `Plugin::emit`, `set_player`, `set_program`, `set_settings` | `typed_events_reach_their_listeners`, `settings_are_validated_saved_per_plugin_and_delivered` |

How each extension point works:

- **Calls.** A call goes to the engine that provided the extension point (`Plugin::provides()`).
  It blocks its caller for at most `timeout`, so the shell makes these calls from a worker, never
  from the player thread. Nothing provided gives an error right away.
- **Keymap.** Command shortcuts are defaults. The user's overrides live in the keymap settings
  under `(plugin id, command id)`. P2c added that `BindingTarget` in
  `marin-player-core::keymap` and feeds it from `Plugin::commands()`. Panel and overlay engines
  can register commands too; closing the view removes them.
- **Sinks.** Decision (P1 open question 7): a sink gets the path, the metadata and, for a capture
  only, the bytes as a `Uint8Array`. A 4 MB PNG copy costs little next to an upload. A recording
  gets its path only, because the file can be gigabytes. eagle-sink's `addFromPath` needs only
  the path. A plugin that must read a recording declares `files.read` for that root.
- **Notifications.** Notices are cut at 512 characters (`MAX_NOTIFY_CHARS`). How they are shown
  (toast, queue, rate) is up to the shell (P2c).

## Frame processing contract (P2b)

Measured in P1: JS costs 69.7 ms for a whole 1440×1080 frame, against a frame budget of 16.7 ms.
So:

- **Plugin side.**
  - `Marin.setFilters([{ name, params, region? }])` replaces the plugin's filters; `[]` turns
    them off.
  - `name` names a filter marin ships. `params` is that filter's own JSON. `region` limits the
    filter to a rectangle; without it the filter covers the whole frame.
  - A plugin typically calls `setFilters` again from `on("settings")`. `plugins/delogo`
    passes its `file` setting's path in `params`, and the Rust filter reads the `.lgd`.
  - The declarations type `FilterSpec` per filter (`DelogoFilter | InvertFilter`), so `tsc`
    rejects a delogo spec without `lgd` or with an unknown param.
- **Host side** (`marin_plugins::filter`):
  - `trait NativeFilter: Send { fn configure(&mut self, params) -> Result<(), String>; fn apply(&mut self, frame: &mut YuvFrame, region: Region); }`
  - `trait FilterFactory: Send + Sync { fn create(&self, name) -> Option<Box<dyn NativeFilter>>; }`
  - `YuvFrame` is borrowed yuv420p planes with strides. The pipeline adapts its frames to it.
  - `FilterChain` holds every plugin's active filters, in order. `set(plugin, specs, factory)`
    reports unknown names and refused params, and leaves those filters out. `apply(frame)` clips
    each region to the frame on even coordinates.
  - `NativeFilters` is the factory the shell uses. It offers `delogo` only. `StubFilters`
    (`invert`) is for tests; hello's `invert_logo` is refused in the shell. No other filter was
    added because no repo plugin needs one.
  - `apply_within(frame, budget)` runs the chain under a deadline (see Native filters below).
- **JS regions.** `provideRegionProcessor(region, process)` accepts at most `MAX_REGION_PIXELS`
  (512×512). The host crops the region as packed yuv420p, calls JS and pastes the result back.
  A result of the wrong size is refused and leaves the frame as it was. The region is fixed when
  the processor is registered; calling again changes it. Whoever hosts plugins in the shell calls
  `process_region` from the video thread with what is left of the frame's budget, and on a
  timeout shows the frame unchanged (not wired yet, see Deferred).
- **Threads.** `FilterChain` runs on the video pipeline's thread. `Outgoing::Filters` reaches it
  through the shell's drain of `take_outgoing()`, which calls `CoreHandle::set_filters(plugin,
  specs)`, so JS never touches a frame that the pipeline holds.

### Native filters (P2b)

- **delogo.** `marin_plugins::filter::Delogo` is the earlier lgd-delogo plugin's maths in Rust: the same
  `.lgd` / `.lgd2` parser, the inverse blend in YC48 with f64 and JavaScript's rounding, and the
  same chroma averaging over each 2×2 block. Params: `{ lgd, logoIndex?, strength?, offsetX?,
  offsetY? }`, numbers truncated as the JS did. The logo's own position (plus the offsets) says
  where it works; a spec `region` only narrows that. The output equals the JS plugin's byte for
  byte: `tests/fixtures/delogo/reference.mjs` ran the old `main.js` once on a 256×144 frame with a
  logo that is clipped by the frame edge, sits on odd coordinates, and has negative, zero and
  over-full depths, and its output is committed as `expected.yuv`.
- **Where filters run.** The shell's presenter, the closure marin passes to `Player::open`
  through `PlayerCore`, calls `Filters::play` on the decoded yuv420p `VideoFrame` on the video
  thread, then hands the frame to the platform's presenter. On macOS that frame goes to Metal as
  planes. On Windows it is then converted to BGRA. So both platforms filter the same yuv420p
  planes, in place, and filters never see BGRA. With no filter on, `play` reads one atomic and
  returns: no lock, no copy.
- **Deadline.** The filters get `BUDGET` (8.3 ms, half a field period at 59.94 fps) per frame.
  `FilterChain::apply_within` leaves out a filter whose last run took longer than what remains of
  the budget, and returns it as `Skipped`. A filter can't be stopped midway, so its last cost
  predicts the next one. Each time it is left out, that cost halves, so a filter that overran
  once is tried again a few frames later instead of never. Playback never waits for a filter
  beyond one overrun. The shell prints one `filters:` line a second (frames, mean and max ms,
  skipped, and which filters overran), next to the player's meter.
- **Captures.** `marin_capture::FrameFilter` is what a capture runs each decoded frame through:
  the session around the frame on screen (before the preview's downsampling), the capture
  window's jumps, and the full-resolution decode a save or copy makes. `PlayerCore::set_capture_filter`
  takes it, and the capture window gets it from `CoreHandle::capture_filter`. It is built from the
  same specs as playback but holds a chain of its own, without a deadline, so a capture never
  takes the video thread's lock and always applies every filter.
- **Without a plugin.** `marin --filters FILE.json` turns on a `FilterSpec[]` as plugin
  `cli`. The check scripts use it; `scripts/make-logo-fixture.sh` writes `fixtures/logo.ts` (a
  synthetic logo burned in) and `fixtures/logo-filters.json`.
- **Feature.** marin-shell links marin-plugins only with its default `js` feature; a build
  without it has no plugins and no filters.

Bench (`cargo run --release -p marin-plugins --example frame_bench`,
`docs/plugins-next-evidence/frame-bench.txt`): see Measurements.

## Panel and overlay mount contract (for P2c)

`Plugin::open_view(Surface::Panel(id) | Surface::Overlay(id)) -> View`. The shell builds an
`AppView` from it:

| `View` field | `AppOptions` / call | Meaning |
| --- | --- | --- |
| `host: HostChannel` | `AppOptions::host` | Params `{ marin: token, kind: "panel" \| "overlay", view: id }`. |
| `bundle: Bundle` | `view.load(bundle.into())` | Already carries the capabilities, the user's grant and the app id. |
| `transparent` | `AppOptions::transparent` | `true` for overlays. |
| `limits` | `AppOptions::limits` | `Plugin::limits`. |
| `data_dir` | `AppOptions::data_dir` | The plugin's `data/`, shared by all of its VMs. |

What the shell gives a view, and how:

- **Size.** The `AppView` frame, set by the shell's layout:
  - a panel gets the drawer's width and the window's height;
  - an overlay gets the video rect.

  The plugin reads the size from nsh's environment (`window`) and lays out with flex.
- **Theme tokens.** `AppView::set_theme_overrides(Some(json))` with marin's theme as shadcn
  `cssVars` JSON, built from `marin-shell::theme`. The view then styles with `bg-background`,
  `text-foreground`, `bg-primary`, … Light and dark follow the system appearance. hello's panel
  uses only tokens.
- **Host module handle.** `Marin.attach(host.params.marin)` binds the view to the same plugin
  state as its `main`: player, programme, settings, events and notifications.
- **Input.** An overlay's root uses `style={{ pointerEvents: "box-none" }}`, so only its own
  controls take input.

Lifecycle:

1. **Open.** `open_view`, `AppView::new`, `load`. The view's code calls `attach`. Until then its
   `Marin` calls are no-ops.
2. **Reload.** `view.load(plugin.bundle(&view.surface)?.into())` on the same `AppView`. The new VM
   attaches with the same token. What the old VM registered (listeners, commands, providers) is
   dropped, and `Outgoing::Commands` is sent so the keymap updates. For a plugin update, the shell
   opens the new `Plugin` and opens its views again.
3. **Close.** Drop the `AppView`, then the `View`. Dropping the `View` withdraws the token,
   removes the engine's commands and providers, and sends `Outgoing::Commands`. A VM that tries
   to attach after that is not bound.

Test: `a_view_attaches_reloads_and_detaches_with_its_view` runs the panel bundle in a headless
engine with the view's `HostChannel`, which is how an `AppView` passes it. It checks open, reload
and close. `examples/shell_demo.rs` mounts hello's panel and overlay in real `AppView`s through
`open_view` (screenshot: `docs/plugins-next-evidence/panel-overlay.png`, from P1).

nsh 0.8.1 can't mount a TSX subtree inside a Rust root, so each view is its own `AppView` and VM,
a sibling `NSView` (or child HWND) that the shell window places. P2c owns that layout.

## In the shell (P2c)

Code: `crates/marin-shell/src/plugins/` (host, store, views, drawer, conversions),
`crates/marin-shell/src/settings/plugins.rs` (the プラグイン page). Check:
`scripts/check-plugins.sh`. Evidence: `docs/evidence/shell-p2c/`.

**Where plugins live.** The old host's rule is kept: everything is under marin's state folder
(`MARIN_STATE_DIR`, else the OS data folder), as the doc above already said for data.

| Path | What |
| --- | --- |
| `plugins/<id>/bundle/` | The plugin as installed from its release: `plugin.json` and its bundles. |
| `plugins/<id>/source.json` | The repository (`owner/name`) and release tag it came from, for update checks. |
| `plugins/<id>/settings.json`, `plugins/<id>/data/` | The plugin's saved settings and its own storage (`Plugin::set_data_dir`). An update keeps them. |
| `plugins-dev/<id>/` | Built folders, loaded only in developer mode. |
| `plugins/host.json` | The plugins turned on and developer mode. |

A folder under `plugins/` without a `bundle/` (such as an earlier plugin or a signed package from
before) is not loaded. A newly installed plugin is off until the user turns it on, as before.

**Host.** `plugins::Host` is a process-wide object that the core thread, the windows and a pump
thread share:

- On start it loads every plugin and starts the enabled ones' `main` engines. A plugin that does
  not load stays in the list with its error, so it can still be removed.
- The core thread calls `Host::observe` after each tick. It sends `player` when anything but the
  position changed, or the position moved by a second or more. It looks for a new programme every
  500 ms and after a tune, an open or a reconnect. It also sends `tune` (a live tune finished) and
  `recording` (started, stopped). With no plugin running, `observe` reads one atomic and returns.
- A capture save sends `captureSaved`. Sinks get every saved capture with its bytes, and every
  finished recording by path, each call on its own thread.
- Enrichers are asked about each new programme, off the core thread, and their answers are merged:
  the first plugin to name a field wins, and tags are joined. The merged enrichment:
  - fills the capture metadata (`Meta`) when a capture opens;
  - fills the file name preview on the ファイル名 page (it replaces the D4 placeholder that
    repeated the programme name as the work);
  - shows under the programme details as 「プラグインによる情報」.
- Chapter providers are asked when a file or recording opens. The first non-empty answer goes on
  the timeline (`Command::SetChapters`).
- A plugin that starts its enricher or chapter provider after the programme or file arrived is
  asked again as soon as the pump sees the new provider.
- The pump drains `take_outgoing()` every 50 ms:
  - `Notify` goes to the player's notice (`Command::Notify`), so plugin notices use the same
    corner pill and the same 6 s timeout as marin's own.
  - `Filters` goes to `CoreHandle::set_filters`. The specs left out (an unknown name, refused
    params) are shown on the plugin's card as 「使えないフィルタ」.
  - `Commands` rebinds the keymap.
- **JS regions.** `Filters::play` (P2b) runs the native filters, then each running plugin's
  region processor with what is left of the 8.3 ms budget (`Host::process_regions`). A plugin that
  does not answer in time leaves its region unchanged for that frame.
- Disabling a plugin drops its engine, turns its filters off and closes its views. Removing it
  also deletes its folder and its data.

**Keymap.** `BindingTarget::PluginCommand { plugin, command }`
and `PluginBinding` in `marin-player-core::keymap`:

- The user's shortcuts are stored in `Settings::plugin_command_keys` under `plugin-id/command-id`.
  Until then, the shortcuts the plugin registered apply.
- `plugin_command_conflicts` reports clashes with the player's own shortcuts and between plugins.
- The player window binds the enabled plugins' commands in its `Player && !Search` context, next
  to its own (`plugins::drawer::bind`).
- The プラグイン page lists each command with its keys. Rebinding them in the ホットキー page is
  not built yet (Deferred).

**Panel drawer.** The bottom bar shows a puzzle button while an enabled plugin has a panel. It
opens a drawer at the right, the same size and place as the programme details drawer. Its frame
is a Rust component: one tab per panel, reload (runs the bundle again from disk, which is what
`marin-plugin dev` copies), and close. Its body is the panel's own `AppView` (`Plugin::open_view`):

- One panel runs at a time. Switching tabs closes the old view (VM, token, commands) and opens the
  new one.
- macOS: the view's `NSView` is a subview of the player's view, over the drawer's body, and follows
  window resizes with autoresizing.
- Windows: a child window of the player's, placed again on `WM_SIZE`.
- The view gets marin's theme as shadcn `cssVars`, so `bg-background`, `text-foreground` and
  `bg-primary` match the player's panels.

**Overlays.** Each enabled plugin's overlays are mounted over the whole video as soon as the plugin
runs. They close when it is disabled, removed or replaced. An overlay is above the player's own
view, so it draws over the player's bars and drawers too. Plugins keep their overlay content away
from the top bar and the right edge (hello's sits at the top right, under the title bar).

- macOS: the overlay's `AppView` is transparent and sits in a holder `NSView` whose `hitTest:`
  returns nil, above the player's view and below an open panel. nsh's root view takes every mouse
  event inside it, so without the holder an overlay would block the player's chrome. So overlays
  show but get no input on macOS. hello's overlay has no controls, and the `pointerEvents:
  "box-none"` contract is kept for a later nsh that hit-tests through.
- **Windows (how it composes; checked only on Windows CI and by the user).**
  - nsh 0.8.1 composes transparency only for top-level windows (`AppOptions::transparent`:
    "top-level windows only"). The video is not a separate window either: `marin-video` draws
    with Direct2D inside the player's own nsh surface. So a transparent child `HWND` over the
    video would draw opaque.
  - Instead the overlay is a top-level, frameless, transparent nsh window (DirectComposition,
    premultiplied alpha). The player's window owns it (`GWLP_HWNDPARENT`), so it stays above the
    player and minimizes with it, and it has `WS_EX_TRANSPARENT | WS_EX_NOACTIVATE |
    WS_EX_TOOLWINDOW`: clicks go through to the player, it never takes focus, and it has no
    taskbar button.
  - It covers the player's client area. It is moved on the owner's `WM_MOVE` and `WM_SIZE`
    (`windows/win.rs` calls `plugins::follow`).
  - The desktop compositor (DWM) blends it over the player's surface. Whether its alpha blends
    over the D2D video without flicker has not been checked: `cargo check` cannot run here, and
    only CI compiles the code path. Also, `nsh-platform-windows` 0.8.1 does not yet pass
    `nsh_engine::with_inline_root` in `AppView::load` (unlike `nsh-platform-macos` 0.8.1), so
    `mount(...)` in an embedded view opens an implicit `"main"` window on Windows until the next
    nsh release.

**プラグイン page.**

- **List.** Each installed plugin, with:
  - its switch and version;
  - 開発 for a developer folder, 実行中 while its engine runs;
  - the repository it came from, and 更新 (vX.Y.Z) when a newer release is found;
  - its capabilities in words (「なし（自分のデータフォルダのみ）」 for `{}`);
  - its views, commands with shortcuts, and active filters;
  - its last error;
  - 削除, which takes a second press to confirm.
- **Settings form.** Rendered from the schema:
  - `string`: a text field (`multiline`: a text area);
  - `secret`: a masked field;
  - `number` and `integer`: a field parsed on Enter;
  - `boolean`: a switch;
  - `select`: segmented buttons;
  - `file`: a field and 参照..., which offers the field's `extensions`.

  Each change goes through `Plugin::set_settings`, so a value the schema refuses shows its error
  under the form and is not saved.
- **Install.**
  - A field takes `owner/repo` or a GitHub link; 追加 fetches the latest release and shows the
    plugin's name, version, id, repository and tag, and capabilities, with インストール and
    キャンセル, before anything is downloaded beyond `plugin.json`.
  - 更新を確認 checks every plugin installed from a repository (marin also checks once on start).
    更新 on a card installs the newer release at once, or first shows the capabilities it adds.
  - フォルダを追加... picks a built folder and copies it to `plugins-dev/<id>/` (developer mode
    only).
  - `marin --install-plugin <dir | owner/repo>` does the same from the command line. A
    repository opens the プラグイン page with its prompt.
- **Developer mode.** A switch. Turning it on or off loads or unloads the developer folders.

**Frame filters (P2b).** P2b landed before this phase ended, so the page shows each plugin's active
filters (「フィルタ」) and the ones the video path refused. `plugins/delogo` is driven by the
check script: its `.lgd` set in the form turns delogo on in the video path.

## Limits

`marin_plugins::default_limits()`, applied to every VM unless the host overrides
`Plugin::limits`:

| Limit | Default | nsh's embedded default | Why |
| --- | --- | --- | --- |
| Heap | 64 MiB | 256 MiB | An idle VM's JS heap is 0.34 MiB and its whole cost about 2 MiB (Measurements). The syobocal cache stays under 1 MiB. 64 MiB still fits a decoded capture several times over. |
| Call budget | 500 ms | 2 s | P1 open question 8. An enricher that waits on `fetch` is not affected, because awaiting is not a call. |
| Load budget | 5 s | 10 s | Bundles are small. |
| Nodes | 20,000 | 200,000 | A panel is a few hundred nodes. |

**The player thread is never stalled by a plugin:**

- JS runs only on engine threads.
- `emit`, `set_player`, `set_program` and `set_settings` only take short mutexes, which JS
  never holds across a call.
- Calls block their caller only up to their timeout, and the shell makes them off the player
  thread.
- `a_runaway_plugin_never_stalls_the_caller`: a plugin stuck in `for (;;) {}` takes 20,000
  emits in under 200 ms (they are dropped or coalesced), and an enrich with a 50 ms timeout
  returns within 150 ms.
- `a_call_past_its_budget_is_cut_off_and_the_plugin_goes_on`: after the budget, the plugin
  serves the next event.

## Distribution and updates

Plugins are not signed. As in Obsidian, an author publishes a plugin on GitHub and a user installs
it by its repository. Code: `crates/marin-shell/src/plugins/{remote,store}.rs`.

**Release format.** The repository's latest release (`GET /repos/{owner}/{repo}/releases/latest`,
which leaves out drafts and pre-releases) carries `plugin.json` and every bundle it lists as
separate assets: `main.js`, `panel.<id>.js`, `overlay.<id>.js`. That is the `marin-plugin build`
output as it is:

```sh
marin-plugin build . dist
gh release create v1.2.0 dist/*
```

The tag name is free. `plugin.json`'s `version` decides what is newer (semver). One repository
holds one plugin. `sdk/README.md` has a workflow that does this on a tag.

**Install.** marin downloads `plugin.json` first and shows the plugin and its capabilities. On
インストール it downloads the bundles the manifest lists to `plugins/.<id>.download/` and moves them
to `plugins/<id>/bundle/` only once all arrived, then writes `source.json`.

- File names come from the validated manifest (ids are `a-z 0-9 . -`), never from the server.
- An asset over 16 MiB, a missing bundle or a manifest that does not validate stops the install,
  and the installed version stays.
- An id installed from another repository is refused until the user removes it, so a repository
  cannot take over another plugin's settings and data.
- An id loaded from a developer folder is refused too.

**Updates.** On start and on 更新を確認, marin fetches each installed plugin's latest release and
its `plugin.json`. A higher `version` shows 更新 on the card. Nothing updates by itself. An update
that declares capabilities the installed version does not have shows them first. Settings and
storage are kept.

**What is not checked.** There is no signature. marin trusts the repository the user entered, as
Obsidian does. Capabilities still apply, so a plugin reaches only what its manifest declares and
the prompt showed. The GitHub API allows 60 unauthenticated requests an hour per address; one
check costs one request per plugin, plus one asset download.

`MARIN_GITHUB_API` points marin at a stand-in for the API. The tests and `check-plugins.sh` use
one.

**npm SDK** (`marin-plugin-sdk`, `sdk/`). The package holds the generated declarations
(`generated/`), a `tsconfig.base.json` for a plugin's `tsconfig.json` to extend, and a
`marin-plugin` launcher. The launcher runs the native binary from the optional dependency for the
platform: `@fastsnowy/marin-plugin-darwin-arm64`, `-linux-x64` (musl) or `-win32-x64`.
`MARIN_PLUGIN_BINARY` overrides it, for other platforms or a local build. The SDK version is
independent of marin's. Its declarations are those of the marin API it was built from.
`.github/workflows/publish-sdk.yml` builds the binaries, generates the declarations and publishes
all four packages on an `sdk-v<version>` tag. A manual run defaults to `--dry-run`. To release:
bump `version` in `sdk/package.json`, its `optionalDependencies` and `sdk/npm/*/package.json`
together (`node sdk/scripts/stage-cli.mjs --check` and CI verify they match), then push the tag.

**CLI** (`marin-plugin`). Today the bin in `crates/marin-plugins` has `build`, `types` and `dev`;
P2d adds the rest:

| Command | Does |
| --- | --- |
| `marin-plugin new <dir> [--panel] [--overlay]` | Scaffolds `plugin.json`, `main.ts`, the views, `tsconfig.json` and the generated types. |
| `marin-plugin types [<dir>]` | Writes the `nsh` and `@marin/host` declarations for the installed marin API. |
| `marin-plugin check [<dir>]` | Validates the manifest (`Manifest::parse`), then runs `tsc --noEmit` if TypeScript is installed. |
| `marin-plugin build [<dir>] [--out <dir>] [--release]` | Bundles every entry (`build::build`). |
| `marin-plugin dev [<dir>]` | Builds on each change and copies to `plugins-dev/<id>/`. marin, in developer mode, reloads the plugin's engines and views. |

**Developer loop** (`marin-plugin dev`, `marin_plugins::dev`). The CLI looks at the plugin's
sources every 300 ms (skipping `node_modules`, `dist`, `target` and dot folders), builds into
`plugins-dev/.<id>.tmp`, and renames that over `plugins-dev/<id>/`, so marin never reads a
half-written folder. A failed build prints its error and leaves the last good folder. The state
folder is found as marin finds it, so `MARIN_STATE_DIR` applies to both. marin, in developer mode,
checks every 500 ms for a dev folder whose `plugin.json` is newer than when it was read, or a new
one, and loads it again (`Host::reload_changed_dev`): the headless engine restarts, overlays open
again, and an open panel opens again from the new bundle. Settings and storage are kept, since they
live under `plugins/<id>/`. A dev folder whose manifest has another id does not load. A new plugin
is off until turned on, as with フォルダを追加.

## Measurements

### Memory per VM

`cargo run --release -p marin-plugins --example vm_memory -- 10`, Apple Silicon, macOS 26
(`docs/plugins-next-evidence/vm-memory.txt`). The example measures the process footprint
(`phys_footprint`) for 10 hello plugins, each its own `Plugin`, after one warm-up engine. Panels
run without native views.

| Measured | MiB |
| --- | --- |
| Process base, after one warm-up engine (tokio runtime, network stack) | 9.3 |
| Each headless engine (`main.js`) | 1.95 |
| Each panel engine (`panel.main.js`, mounted with nsh's approximate text engine) | 2.38 |
| **Headless and one panel, per plugin** | **4.33** |
| JS heap of a panel VM (nsh perf monitor, after a GC) | 0.34 |

Ten plugins with a panel each add about 43 MiB. Most of a VM's cost is the engine (thread stack,
core, op queue), not the JS heap. That cost is why marin starts a view's VM only while the view
is shown, and keeps only `main` running for an enabled plugin. The perf monitor reads the heap
only after a GC that follows node changes, so a headless VM, which has no nodes, reports none.

The panel figure leaves out the native views (`NSView`s, layers), which the platform owns. The
JS heap limit is not the cost; it is the most a VM may grow.

### Frames

`docs/plugins-next-evidence/frame-bench.txt`, 1440×1080 yuv420p:

| Work | ms per frame (mean / p95) |
| --- | --- |
| Native `invert` filter over the whole frame (`FilterChain`) | 0.105 / 0.152 |
| Native `delogo`, 480×200 logo (`tests/filters.rs`, release, idle; `p2b/tests.txt`) | 0.538 / 0.564 |
| `delogo` in marin while playing `fixtures/long.ts` (`filters:` lines, `p2b/tests.txt`) | 0.498 mean, 4.86 max, 0 skipped |
| JS delogo over a 322×120 region (crop, copy in, JS, copy out, paste) | 3.55 / 4.30 |
| P1, for reference: JS invert of the whole Y plane | 69.7 / 71.1 |

The budget at 59.94 fps is 16.7 ms, shared with decoding and drawing. Regions of logo size fit in
JS; whole frames don't, so the API offers them only through native filters.

## Deferred, with owners

| Item | Owner |
| --- | --- |
| Windows plugin views and overlay (an owned, transparent top-level nsh window over the player, see In the shell). Compiles in CI only; blending over the D2D video is unchecked, and `nsh-platform-windows` 0.8.1 lacks `with_inline_root` on `AppView::load`. | Windows CI, then hardware in G1 / next nsh |
| Secrets (`secret` fields) in the OS keychain instead of `settings.json`. The form masks them; they are still saved in plain text. | Open. Keychain access needs a crate and a Windows Credential Manager path. |
| Overlay input on macOS. nsh's root view takes every click, so overlays are display-only. | Open, with the next nsh |
| Rebinding plugin commands on the ホットキー page. The storage and the conflict check exist (`keymap::plugin_command_conflicts`). | Open |
| The rest of the `marin-plugin` CLI (`new`, `check`) | P2d |
| Rebuilding the earlier plugins (syobocal-enricher with its missing-`Title` bug, lgd-delogo, eagle-sink) | Separate, later |
| Hot reload through nsh's dev server (`AppSource::DevServer`). `marin-plugin dev` uses build-and-copy until then. | P2d |
| WASM for third-party native-speed filters | No owner. Reopen when a plugin needs a filter marin doesn't ship. It would add a second runtime and its own sandbox. |

## Linking

Output: `docs/plugins-next-evidence/linking.txt` (from P1).

- marin has one QuickJS, nsh's (quickjs-jit, 189 `_JS_` symbols). The rquickjs host exported the
  same unprefixed `JS_*` symbols and the linker kept one of each, so the two could not share a
  binary. F2 removed rquickjs, so workspace commands run as single `--workspace` invocations.

## Tooling

- `marin-plugin` (`crates/marin-plugins`, feature `tooling`) has two commands:
  - `build <src> <out> [--release]` bundles each entry with `nsh-bundler` as a library (rolldown
    and nsh's JSX compiler; no Node).
  - `types <dir>` writes the declarations of `nsh` and `@marin/host`, plus a
    `tsconfig.base.json`.
- Hosts that only run plugins (marin-shell) leave `tooling` off.
- `Cargo.lock` pins rolldown, oxc_resolver and oxc_index to nsh-cli 0.8.1's lock. Newer patch
  releases break nsh-bundler 0.8.1.
- The `nsh` CLI is not used, because `nsh build` doesn't know the `@marin/host` specifier.
