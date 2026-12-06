# marin-plugin-sdk

Types, the `Plugin` base class and runtime helpers for [marin](https://github.com/fastsnowy/marin) plugins.

marin provides this module to plugins at run time as `"marin"`. Install the package under that name so editors and `tsc` resolve the same import:

```sh
npm install -D marin@npm:marin-plugin-sdk@^0.2.0
```

`marin-plugin init <id>` creates a project set up this way (esbuild, TypeScript, `"marin"` kept external when bundling).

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

## Exports

- **`Plugin`** and its spec types: `CommandSpec`, `PanelSpec`, `OverlaySpec`, `ProcessorSpec`, `EnricherSpec`, `SinkSpec`, `ChapterProviderSpec`, `Registration`, `EventRef`, `PluginEventOf`.
- **Storage cache**: `createJsonCache` (`JsonCache`).
- **EPG / broadcast text**: `stripAribMarkers`, `foldFullwidth`, `extractSeriesTitle`, `extractEpisode`, `normalizeChannelName`, `formatJstDate`, `parseRfc3339Unix`.
- **Binary / IPC**: `normalizeHostPath`, `bytesToBase64`, `base64ToBytes`, `buildMultipartFormData` (`MultipartPart`), `DiscordIpcOpcode`, `encodeDiscordIpcFrame`, `decodeDiscordIpcFrame`.
- **Host types** (also from `marin-plugin-sdk/types`): `MarinHostApi`, `PlayerContext`, `PluginContext`, `ProcessorContext`, `ProgramInfo`, `Enrichment`, `Capture`, `Frame`, `OverlayItem`, `PanelView`, `PluginEvent`, `ChapterInfo`, `SettingsSchema`, and the global `marin`.
- **`marin-plugin-sdk/globals`**: types for `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal` and the timer functions.

## Documentation

The plugin guide, manifest and permissions, host API and CLI: https://github.com/fastsnowy/marin/blob/main/docs/plugins.md
