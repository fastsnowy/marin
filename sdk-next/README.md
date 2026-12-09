# sdk-next: TSX plugins for marin

Plugins written in TSX that run on Native Shell's QuickJS runtime. The API and its rules are in
[docs/plugins-next.md](../docs/plugins-next.md); the samples are in [plugins-next/](../plugins-next).

## Layout of a plugin

```
my-plugin/
  plugin.json     id, version, api, entries, capabilities, settings
  main.ts         optional: logic without a view (events, commands, extension points)
  Panel.tsx       optional: a side panel (any number, listed in "panels")
  Overlay.tsx     optional: drawn over the video (any number, listed in "overlays")
```

```json
{
  "id": "dev.example.my-plugin",
  "name": "My plugin",
  "version": "0.1.0",
  "api": 1,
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

Marin.on("tune", (tune) => Marin.notify(`${tune.service} を選局しました`));
Marin.registerCommand({ id: "greet", label: "あいさつ", shortcuts: ["secondary-shift-g"] }, () =>
  Marin.notify(String(Marin.settings().greeting)),
);
Marin.provideEnricher(async (program) => ({ work: program.name, tags: [] }));
```

## Commands

The `marin-plugin` CLI that authors will use is specified in the doc and built in P2d. Until then:

```sh
# Declarations of nsh and @marin/host, and a tsconfig.base.json that resolves them
cargo run -p marin-plugins --bin marin-plugin-next -- types sdk-next/generated

# Type check (any TypeScript 5.x; plugins-next/tsconfig.json extends sdk-next/generated)
npx -p typescript@5.9.3 tsc -p plugins-next

# Bundle: writes main.js, panel.<id>.js, overlay.<id>.js and plugin.json to the output folder
cargo run -p marin-plugins --bin marin-plugin-next -- build plugins-next/hello target/plugins-next/hello

# Native filters: plugins-next/delogo turns on delogo with the .lgd its `lgd` setting names.
# Without a plugin host, marin-shell takes the same FilterSpec[] from a file:
scripts/make-logo-fixture.sh && cargo run --release -p marin-shell -- --filters fixtures/logo-filters.json fixtures/logo.ts

# Run main headless, or see the panel and overlay over a video
cargo run -p marin-plugins --example headless -- target/plugins-next/hello
cargo run -p marin-plugins --example shell_demo -- fixtures/sample.ts target/plugins-next/hello
```
