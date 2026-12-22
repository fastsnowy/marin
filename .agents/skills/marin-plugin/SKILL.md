---
name: marin-plugin
description: >-
  Writes, updates, and debugs marin TSX plugins (plugin.json, @marin/host Marin module,
  nsh components, panels, overlays, enrichers, chapters, sinks, native filters, capabilities)
  and marin-plugin-sdk packaging. Use when working on plugins/, sdk/, or plugin CLI workflows.
metadata:
  internal: true
---

# Marin TSX Plugin Workflow

Read `docs/plugins.md` for the current `@marin/host` API v2 specification (state, actions, events, data, buttons, windows, IPC), manifest rules, settings schema, event coalescing, frame filters, and limits. See `sdk/README.md` for standalone package usage.

## Key Contracts

- Plugins run on Native Shell (`nsh` 0.9.0) QuickJS VMs and import `nsh` and `@marin/host` (`Marin`).
- Every panel, overlay, or window entry (`Panel.tsx`, `Overlay.tsx`, `Window.tsx`) must call `Marin.attach(host.params.marin as string)` before invoking other `Marin` methods.
- `capabilities` is required in `plugin.json` (`{}` grants access only to the plugin's own engines and `data/` directory; only `network`, `clipboard`, `files`, and `ipc` are permitted). Optional `minMarinVersion` (`major.minor.patch[-pre]`) gates loading against the running host version (`Marin.hostVersion()`).
- TypeScript declarations for `@marin/host` are generated from Rust `///` doc comments in `crates/marin-plugins/src/{api,host_module}.rs`.
- Do not edit `.ael/ael.lock`-locked verifier files (`crates/marin-plugins/tests/fixtures/control/main.ts`, `plugins/type-checks.ts`); add new runtime checks in `crates/marin-plugins/tests/headless.rs` and new TS contract checks in a separate `plugins/<feature>-checks.ts` file.

## Commands (From Repository Root)

Use `--no-default-features --features tooling` when running `marin-plugin` so Cargo skips compiling `nsh-engine`:

1. **Generate declarations and type-check all sample plugins**:
   ```bash
   cargo run -q -p marin-plugins --no-default-features --features tooling --bin marin-plugin -- types sdk/generated
   npx -y -p typescript@5.9.3 tsc -p plugins
   ```
   `plugins/type-checks.ts` pins `@ts-expect-error` negative cases that must remain compile errors.

2. **Bundle a plugin**:
   ```bash
   cargo run -q -p marin-plugins --no-default-features --features tooling --bin marin-plugin -- build plugins/hello target/plugins/hello
   ```

3. **Live-reload development loop (`marin-plugin dev`)**:
   - Enable **開発者モード** and the plugin in marin (**設定 → プラグイン**).
   - Run:
     ```bash
     cargo run -q -p marin-plugins --no-default-features --features tooling --bin marin-plugin -- dev plugins/hello
     ```
   - `dev` polls every 300 ms and atomically swaps `<state>/plugins-dev/<id>/`; marin reloads engines, overlays, and open panels every 500 ms (`MARIN_STATE_DIR` overrides `<state>` for both).
   - Monorepos: `build <dir> <out>` and `dev [<dir>...]` on a folder without `plugin.json` take every plugin under it (`<out>/<folder name>/`), and `dev` also watches workspace packages a plugin imports. A monorepo releases each plugin under tags `<folder name>@v1.2.0`, installed as `owner/repo/<folder name>`.

4. **Test headless or in the app**:
   ```bash
   cargo test -p marin-plugins
   cargo run -p marin-plugins --example headless -- target/plugins/hello
   cargo run --release -p marin-shell -- --install-plugin target/plugins/hello fixtures/sample.ts
   ```

5. **Verify `marin-plugin-sdk` (`sdk/`)**:
   ```bash
   pnpm --dir sdk run lint
   pnpm --dir sdk run test
   node sdk/scripts/stage-cli.mjs --check
   ```
   When bumping the SDK version, update `sdk/package.json` (`version` and `optionalDependencies`), `sdk/npm/*/package.json`, and `sdk/pnpm-lock.yaml` together.
