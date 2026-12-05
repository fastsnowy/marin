#!/usr/bin/env bash
# Builds the example plugins in plugins/ as wasm32-wasip2 components and lays each out as an
# installable folder: <out>/<name>/{plugin.toml, <name>.wasm, settings schema if any}.
# Copy a folder into the plugins directory to install it.
#
#   scripts/build-plugins.sh [--fixtures] [out]    (default out: plugins/dist)
#
# --fixtures also lays out test-only plugins (misbehave), which the host tests use.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
fixtures=0
if [[ "${1:-}" == "--fixtures" ]]; then
  fixtures=1
  shift
fi
out="${1:-$root/plugins/dist}"
target="$root/plugins/target"

cargo build --quiet --release --target wasm32-wasip2 \
  --manifest-path "$root/plugins/Cargo.toml" --target-dir "$target"

for manifest in "$root"/plugins/*/plugin.toml; do
  dir="$(dirname "$manifest")"
  name="$(basename "$dir")"
  if [[ "$name" == "misbehave" && $fixtures == 0 ]]; then
    continue
  fi
  wasm="$(sed -n 's/^wasm *= *"\(.*\)"/\1/p' "$manifest")"
  rm -rf "${out:?}/$name"
  mkdir -p "$out/$name"
  cp "$manifest" "$out/$name/"
  cp "$target/wasm32-wasip2/release/$wasm" "$out/$name/$wasm"
  schema="$(sed -n 's/^settings_schema *= *"\(.*\)"/\1/p' "$manifest")"
  if [[ -n "$schema" ]]; then
    cp "$dir/$schema" "$out/$name/"
  fi
  echo "$out/$name"
done
