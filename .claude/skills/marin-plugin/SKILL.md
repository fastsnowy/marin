---
name: marin-plugin
description: Writes, changes and debugs marin TSX plugins (plugin.json, `@marin/host`'s Marin module, nsh components, panels, overlays, enrichers, sinks, native filters, capabilities) in this repository's plugins/, and checks them with marin-plugin types / build and tsc. Use when working on a plugin, not on the plugin host itself.
---

Read `docs/plugins.md` first: it is the API (`@marin/host` v1), the manifest, settings, events,
extension points, native filters, limits, and packaging. `sdk/README.md` has the layout of a
plugin and a short example.

In this repository:

- Plugins are TSX on nsh's QuickJS. A plugin imports `nsh` (components, signals, `fetch`, timers)
  and `@marin/host` (`Marin`); a panel or overlay calls `Marin.attach(host.params.marin as string)`
  first. There is no compatibility with the earlier `manifest.json` / `Plugin` class API.
- Samples live in `plugins/<name>/` (`hello`, `delogo`, `syobocal-enricher`).
- Generate the declarations, then type check every sample:
  `cargo run -q -p marin-plugins --bin marin-plugin -- types sdk/generated` and
  `npx -p typescript@5.9.3 tsc -p plugins`. `plugins/type-checks.ts` pins errors that must stay errors.
- Bundle one: `cargo run -q -p marin-plugins --bin marin-plugin -- build plugins/hello target/plugins/hello`.
- Run it: headless with `cargo run -p marin-plugins --example headless -- target/plugins/hello`,
  or in the app (developer mode) with
  `cargo run --release -p marin-shell -- --install-plugin target/plugins/hello fixtures/sample.ts`.
  `scripts/check-plugins.sh` drives install, trust, settings and delogo through the UI.
- The npm SDK is `sdk/` (`marin-plugin-sdk`: declarations, `tsconfig.base.json`, CLI launcher).
  `marin-plugin new`, `check`, `dev` and `package` are specified in `docs/plugins.md` but not
  built yet (P2d).
- The host API is `crates/marin-plugins/src/host_module.rs` (types in `api.rs`); the shell side is
  `crates/marin-shell/src/plugins/`.
