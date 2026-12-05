# Writing marin plugins

A marin plugin is one WebAssembly component plus a `plugin.toml` manifest.
The same `.wasm` file runs on macOS and Windows.
You can write it in any language that builds a `wasm32-wasip2` component.
marin ships a Rust SDK, the `marin-plugin` crate.

The interface is the WIT package `marin:plugin@0.1.0` in [`wit/marin-plugin.wit`](../wit/marin-plugin.wit).
That file is the source of truth for every type on this page.

## Extension points

A plugin implements exactly one world.
One plugin can offer several extensions of that world, each with its own id.

| World | `world =` | Runs | Host imports |
| --- | --- | --- | --- |
| `processor-plugin` | `processor` | On the captured frame, before the PNG is written | None |
| `enricher-plugin` | `enricher` | Before the capture is named | `marin:plugin/host` |
| `sink-plugin` | `sink` | After the PNG is written | `marin:plugin/host` |

Every world also exports `configure`.
The host calls it once per instance, before any other export.
It receives the user's settings as a JSON object string, `"{}"` when none are set.

### Processor

```wit
accepts: func(id: string) -> list<pixel-format>;
process: func(id: string, frame: frame) -> result<frame, string>;
```

- `accepts` returns the formats the extension takes: `yuv420p`, `rgb8`, or both.
- The host runs the extension at the earliest stage it accepts.
  A `yuv420p` extension runs on the decoded frame, before RGB conversion.
  An `rgb8` extension runs on the 1920x1080 RGB image.
- Within a stage, extensions run in the order the user configured.
- `process` must return a frame with the same width, height, and format.
  Planes may have any stride that holds the rows.
- A `yuv420p` frame has three planes: Y at full size, then U and V at half width and half height.
  Strides can be wider than the picture.
- An `rgb8` frame has one plane of packed R, G, B bytes.

A processor has no host imports.
It cannot log, store data, or reach the network.

### Enricher

```wit
enrich: func(id: string, program: program-info) -> result<enrichment, string>;
```

`program-info` holds the EPG program name, the service, and the broadcast time.
Return `work`, `episode`, and `tags`.
Leave a field empty when you have no answer.

The host merges the answers of all enrichers.

- A field the app already set wins.
- Otherwise, for `work` and `episode`, the first non-empty answer in configured order wins.
- Tags are the union, in order of first appearance.

The merged `work` names the capture folder and file.

### Sink

```wit
send: func(id: string, capture: capture) -> result<_, string>;
```

`capture` holds the saved file's absolute path, its MIME type, the encoded bytes, and `capture-meta`.
The file is on disk when `send` runs.

## Host functions

Sinks and enrichers import `marin:plugin/host`.
Every function checks the manifest's `[permissions]` first.

| Function | Needs | Notes |
| --- | --- | --- |
| `log(level, message)` | Nothing | Lines over 4 KiB are cut. |
| `storage-get(key)` | `storage = true` | Returns `none` for a key that was never set. |
| `storage-set(key, value)` | `storage = true` | Keys are 1 to 128 characters of `A-Z a-z 0-9 . _ -`. Values are at most 1 MiB. |
| `http-request(req)` | A matching entry in `hosts` | `http` and `https` only. Redirects are not followed. Responses are cut at 16 MiB. |

A refused call returns `denied` and sends nothing.
If your export then returns an error, the host reports a permission error for that call.

Storage lives in `<plugin data dir>/<plugin id>/storage/`.
Each plugin sees only its own keys.

## The manifest

`plugin.toml` sits next to the component.
The host rejects any key it does not know, including unknown permission names.

```toml
id = "dev.example.eagle-sink"   # 1-64 of a-z 0-9 . _ -, starts with a letter or digit
name = "Send to Eagle"
version = "0.1.0"               # semver
app_min_version = "0.1.0"       # the oldest marin that can load it
wasm = "eagle_sink.wasm"        # relative path inside the plugin folder
world = "sink"                  # processor, sink or enricher
settings_schema = "settings.schema.json"   # optional, JSON Schema for the settings object

[permissions]
hosts = ["localhost:41595"]
storage = false
capture = true
program = true

[[extension]]
id = "add-from-path"            # same rules as the plugin id
label = "Add to Eagle"
```

Declare at least one `[[extension]]`.
Extension ids must be unique within the plugin.

### Permissions

Every permission is off unless the manifest turns it on.

| Key | Type | Meaning |
| --- | --- | --- |
| `hosts` | list of strings | Hosts that `http-request` may reach. An empty list means no network. |
| `storage` | bool | `storage-get` and `storage-set` work. |
| `capture` | bool | The plugin receives captured images. A sink must set it. |
| `program` | bool | The plugin learns what is being watched. An enricher must set it. |

