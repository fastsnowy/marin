# marin-plugin-sdk

The SDK for marin's TSX plugins, which run on Native Shell's QuickJS runtime: the declarations of
`nsh` and `@marin/host`, a `tsconfig.base.json` that resolves them, the `marin-plugin` CLI, the
full plugin reference (`docs/plugins.md`), and the `marin-plugin-dev` agent skill.
The API and its rules are also in
[docs/plugins.md](https://github.com/fastsnowy/marin/blob/main/docs/plugins.md); the samples are
in [plugins/](https://github.com/fastsnowy/marin/tree/main/plugins).

## Quickstart (AI Agent)

Open an empty folder in an AI coding agent (Claude Code, Codex, Cursor, etc.) and paste:

```text
Run `npx -y skills add fastsnowy/marin --skill marin-plugin-dev -y`, read `.agents/skills/marin-plugin-dev/SKILL.md`, and create a new marin plugin in this folder (including installing `marin-plugin-sdk`, type-checking, and verifying the build).

What to build: <describe your plugin here>
```

The agent installs `marin-plugin-sdk` and `typescript` on its own, reads the bundled
`node_modules/marin-plugin-sdk/docs/plugins.md` and `generated/types/`, scaffolds the project, and
verifies `tsc` and `marin-plugin build`. Pass `-g` (`npx skills add fastsnowy/marin --skill marin-plugin-dev -g -y`)
to install the skill globally across projects, or `npx skills sync -y` in an existing project that
already depends on `marin-plugin-sdk`.

## Manual Setup

```sh
pnpm add -D marin-plugin-sdk typescript
```

`tsconfig.json`:

```json
{
  "extends": "marin-plugin-sdk/tsconfig.base.json",
  "include": ["**/*.ts", "**/*.tsx"],
  "exclude": ["node_modules", "dist"]
}
```

```sh
pnpm tsc -p .                   # type check
pnpm marin-plugin build . dist  # writes main.js, panel.<id>.js, overlay.<id>.js, window.<id>.js and plugin.json
pnpm marin-plugin dev .         # rebuilds on each change into marin's developer folders
```

To try a plugin in marin, turn on 開発者モード in marin's プラグイン settings, run
`marin-plugin dev .`, and turn the plugin on in the list. Each save rebuilds it, and marin reloads
its engine, overlays, open panels and windows. `MARIN_STATE_DIR` points both at another data folder.

The CLI ships for macOS arm64, Linux x64 and Windows x64. On other platforms, build it with
`cargo build --release -p marin-plugins --bin marin-plugin` and set `MARIN_PLUGIN_BINARY` to it.

## Publishing

Attach the build output to a GitHub Release. Users enter your repository (`owner/repo`) in marin's
プラグイン settings; marin installs the latest release and offers updates when `version` in
`plugin.json` goes up. Plugins are not signed.

```sh
pnpm marin-plugin build . dist
gh release create v1.2.0 dist/*   # plugin.json, main.js, panel.<id>.js, overlay.<id>.js, window.<id>.js
```

On each tag, with GitHub Actions (`.github/workflows/release.yml`):

```yaml
on:
  push:
    tags: ["v*"]
permissions:
  contents: write
jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7.0.1
      - uses: actions/setup-node@v7.2.0
        with:
          node-version: 22
      - run: npm install
      - run: npx tsc -p .
      - run: npx marin-plugin build . dist
      - run: gh release create "$GITHUB_REF_NAME" dist/*
        env:
          GH_TOKEN: ${{ github.token }}
```

Pin the actions to commit SHAs in your own repository.

## Several plugins in one repository

In a pnpm (or npm, Yarn) workspace, keep each plugin in a folder of its own. Imports resolve from
the `node_modules` folders above each file, so workspace packages and hoisted dependencies are
bundled into every plugin that imports them.

```
my-plugins/
  pnpm-workspace.yaml   packages: ["plugins/*", "packages/*"]
  packages/shared/      a workspace package the plugins import
  plugins/hello/        plugin.json, main.ts, ...
  plugins/recap/        plugin.json, Panel.tsx, ...
```

```sh
pnpm marin-plugin build . dist   # every plugin under . into dist/<folder name>/
pnpm marin-plugin dev            # watches them all, and the workspace packages they import
```

Release each plugin under tags of its folder name, `<name>@v1.2.0`. Users enter
`owner/repo/<name>` (or a link to its folder) in marin's プラグイン settings; marin installs the
highest version tagged with that name, leaving out drafts and pre-releases.

```sh
gh release create hello@v1.2.0 dist/hello/*
```

With GitHub Actions, a tag `hello@v1.2.0` can build and release only that plugin:

```yaml
on:
  push:
    tags: ["*@v*"]
permissions:
  contents: write
jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7.0.1
      - uses: actions/setup-node@v7.2.0
        with:
          node-version: 22
      - run: corepack enable
      - run: pnpm install
      - run: pnpm marin-plugin build "plugins/${GITHUB_REF_NAME%@*}" dist --release
      - run: gh release create "$GITHUB_REF_NAME" dist/*
        env:
          GH_TOKEN: ${{ github.token }}
```

## Layout of a plugin

```
my-plugin/
  plugin.json     id, version, api, entries, capabilities, settings
  main.ts         optional: logic without a view (events, commands, extension points)
  Panel.tsx       optional: a panel in the player's or the capture window's drawer (any number, listed in "panels")
  Overlay.tsx     optional: drawn over the video (any number, listed in "overlays")
  Window.tsx      optional: a window of its own (any number, listed in "windows", opened by Marin.openWindow)
```

```json
{
  "id": "dev.example.my-plugin",
  "name": "My plugin",
  "version": "0.1.0",
  "api": 2,
  "main": "main.ts",
  "panels": [{ "id": "main", "title": "My plugin", "entry": "Panel.tsx" }],
  "capabilities": { "network": { "hosts": ["api.example.com"] } },
  "settings": [{ "key": "token", "type": "secret", "label": "API トークン" }]
}
```

A plugin imports `nsh` (components, signals, `fetch`, timers) and `@marin/host` (the player).
A panel or overlay calls `Marin.attach(host.params.marin as string)` first, which binds its view
to the plugin.

```ts
import { Marin } from "@marin/host";

Marin.on("tuned", (service) => Marin.notify(`${service.name} を選局しました`));
Marin.addButton({ id: "back", label: "10秒戻る", place: "player" }, () => Marin.run({ type: "seekBy", ms: -10_000 }));
Marin.registerCommand({ id: "greet", label: "あいさつ", shortcuts: ["secondary-shift-g"] }, () =>
  Marin.notify(String(Marin.settings().greeting)),
);
Marin.provideEnricher(async (program) => ({ work: program.name, tags: [] }));
```

## From this repository

```sh
# Declarations of nsh and @marin/host, and a tsconfig.base.json that resolves them
cargo run -p marin-plugins --bin marin-plugin -- types sdk/generated

# Type check (any TypeScript 5.x; plugins/tsconfig.json extends sdk/generated)
npx -p typescript@5.9.3 tsc -p plugins

# Bundle: writes main.js, panel.<id>.js, overlay.<id>.js, window.<id>.js and plugin.json to the output folder
cargo run -p marin-plugins --bin marin-plugin -- build plugins/hello target/plugins/hello

# Native filters without a plugin host: marin takes a FilterSpec[] from a file
scripts/make-logo-fixture.sh && cargo run --release -p marin-shell -- --filters fixtures/logo-filters.json fixtures/logo.ts

# Run main headless, or see the panel and overlay over a video
cargo run -p marin-plugins --example headless -- target/plugins/hello
cargo run -p marin-plugins --example shell_demo -- fixtures/sample.ts target/plugins/hello
```
