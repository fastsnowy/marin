---
name: marin-plugin
description: Writes, changes and debugs marin plugins (manifest.json, the Plugin class from "marin", fetch, timers, permissions) in this repository's plugins/ and sdk/examples/, and checks them with marin-plugin validate / run. Use when working on a plugin, not on the plugin host itself.
---

Read `sdk/agent/plugin-guide.md` first: it is the plugin API, the constraints and the commands
to check a plugin (the same text `marin-plugin init` writes into new plugins as AGENTS.md).
`docs/plugins.md` has the full reference.

In this repository:

- Run the CLI with `cargo run -q -p marin-plugin-cli -- <command> ...`, for example
  `cargo run -q -p marin-plugin-cli -- validate plugins/syobocal-enricher`.
- Bundled plugins live in `plugins/<name>/`; `scripts/build-plugins.sh --fixtures` lays them out
  for the host tests (`cargo test -p marin-plugin-host --test examples`).
- The `"marin"` module is `crates/marin-plugin-host/vendor/marin.js`, generated from `sdk/` by
  `scripts/vendor-sdk.sh`; the `Plugin` class itself is `crates/marin-plugin-host/src/prelude/plugin.js`.
