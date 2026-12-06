# marin-plugin-sdk

Types, the `Plugin` base class, runtime helpers and the `marin-plugin` CLI for [marin](https://github.com/fastsnowy/marin) plugins.

Developing and verifying plugins against a prebuilt marin app requires only Node.js (>= 22); marin's source code and Rust toolchain are not needed.

## Quickstart

Scaffold a plugin project, link it into marin's plugins folder, and start watch builds:

```sh
npx marin-plugin-sdk init dev.example.title
cd dev.example.title
npm install
npm run install-dev   # typechecks, builds main.js, validates and links into marin
npm run dev           # rebuilds main.js on every change; marin reloads it automatically
```

Turn the plugin on in marin (**設定 → プラグイン**). For a single-file TypeScript plugin with no build step, pass `--template minimal`:

```sh
npx marin-plugin-sdk init dev.example.quick --template minimal
npx marin-plugin-sdk install-dev dev.example.quick --link
```

## Installing in an existing project

marin provides this module to plugins at run time as `"marin"`. Install the package under that alias so editors and `tsc` resolve `"marin"`, and `marin-plugin` is added to `node_modules/.bin`:

```sh
npm install -D marin@npm:marin-plugin-sdk@^0.2.0
```

## Usage

```ts
import { Plugin, extractEpisode, extractSeriesTitle, type ProgramInfo } from "marin";

export default class TitleEnricher extends Plugin {
  onload() {
    this.addEnricher({
      id: "title",
      name: "Parse title",
      enrich: (program: ProgramInfo) => {
        if (!program.name) return null;
        const ep = extractEpisode(program.name);
        return { work: extractSeriesTitle(program.name), episode: ep.episode, subtitle: ep.subtitle };
      },
    });
  }
}
```

with a `manifest.json` beside it:

```json
{ "id": "dev.example.title", "name": "Title", "version": "0.1.0", "minAppVersion": "0.1.0",
  "main": "main.ts", "permissions": { "program": true } }
```

`Plugin` only exists inside marin: constructing it under Node.js throws. Bundle npm packages your plugin uses into its entry file (esbuild with `external: ["marin"]`); marin does not resolve `node_modules`.

For `fetch`, timers and `AbortController` types in a project without DOM or Node types, add `"types": ["marin/globals"]` to `compilerOptions`.

## CLI (`marin-plugin`)

`marin-plugin-sdk` installs a prebuilt `marin-plugin` binary for macOS (`arm64`), Windows (`x64`) and Linux (`x64`) via `optionalDependencies`, running the same QuickJS sandbox as the marin app:

```sh
npx marin-plugin validate .
npx marin-plugin run . --list
npx marin-plugin run . --ext copy-title --input '{"program":{"name":"News"}}'
npx marin-plugin install-dev . --link
npx marin-plugin pack .
```

On other platforms, build `crates/marin-plugin-cli` from source and set `MARIN_PLUGIN_BINARY` to the binary path.

## Exports

- **`Plugin`** and its spec types: `CommandSpec`, `PanelSpec`, `OverlaySpec`, `ProcessorSpec`, `EnricherSpec`, `SinkSpec`, `ChapterProviderSpec`, `Registration`, `EventRef`, `PluginEventOf`.
- **Storage cache**: `createJsonCache` (`JsonCache`).
- **EPG / broadcast text**: `stripAribMarkers`, `foldFullwidth`, `extractSeriesTitle`, `extractEpisode`, `normalizeChannelName`, `formatJstDate`, `parseRfc3339Unix`.
- **Binary / IPC**: `normalizeHostPath`, `bytesToBase64`, `base64ToBytes`, `buildMultipartFormData` (`MultipartPart`), `DiscordIpcOpcode`, `encodeDiscordIpcFrame`, `decodeDiscordIpcFrame`.
- **Host types** (also from `marin-plugin-sdk/types`): `MarinHostApi`, `PlayerContext`, `PluginContext`, `ProcessorContext`, `ProgramInfo`, `Enrichment`, `Capture`, `Frame`, `OverlayItem`, `PanelView`, `PluginEvent`, `ChapterInfo`, `SettingsSchema`, and the global `marin`.
- **`marin-plugin-sdk/globals`**: types for `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal` and the timer functions.

## Documentation

The plugin guide, manifest and permissions, host API and CLI: https://github.com/fastsnowy/marin/blob/main/docs/plugins.md
