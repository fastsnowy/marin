# Writing marin plugins

A marin plugin is one JavaScript or TypeScript file (an ES module) plus a manifest.
marin runs it in an embedded QuickJS engine, so the same file runs on macOS and Windows and nothing needs to be compiled.

There are two layouts:

- **A folder** holding `plugin.toml`, the entry file (`main.js` by default), and an optional settings schema.
- **A single `.js` or `.ts` file** whose first comment is the manifest (see [Single-file plugins](#single-file-plugins)).

Types for editor completion are in [`plugins/marin-plugin.d.ts`](../plugins/marin-plugin.d.ts).
Copy it next to your plugin and add `/// <reference path="./marin-plugin.d.ts" />` at the top of the file.

## TypeScript

An entry file ending in `.ts` (or `.mts`) is loaded as TypeScript: marin removes the types and runs the rest.

- There is no type checking. Run `tsc --noEmit` yourself if you want it.
- `enum`, constructor parameter properties (`constructor(private x: number)`), `as` and `satisfies` work.
- A `namespace` that holds values is dropped without a word; use an object or plain exports instead.
  Decorators are not supported and fail to load.
- As with JavaScript plugins, there is no `import` of other files.
- Line numbers are kept, so an error points at the right line of the `.ts` file.
- It costs about 15 ms the first time the plugin loads in a session.

marin uses [Sucrase](https://github.com/alangpierce/sucrase), vendored as `crates/marin-plugin-host/vendor/sucrase.js` and regenerated with `scripts/vendor-sucrase.sh`.

## Extension points

A plugin implements exactly one world.
One plugin can offer several extensions of that world, each with its own id.
Every export receives that id as its first argument.

| `world =` | Runs | Required exports | `marin` host API |
| --- | --- | --- | --- |
| `processor` | On the captured frame, before the PNG is written | `accepts`, `process` | No |
| `enricher` | Before the capture is named | `enrich` | Yes |
| `sink` | After the PNG is written | `send` | Yes |
| `overlay` | Over the video, polled once per second | `render` | Yes |
| `panel` | In the side panel, polled once per second | `render` | Yes |

Every world may also export `configure(settings)`.
The host calls it once per instance, before any other export, with the user's settings object (`{}` when none are set).
Throw from it to reject bad settings.

The host loads a plugin on first use, not at app start.
For a processor, first use is when the app builds its pipeline, because the host asks it which formats it accepts.

### Processor

```js
export function accepts(id) { return ["rgb8"]; }      // "yuv420p", "rgb8", or both
export function process(id, frame) { /* ... */ }
```

- The host runs the extension at the earliest stage it accepts.
  A `yuv420p` extension runs on the decoded frame, before RGB conversion.
  An `rgb8` extension runs on the 1920x1080 RGB image.
- Within a stage, extensions run in the order the user configured.
- `frame` is `{ width, height, format, planes: [{ data: Uint8Array, stride }] }`.
  Edit `planes[i].data` in place and return nothing, or return a new frame object.
  It must keep the same width, height, and format.
  Planes may have any stride that holds the rows.
- A `yuv420p` frame has three planes: Y at full size, then U and V at half width and half height.
  Strides can be wider than the picture.
- An `rgb8` frame has one plane of packed R, G, B bytes.

A processor gets no `marin` object and no `console`.
It cannot log, store data, or reach the network.

### Enricher

```js
export function enrich(id, program) {
  return { work: "灯台守のマリン", episode: "9", tags: ["新番組"] };
}
```

`program` is `{ name, service, broadcastTime }`; any of them may be `null`.
Return `work`, `episode`, and `tags`.
Leave a field out, or return `null`, when you have no answer.

The host merges the answers of all enrichers.

- A field the app already set wins.
- Otherwise, for `work` and `episode`, the first non-empty answer in configured order wins.
- Tags are the union, in order of first appearance.

The merged `work` names the capture folder and file.

### Sink

```js
export function send(id, capture) { /* ... */ }
```

`capture` is `{ path, mime, data, meta }`.
`path` is the saved file's absolute path, `data` is the encoded bytes as a `Uint8Array`, and `meta` holds work, episode, tags, program, service, source, `pts90k`, `broadcastTime`, `capturedAt`, width, and height.
The file is on disk when `send` runs.
Throw to report a failure to the user.

### Overlay

```js
export function render(id, program, elapsedMs) {
  return [{ corner: "top-right", text: program.name ?? "", subtext: "LIVE", accentRgba: 0x3db2ffff }];
}
```

Return a list of badges.
`corner` is `top-left`, `top-right`, `bottom-left`, or `bottom-right`.
`subtext` and `accentRgba` (a `0xRRGGBBAA` number) are optional.
`elapsedMs` is the playback time since the stream started.

### Panel

```js
export function render(id, program) {
  return { title: "番組情報", rows: [{ label: "局", value: program.service ?? "-" }], body: null };
}
```

`rows` and `body` are optional.

Overlay and panel plugins are polled on a worker thread, and only while one of their extensions is turned on, so a slow plugin never stalls playback.

## Host API

Every world except `processor` gets a global `marin` object and a `console` that writes to the plugin log.
Every call checks the manifest's `[permissions]` first.

| Call | Needs | Notes |
| --- | --- | --- |
| `marin.log(level, message)` | Nothing | `level` is `debug`, `info`, `warn`, or `error`. Lines over 4 KiB are cut. |
| `marin.storage.get(key)` | `storage = true` | Returns a `Uint8Array`, or `null` for a key that was never set. |
| `marin.storage.getText(key)` | `storage = true` | The same, decoded as UTF-8. |
| `marin.storage.set(key, value)` | `storage = true` | `value` is a `Uint8Array` or a string. Keys are 1 to 128 characters of `A-Z a-z 0-9 . _ -`. Values are at most 1 MiB. |
| `marin.http.request(req)` | A matching entry in `hosts` | Synchronous. `http` and `https` only. Redirects are not followed. Responses are cut at 16 MiB. |

`req` is `{ method?, url, headers?, body? }`.
`method` defaults to `GET`; `headers` is an object or a list of `[name, value]` pairs; `body` is a string or a `Uint8Array`.
The response is `{ status, headers, body }` with `text()` and `json()` helpers.
A non-2xx status is returned, not thrown.

A refused call throws and sends nothing.
If the exception leaves your export, the host reports a permission error for that call.

Storage lives in `<plugin data dir>/<plugin id>/storage/`.
Each plugin sees only its own keys.

Every world, processors included, also has `TextEncoder`, `TextDecoder` (UTF-8), `atob`, and `btoa`.
There is no `fetch`, no timers, no `import` of other files, and no Node or browser APIs.
If you want npm packages, bundle them into one ES module file first, for example with `esbuild --bundle --format=esm`.

## The manifest

`plugin.toml` sits next to the entry file.
The host rejects any key it does not know, including unknown permission names.

```toml
id = "dev.example.eagle-sink"   # 1-64 of a-z 0-9 . _ -, starts with a letter or digit
name = "Send to Eagle"
version = "0.1.0"               # semver
app_min_version = "0.1.0"       # the oldest marin that can load it
entry = "main.js"               # relative path inside the plugin folder
world = "sink"                  # processor, enricher, sink, overlay or panel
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
| `hosts` | list of strings | Hosts that `marin.http.request` may reach. An empty list means no network. |
| `storage` | bool | `marin.storage` works. |
| `capture` | bool | The plugin receives captured images. A sink must set it. |
| `program` | bool | The plugin learns what is being watched. An enricher must set it. |

Without `program`, a sink still runs, but the host blanks `work`, `episode`, `tags`, `program`, `service`, and `source` in its `meta`.
Overlay and panel plugins without `program` get a `program` whose fields are all `null`.

A processor must not set `hosts` or `storage`, because it has no host API.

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

## Single-file plugins

A plugin can be one `.js` or `.ts` file dropped straight into the plugins directory.
The file must start with a block comment whose first word is `@marin-plugin`, followed by the same TOML as `plugin.toml` without `entry`:

```js
/* @marin-plugin
id = "dev.example.invert"
name = "Invert"
version = "0.1.0"
app_min_version = "0.1.0"
world = "processor"

[[extension]]
id = "invert"
label = "Invert colours"
*/

export function accepts() {
  return ["rgb8"];
}

export function process(_id, frame) {
  const data = frame.planes[0].data;
  for (let i = 0; i < data.length; i++) data[i] = 255 - data[i];
}
```

## Sandbox and limits

- A plugin sees no files, sockets, environment variables, or processes. It only has what the host API above gives it.
- Each plugin runs in its own QuickJS runtime, capped at 256 MiB.
- Loading the module plus `configure` has 2 seconds.
  Each processor, enricher, overlay, and panel call has 2 seconds.
  Each sink call has 30 seconds, HTTP time included.
  Each `marin.http.request` has 10 seconds.
- An exception that leaves an export, a timeout, or running out of memory fails that call alone.
  The host drops the instance and starts a fresh one on the next call, so module-level state is lost and `configure` runs again.
  Other plugins and the capture carry on.
- A failing processor is skipped, and the capture is saved without it.
- The host reads the entry file once. Restart marin, or reload plugins from the settings, after editing it.

QuickJS is an interpreter, so pixel loops are slow.
On an M-series Mac, `invert` over a whole 1920x1080 RGB frame takes about 270 ms, against 0.1 ms in Rust; passing the frame in and out without touching it costs about 0.3 ms.
A processor that touches only a region, such as `lgd-delogo`, is cheap.
One that touches every pixel works, but adds a visible pause to each capture.
`crates/marin-plugin-host/examples/measure.rs` measures these numbers; its header has the command.

## Examples

The `plugins/` folder holds working plugins.

- `lgd-delogo`: removes a translucent station logo using an `.lgd` / `.lgd2` logo file.
- `syobocal-enricher`: looks up work and episode on しょぼいカレンダー.
- `eagle-sink`: posts each capture to Eagle's `/api/item/addFromPath`.
- `misbehave`: a test fixture that throws, loops, or eats memory. Do not install it.

`scripts/build-plugins.sh` copies each one into an installable folder in `plugins/dist/`.
Their behaviour is tested from Rust in `crates/marin-plugin-host/tests/examples.rs`.
The processor, offline enricher and overlay used in those tests are test-only plugins in `crates/marin-plugin-host/tests/support/fixtures.rs`.

## Install a plugin

In marin, open **設定 → プラグイン**. There are three ways in:

- **URL から追加** takes a link:
  - a GitHub repository, `https://github.com/owner/repo` or just `owner/repo` (its default branch);
  - a folder in one, `https://github.com/owner/repo/tree/<branch>/<path>` (branch names with `/` do not work here);
  - a file in one, `https://github.com/owner/repo/blob/<branch>/<file>.ts`;
  - its releases, `https://github.com/owner/repo/releases` (the newest stable release, else the newest pre-release) or `.../releases/tag/<tag>`: a `.zip` asset, preferring one with `plugin` in its name, else the source;
  - any direct link to a `.zip`, `.js` or `.ts`.
- **ファイルから追加...** takes a `.zip`, a `.js` / `.ts` file, or a folder.
- **Dragging** one of those onto the marin window does the same.

marin then lists every plugin it found, with its version, whether it updates an installed one, and every permission it asks for (hosts spelled out).
Nothing is installed and no plugin code runs until you press インストール.
Untick a plugin to leave it out.
Installed plugins start switched off; turn on their extensions in the list below.

The search looks for folders with a `plugin.toml` and for `.js` / `.ts` files that start with `/* @marin-plugin`, down to six folders deep, skipping dot-folders and `node_modules`.
A plugin with the same id as an installed one replaces it, wherever the old one was.
Settings and storage are kept, because they live under the id.
Downloads are limited to 64 MiB and archives to 256 MiB unpacked; only public GitHub repositories work.

**フォルダを開く** opens the plugins directory, where you can also copy or delete plugins by hand:

- macOS: `~/Library/Application Support/marin/plugins/`
- Windows: `%APPDATA%\marin\plugins\`

Installed plugins are stored as `<id>/` folders or `<id>.js` / `<id>.ts` files.
Plugin data goes in the sibling folder `plugin-data/`.

### Updates

A plugin installed from a GitHub link gets `plugin-data/<id>/source.json`, which records the link, its kind (`github_release`, `github_repo`, `github_tree`, `github_blob` or `direct`), the owner, repository, ref, path, release tag and the installed version.
The update check reads that file and compares the installed version with the `version` in the manifest the link offers now:

- A repository, folder or file link is downloaded again from the same branch or ref.
- A releases link, including `.../releases/tag/<tag>`, is checked against the newest release. If its tag is the one installed, nothing is downloaded.
- An update is offered only when the remote version is higher by semver. A new release that keeps the version is not offered.
- Plugins installed from the same link share one check.
- Plugins installed from a local file, placed by hand, or from a fixed `.../releases/download/...` or `.../archive/...` link are not checked.

Installing the update keeps settings and storage and rewrites `source.json`.
Installing the same id from a local file removes `source.json`.

## Share a plugin

Any of these can be installed from its URL:

- A GitHub repository with one plugin at its root, or several in subfolders. Users paste `owner/repo`.
- A GitHub release with a `.zip` of plugin folders attached (name it `*plugin*.zip` if the release has other zips). Users paste the repository's `/releases` link and always get the latest.
- A single `.ts` or `.js` file in a repository or a gist's raw link.

Bump `version` in the manifest when you publish a change, so users see the update in the review.
