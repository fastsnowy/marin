---
name: marin-plugin-dev
description: >-
  Scaffolds, writes, builds, debugs, and publishes external TSX plugins for the marin DTV player
  using marin-plugin-sdk (@marin/host API v2 and nsh QuickJS UI). Use whenever creating a new marin
  plugin repository, configuring plugin.json or capabilities, building panels, overlays, windows,
  enrichers, or filters, or setting up GitHub Releases publishing for marin plugins.
---

# Developing External marin TSX Plugins

External marin plugins are written in TypeScript / TSX against `marin-plugin-sdk` and run on Native Shell (`nsh`) QuickJS VMs inside marin.

## 1. Autonomous Zero-to-Plugin Workflow

Do **not** ask the user to manually install `marin-plugin-sdk`, `typescript`, or create config files first. When asked to create a plugin in an empty or uninitialized directory, execute the full setup automatically:

1. **Detect package manager** (Node.js >= 22): use `pnpm` if `pnpm-lock.yaml` exists or `pnpm` is on `PATH`; otherwise use `npm`.
2. **Write `package.json`, `tsconfig.json`, and `.gitignore`** before installing packages:
   - `package.json`:
     ```json
     {
       "name": "marin-plugin-example",
       "version": "0.1.0",
       "private": true,
       "type": "module",
       "scripts": {
         "typecheck": "tsc --noEmit -p .",
         "build": "marin-plugin build . dist --release",
         "dev": "marin-plugin dev ."
       }
     }
     ```
   - `tsconfig.json`:
     ```json
     {
       "extends": "marin-plugin-sdk/tsconfig.base.json",
       "include": ["**/*.ts", "**/*.tsx"],
       "exclude": ["node_modules", "dist"]
     }
     ```
   - `.gitignore`: ignore `node_modules/` and `dist/`.
3. **Install the SDK and TypeScript automatically**:
   ```sh
   pnpm add -D marin-plugin-sdk typescript   # or: npm install -D marin-plugin-sdk typescript
   ```
4. **Read the bundled local specifications** (`node_modules/marin-plugin-sdk/`) before writing `plugin.json` or plugin code (see Section 2).
5. **Implement `plugin.json` and entry files** (`main.ts`, `Panel.tsx`, `Overlay.tsx`, `Window.tsx`), plus `.github/workflows/release.yml` (templates in `node_modules/marin-plugin-sdk/README.md`) if preparing a GitHub repository.
6. **Verify and report**: run `<pm> run typecheck` and `<pm> run build`, fix all errors until both exit `0`, and tell the user how to run live-reload (`設定 → プラグイン → 開発者モード` ON, run `<pm> run dev`, and turn the plugin ON in marin).

### Multi-plugin monorepo

When building several plugins in one repository, place each plugin in its own subfolder (`plugins/<name>/plugin.json`) inside a workspace (`packages: ["plugins/*", "packages/*"]`).
- `marin-plugin build . dist --release` bundles every plugin folder into `dist/<folder-name>/` (including imported workspace packages).
- `marin-plugin dev` watches all plugins and any workspace source files they import.

## 2. Local Specifications & Declarations (No Upstream Repo Needed)

Once `marin-plugin-sdk` is installed in step 3, the exact API reference and TypeScript declarations matching the installed SDK version live in `node_modules/marin-plugin-sdk/`:

- **Full API v2, manifest, settings, filter, and runtime specification**: `node_modules/marin-plugin-sdk/docs/plugins.md`
- **SDK CLI, monorepo, and GitHub Actions release workflow templates**: `node_modules/marin-plugin-sdk/README.md`
- **Authoritative TypeScript `.d.ts` declarations (generated from Rust doc comments)**:
  - `node_modules/marin-plugin-sdk/generated/types/@marin/host.d.ts` (`Marin` host API, `State`, `Action`, events, filters)
  - `node_modules/marin-plugin-sdk/generated/types/nsh/index.d.ts` (`View`, `Text`, `Scroll`, `Image`, `signal`, `computed`, `effect`, `resource`, `mount`, `Storage`, `Clipboard`)
  - `node_modules/marin-plugin-sdk/generated/types/nsh/base.d.ts` (`Slider` and `nsh/base` UI controls)
  - `node_modules/marin-plugin-sdk/generated/types/fs/promises.d.ts` (sandboxed file I/O when `capabilities.files` is granted)

Always read `node_modules/marin-plugin-sdk/docs/plugins.md` and `node_modules/marin-plugin-sdk/generated/types/` locally before using unfamiliar `@marin/host` or `nsh` APIs instead of guessing signatures.

## 3. Critical Runtime & UI Rules (Avoid Common Mistakes)

