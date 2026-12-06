# marin-plugin-sdk

TypeScript types, typed definition builders, and runtime helpers for [marin](https://github.com/howamun-day/marin) plugins.

## Installation

Install as a devDependency for editor completion and `tsc --noEmit` type checking:

```sh
pnpm add -D marin-plugin-sdk
```

Requires Node.js >= 22.0.0 when running build or test tooling locally.

## Usage

### Direct import in marin (no build step)

marin embeds `marin-plugin-sdk` as a built-in ES module in its QuickJS plugin runtime and strips TypeScript types from `.ts` / `.mts` entry files on load. Plugins can import runtime helpers and builders from `"marin-plugin-sdk"` without bundling:

```ts
/* @marin-plugin
id = "dev.example.enricher"
name = "Title Enricher"
version = "0.1.0"
app_min_version = "0.1.0"

[permissions]
program = true

[[extension]]
id = "main"
world = "enricher"
label = "Parse title"
*/

import { definePlugin, extractEpisode, extractSeriesTitle } from "marin-plugin-sdk";

export default definePlugin({
  enrichers: {
    main: {
      enrich(program) {
        if (!program.name) return null;
        const ep = extractEpisode(program.name);
        return {
          work: extractSeriesTitle(program.name),
          episode: ep.episode,
          subtitle: ep.subtitle,
        };
      },
    },
  },
});
```

### Bundling with third-party npm packages

marin's QuickJS module loader resolves only `"marin-plugin-sdk"`. If your plugin imports other npm packages or local modules at runtime, bundle the entry into a single ES module:

```sh
esbuild src/main.ts --bundle --format=esm --outfile=main.js
```

You can either bundle `marin-plugin-sdk` into `main.js` or mark `--external:marin-plugin-sdk` so QuickJS loads the built-in copy.

### Type-only usage

If your plugin uses no runtime helpers, import types only (erased at load time):

```ts
import type { PlayerContext, PluginDefinition } from "marin-plugin-sdk";
// or from the types subpath:
import type { SettingsSchema } from "marin-plugin-sdk/types";
```

## Exports

- **Builders**: `definePlugin`, `defineProcessor`, `defineEnricher`, `defineSink`, `defineOverlay`, `definePanel`, `defineCommand`, `defineHook`, `defineChapterProvider`
- **Storage cache**: `createJsonCache` (`JsonCache`)
- **EPG / broadcast text**: `stripAribMarkers`, `foldFullwidth`, `extractSeriesTitle`, `extractEpisode`, `normalizeChannelName`, `formatJstDate`, `parseRfc3339Unix`
- **Binary / HTTP / IPC**: `normalizeHostPath`, `bytesToBase64`, `base64ToBytes`, `buildMultipartFormData` (`MultipartPart`), `DiscordIpcOpcode`, `encodeDiscordIpcFrame`, `decodeDiscordIpcFrame` (`DecodedDiscordIpcFrame`)
- **Host & world types** (`.` and `./types`): `PluginDefinition`, `MarinHostApi`, `PlayerContext`, `PluginContext`, `ProcessorContext`, `ProgramInfo`, `Enrichment`, `Capture`, `Frame`, `OverlayItem`, `PanelView`, `PluginEvent`, `ChapterInfo`, `SettingsSchema`, and global `marin` declarations.

## Documentation

Full plugin authoring guide, manifest schema, permissions, and CLI reference:
https://github.com/howamun-day/marin/blob/main/docs/plugins.md