Without `program`, a sink still runs.
The host blanks `work`, `episode`, `tags`, `program`, `service`, and `source` in its `capture-meta`.

A processor must not set `hosts` or `storage`, because it has no host imports.

`hosts` entries take these forms:

- `example.com` matches that host on any port.
- `example.com:8080` matches that host on port 8080 only.
- `*.example.com` matches every subdomain, but not `example.com` itself.
- `*` matches any host.
- `[::1]:8080` matches an IPv6 literal.

Matching uses the host name in the URL.
The host does not check where the name resolves.

### Settings

A plugin reads its settings in `configure`.
The host keeps them in `<plugin data dir>/<plugin id>/settings.json`.
The app changes them through `Host::set_settings`, and the plugin restarts on its next call.
The host checks only that the settings are a JSON object.
It does not validate them against `settings_schema` yet.

## Sandbox and limits

- WASI gives the plugin no filesystem directories, no sockets, no environment variables, and no arguments.
  Clocks and random numbers work.
- Standard error is kept in memory.
  When a call crashes, its last lines appear in the error, so a Rust panic message reaches the user.
- Memory is capped at 256 MiB per instance.
- Each processor call, enricher call, and `configure` call has 2 seconds.
  Each sink call has 30 seconds, HTTP time included.
  Each `http-request` has 10 seconds.
- A call that runs out of time or memory, or that traps, fails alone.
  The host drops that instance and starts a fresh one on the next call.
  Other plugins and the capture carry on.
- A failing processor is skipped, and the capture is saved without it.

The host compiles a plugin and starts it on first use, not at app start.
For a processor, first use is when the app builds its pipeline, because the host asks it which formats it accepts.

## Build a plugin in Rust

1. Create a library crate with `crate-type = ["cdylib"]`.
2. Add `marin-plugin` as a dependency.
3. Implement the world's `Guest` trait (`configure`) and the interface's `Guest` trait.
4. Call the world's export macro once.
5. Build with `cargo build --release --target wasm32-wasip2`.
6. Put the `.wasm` file and `plugin.toml` in one folder.

A minimal processor:

```rust
use marin_plugin::processor::{self, exports::marin::plugin::processor as api};
use marin_plugin::types::{Frame, PixelFormat};

struct Invert;

impl processor::Guest for Invert {
    fn configure(_settings: String) -> Result<(), String> {
        Ok(())
    }
}

impl api::Guest for Invert {
    fn accepts(_id: String) -> Vec<PixelFormat> {
        vec![PixelFormat::Rgb8]
    }

    fn process(_id: String, mut frame: Frame) -> Result<Frame, String> {
        frame.planes[0].data.iter_mut().for_each(|b| *b = 255 - *b);
        Ok(frame)
    }
}

processor::export_processor!(Invert);
```

Sinks use `marin_plugin::sink` and `sink::export_sink!`.
Enrichers use `marin_plugin::enricher` and `enricher::export_enricher!`.
Both call host functions through `marin_plugin::sink::marin::plugin::host`.

`wasm32-wasip2` builds a component directly.
You do not need `cargo component`.

## Examples

The `plugins/` folder holds working plugins.

- `frame-filters`: `invert` (rgb8) and `blank-rect` (yuv420p, a stand-in for delogo).
- `eagle-sink`: posts each capture to Eagle's `/api/item/addFromPath`.
- `episode-enricher`: reads work and episode from names such as `#9` and `第9話`.
- `misbehave`: a test fixture that panics, loops, or eats memory. Do not install it.

Build them all with `scripts/build-plugins.sh`.
Each result folder in `plugins/dist/` is ready to install.

## Install a plugin

Copy the plugin folder into the plugins directory.

- macOS: `~/Library/Application Support/marin/plugins/`
- Windows: `%APPDATA%\marin\plugins\`

Plugin data goes in the sibling folder `plugin-data/`.

## Other languages

Any toolchain that produces a component for one of the worlds works.
Generate bindings from `wit/marin-plugin.wit` with that language's WIT tool.
Examples are `componentize-py`, `jco componentize`, and TinyGo with `wit-bindgen-go`.
The component may import WASI 0.2 interfaces.
The host provides them with the restrictions above.

## Not yet

These extension points wait for the redesigned app UI:

- **overlay**: draw over the video.
- **panel**: a side panel with plugin content.
- **commands**: actions in the command palette and key bindings.

Each one will be a new world in `marin:plugin`.
A new world does not change the existing ones.