### `nsh` + QuickJS, NOT React / Web DOM / Full Node.js

- Plugins execute inside sandboxed QuickJS VMs (64 MiB JS heap, 500 ms per-call CPU budget excluding async waits, 5 s bundle load budget, 20,000 max UI nodes).
- **Never** import `react`, `react-dom`, HTML DOM elements (`<div>`, `<button>`), or Node modules outside `generated/types/` (`child_process`, `http`, etc.).
- Import UI primitives from `"nsh"` (`host`, `mount`, `signal`, `computed`, `effect`, `resource`, `View`, `Text`, `Scroll`, `Image`, `Storage`, `Clipboard`) and controls such as `Slider` from `"nsh/base"`. For persistent plugin key-value data (up to 5 MB, no capability needed), use `Storage` from `"nsh"`; for file access, use `"fs/promises"` gated by `capabilities.files` (`${dataDir}`).
- Use `class="..."` (not `className`), pressable `<View role="button" onPress={() => ...}>` (not `<button onClick>`), and marin's shadcn theme tokens (`bg-background`, `text-foreground`, `text-muted-foreground`, `bg-primary`, `text-primary-foreground`, `bg-muted`).
- Drive reactive UI with `signal(...)` and pass zero-argument functions `{() => ...}` for dynamic text or conditional subtrees. End every view entry with `mount(() => <Root />);`.

### Mandatory `Marin.attach` in View Entries

Every view entry (`Panel.tsx`, `Overlay.tsx`, `Window.tsx`) **must** call `Marin.attach` at module top level before any other `Marin.*` call:

```tsx
import { host, mount, signal, View, Text } from "nsh";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);

const state = signal(Marin.state());
Marin.on("state", (next) => state.set(next));

function Panel() {
  return (
    <View class="flex-1 gap-2 p-4 bg-background">
      <Text class="text-lg font-semibold text-foreground">Status</Text>
      <Text class="text-sm text-muted-foreground">
        {() => `${state().service?.name ?? "Idle"} / ${state().program?.name ?? state().title ?? "-"}`}
      </Text>
      <View
        role="button"
        onPress={() => Marin.run({ type: "seekBy", ms: -10_000 })}
        class="rounded-lg bg-primary px-4 py-2 items-center"
      >
        <Text class="text-primary-foreground">Back 10s</Text>
      </View>
    </View>
  );
}

mount(() => <Panel />);
```

`main.ts` runs headless and **must not** call `Marin.attach`.

### Separate QuickJS VMs per Entry

- `main`, each open panel, each overlay, and each open window run in **independent QuickJS VMs**.
- Listeners, commands (`registerCommand`), buttons (`addButton`), and filters (`setFilters`) belong to the VM that registered them and **are dropped when that panel switches tabs or that window closes**.
- Register persistent filters, commands, buttons, enrichers, title normalizers, chapter providers, and sinks in `main.ts`.
- To control persistent state from a panel or window, update plugin settings with `Marin.setSettings({ ... })` (handled via `Marin.on("settings", ...)` in `main.ts`) or send messages via `Marin.postMessage(data)` (`Marin.on("message", ...)`).
- Overlays are transparent and click-through (display-only; put `style={{ pointerEvents: "box-none" }}` on the root `<View>`). Use panels, windows, or `Marin.addButton` for interactive controls.

## 4. Strict `plugin.json` Schema

`marin-plugin build` validates `plugin.json` with `deny_unknown_fields` — any unknown property fails the build.

```json
{
  "id": "dev.example.my-plugin",
  "name": "My Plugin",
  "version": "0.1.0",
  "api": 2,
  "description": "Short description shown in marin's plugin list.",
  "main": "main.ts",
  "panels": [{ "id": "main", "title": "My Plugin", "entry": "Panel.tsx", "place": "player" }],
  "capabilities": {},
  "settings": [
    { "key": "greeting", "type": "string", "label": "Greeting", "default": "Hello" }
  ]
}
```

- `id`: reverse-DNS, 3–64 characters of `a-z 0-9 . -`, containing at least one dot, no leading/trailing `.` or `-`, no `..`.
- `version` (and optional `minMarinVersion`): `major.minor.patch` with optional `-pre` (no `+build` metadata).
- `api`: must be `2`.
- At least one surface:
  - `main`: `"main.ts"` -> outputs `main.js`
  - `panels`: `[{ "id", "title", "entry", "place"?: "player" | "capture" }]` -> `panel.<id>.js`
  - `overlays`: `[{ "id", "title", "entry" }]` -> `overlay.<id>.js`
  - `windows`: `[{ "id", "title", "entry", "width"?: 200..2000, "height"?: 200..2000, "alwaysOnTop"?: boolean }]` (opened via `Marin.openWindow(id)`; float it with `Marin.setWindowAlwaysOnTop(id, true)`) -> `window.<id>.js`
  - View `id`s must be 1–32 characters of `a-z 0-9 -`, unique within their surface kind.
