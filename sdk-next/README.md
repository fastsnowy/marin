# sdk-next: TSX plugins for marin

Plugins written in TSX that run on Native Shell's QuickJS runtime. The design is in
[docs/plugins-next.md](../docs/plugins-next.md); the samples are in [plugins-next/](../plugins-next).

## Layout of a plugin

```
my-plugin/
  plugin.json     id, name, version, entries, capabilities
  main.ts         optional: logic without a view (events, enricher, commands)
  Panel.tsx       optional: the side panel
  Overlay.tsx     optional: drawn over the video
```

```json
{
  "id": "dev.example.my-plugin",
  "name": "My plugin",
  "version": "0.1.0",
  "main": "main.ts",
  "panel": "Panel.tsx",
  "capabilities": { "network": { "hosts": ["api.example.com"] } }
}
```

A plugin imports `nsh` (components, signals, `fetch`, timers) and `@marin/host` (the player).
A panel or overlay calls `Marin.attach(host.params.marin as string)` first, which binds its view
to the plugin.

## Commands

```sh
# Declarations of nsh and @marin/host, and a tsconfig.base.json that resolves them
cargo run -p marin-plugins --bin marin-plugin-next -- types sdk-next/generated

# Type check (any TypeScript 5.x; plugins-next/tsconfig.json extends sdk-next/generated)
cd plugins-next && npx -p typescript@5.9.3 tsc -p .

# Bundle: writes main.js / panel.js / overlay.js and plugin.json to the output folder
cargo run -p marin-plugins --bin marin-plugin-next -- build plugins-next/hello target/plugins-next/hello

# Run main headless, or see the panel and overlay over a video
cargo run -p marin-plugins --example headless -- target/plugins-next/hello
cargo run -p marin-plugins --example shell_demo -- fixtures/sample.ts target/plugins-next/hello
```

Signed packages (`.nshpkg`) are made with `marin_plugins::build::package` and opened with
`marin_plugins::Plugin::open_package`; a CLI subcommand for them is still to come.
