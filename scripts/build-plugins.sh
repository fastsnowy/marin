#!/usr/bin/env bash
# Lays out the bundled plugins in plugins/ as installable folders: <out>/<name>/ holding
# manifest.json and every other file of the plugin (its modules, settings schema), without
# hidden files and node_modules. Copy a folder into the plugins directory to install it.
#
#   scripts/build-plugins.sh [--fixtures] [out]    (default out: plugins/dist)
#
# --fixtures also lays out the test-only misbehave plugin, which the host tests use.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
fixtures=0
if [[ "${1:-}" == "--fixtures" ]]; then
  fixtures=1
  shift
fi
out="${1:-$root/plugins/dist}"

mkdir -p "$out"

for manifest in "$root"/plugins/*/manifest.json; do
  dir="$(dirname "$manifest")"
  name="$(basename "$dir")"
  if [[ "$name" == "misbehave" && $fixtures == 0 ]]; then
    continue
  fi
  rm -rf "${out:?}/$name"
  mkdir -p "$out/$name"
  (cd "$dir" && find . -type f -not -path '*/.*' -not -path '*/node_modules/*' -print0 |
    while IFS= read -r -d '' f; do
      mkdir -p "$out/$name/$(dirname "$f")"
      cp "$f" "$out/$name/$f"
    done)
  echo "$out/$name"
done