- `capabilities` (**required**; use `{}` when no external OS/network access is needed):
  - Player state, `Marin.run(...)` actions, EPG/library/reservation queries, native filters, and plugin `settings` / `data/` storage require **no capabilities** (`{}`).
  - Only four capability keys exist (`process`, `webview`, `application`, etc. are rejected):
    - `network`: `{ "hosts": ["api.example.com"] }` or `{ "http": [...] }` (enables `fetch` / WebSocket)
    - `clipboard`: `true`
    - `files`: `{ "read": ["${dataDir}"], "write": [] }` (`${dataDir}`, `${home}`, etc.)
    - `ipc`: `["discord-ipc-*"]` (for `Marin.ipcConnect`; 1–100 chars of `A-Z a-z 0-9 . _ -` with optional trailing `*`; bare `"*"` is rejected)
- `settings`: optional array of `{ key, type, label, description?, default?, ... }` where `key` is `a-z 0-9 _` and `type` is `"string"` (`multiline?`), `"secret"`, `"number"` / `"integer"` (`min?`, `max?`), `"boolean"`, `"select"` (`options: [{ value, label }]`), `"file"` (`extensions?: ["lgd", "lgd2"]`), or `"folder"` (an absolute path the user picks; `fs` may read and write under it; `default` only `""` or under `"${dataDir}"`).

## 5. Common `@marin/host` Patterns

```ts
// main.ts
import { Marin, type SettingValues } from "@marin/host";

Marin.on("tuned", (service) => Marin.notify(`Tuned: ${service.name}`));

Marin.registerCommand(
  { id: "my-plugin.capture", label: "Quick Capture", shortcuts: ["secondary-shift-c"] },
  () => Marin.run({ type: "quickCapture" }),
);

Marin.addButton({ id: "my-plugin.send", label: "Export", place: "capture" }, async (image) => {
  if (!image) return;
  // image.data (Uint8Array), image.mime, image.name, image.path (temp file), image.program, image.enrichment
  Marin.notify(`${image.name} (${image.width}x${image.height})`);
});

const applyFilters = (s: SettingValues) => {
  Marin.setFilters(
    s.lgd ? [{ name: "delogo", params: { lgd: String(s.lgd) }, scope: "all" }] : [],
  );
};
applyFilters(Marin.settings());
Marin.on("settings", applyFilters);
```

When displaying a `CaptureImage` inside a capture `Panel.tsx` (`"place": "capture"`):
```ts
const image = await Marin.captureImage();
if (image) {
  const url = URL.createObjectURL(new Blob([image.data], { type: image.mime }));
  // Pass url to <Image src={url} ... /> and call URL.revokeObjectURL(previousUrl) when replaced.
}
```

Note on state events: `state`, `settings`, and `appSettings` events coalesce (latest replaces unread), whereas discrete events (`tuned`, `opened`, `stopped`, `recordingStarted`, `recordingStopped`, `captureSaved`, `caption`, `message`) queue up to 256 messages. `state` fires on non-time state changes and roughly once per second as playback time advances.

## 6. Verification, Live Reload & GitHub Releases

1. **Always verify both type-checking and manifest/bundle compilation**:
   ```sh
   pnpm tsc --noEmit -p .
   pnpm marin-plugin build . dist --release
   ```
2. **Live-reload in marin (`marin-plugin dev`)**:
   - In marin, open **設定 → プラグイン** and turn on **開発者モード** (Developer Mode).
   - Run `pnpm marin-plugin dev .` (polls every 300 ms and writes to `<state>/plugins-dev/<id>/`; `MARIN_STATE_DIR` overrides `<state>`).
   - Turn the plugin ON in marin's plugin list; marin hot-reloads engines, overlays, open panels, and open windows within ~500 ms on every save.
3. **Publishing via GitHub Releases**:
   - **Single plugin** (users install as `owner/repo`, tag `v1.0.0`): attach the flat files in `dist/*` (`plugin.json`, `main.js`, `panel.<id>.js`, `overlay.<id>.js`, `window.<id>.js`) directly to a GitHub Release (`gh release create v1.0.0 dist/*`).
   - **Monorepo** (users install as `owner/repo/<name>`, tag `<name>@v1.0.0`): attach the flat files in `dist/<name>/*` to a non-draft, non-prerelease GitHub Release tagged `<name>@v1.0.0`.
   - Ready-to-use GitHub Actions workflows for both single-plugin and monorepo releases are in `node_modules/marin-plugin-sdk/README.md`.
