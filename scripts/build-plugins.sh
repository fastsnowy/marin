#!/usr/bin/env bash
# Packages the bundled JavaScript plugins in plugins/ into installable folders:
#   <out>/<name>/{plugin.toml, main.js (entry), settings schema if any}.
# Copy a folder (or a standalone .js plugin) into the plugins directory to install it.
#
#   scripts/build-plugins.sh [--fixtures] [out]    (default out: plugins/dist)
#
# --fixtures also lays out test-only plugins (misbehave, frame-filters), which the host tests use.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
fixtures=0
if [[ "${1:-}" == "--fixtures" ]]; then
  fixtures=1
  shift
fi
out="${1:-$root/plugins/dist}"

mkdir -p "$out"

for manifest in "$root"/plugins/*/plugin.toml; do
  dir="$(dirname "$manifest")"
  name="$(basename "$dir")"
  if [[ ( "$name" == "misbehave" || "$name" == "frame-filters" ) && $fixtures == 0 ]]; then
    continue
  fi
  entry="$(sed -n 's/^entry *= *"\(.*\)"/\1/p' "$manifest")"
  entry="${entry:-main.js}"
  rm -rf "${out:?}/$name"
  mkdir -p "$out/$name"
  cp "$manifest" "$out/$name/"
  cp "$dir/$entry" "$out/$name/$entry"
  schema="$(sed -n 's/^settings_schema *= *"\(.*\)"/\1/p' "$manifest")"
  if [[ -n "$schema" ]]; then
    cp "$dir/$schema" "$out/$name/"
  fi
  echo "$out/$name"
done
