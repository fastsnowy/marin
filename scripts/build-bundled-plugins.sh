#!/usr/bin/env bash
# Builds the plugins marin ships (plugins/bundled) into OUT with the list marin reads, bundled.json.
# The release copies OUT to marin.app/Contents/Resources/plugins (macOS) or plugins\ next to
# marin.exe (Windows); a local run points MARIN_BUNDLED_PLUGINS at it.
#
#   scripts/build-bundled-plugins.sh OUT [MARIN_PLUGIN]
#
# MARIN_PLUGIN is the marin-plugin CLI (default: marin-plugin on PATH).
set -euo pipefail

out="${1:?usage: build-bundled-plugins.sh OUT [MARIN_PLUGIN]}"
cli="${2:-marin-plugin}"
root="$(cd "$(dirname "$0")/.." && pwd)"
src="$root/plugins/bundled"

rm -rf "$out"
"$cli" build "$src" "$out" --release
cp "$src/bundled.json" "$out/bundled.json"

# marin skips a listed folder it cannot read, so a missing one would ship unnoticed.
dirs="$(sed -n 's/.*"dir": *"\([^"]*\)".*/\1/p' "$src/bundled.json")"
[[ -n "$dirs" ]] || { echo "no plugins listed in $src/bundled.json" >&2; exit 1; }
for dir in $dirs; do
  [[ -s "$out/$dir/plugin.json" ]] || { echo "bundled.json lists $dir, which did not build" >&2; exit 1; }
done
