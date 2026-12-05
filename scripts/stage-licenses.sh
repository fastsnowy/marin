#!/usr/bin/env bash
# Lays out the license texts that ship in a release archive: marin.app/Contents/Resources/licenses
# on macOS, licenses\ next to marin.exe on Windows.
#
#   scripts/stage-licenses.sh DEST FFMPEG_PREFIX THIRD_PARTY_NOTICES
#
# FFMPEG_PREFIX is the install prefix of scripts/build-ffmpeg.sh, THIRD_PARTY_NOTICES the output
# of `cargo about generate -o ... scripts/third-party-notices.hbs`.
set -euo pipefail

dest="${1:?usage: stage-licenses.sh DEST FFMPEG_PREFIX THIRD_PARTY_NOTICES}"
ffmpeg="${2:?usage: stage-licenses.sh DEST FFMPEG_PREFIX THIRD_PARTY_NOTICES}"
notices="${3:?usage: stage-licenses.sh DEST FFMPEG_PREFIX THIRD_PARTY_NOTICES}"
root="$(cd "$(dirname "$0")/.." && pwd)"

[[ -s "$notices" ]] || { echo "third-party notices missing or empty: $notices" >&2; exit 1; }
[[ -d "$ffmpeg/share/ffmpeg-license" ]] || { echo "no FFmpeg license directory under $ffmpeg" >&2; exit 1; }

rm -rf "$dest"
mkdir -p "$dest/ffmpeg" "$dest/lucide" "$dest/sucrase"
cp "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$dest/"
cp "$notices" "$dest/THIRD-PARTY-NOTICES.txt"
cp "$ffmpeg/share/ffmpeg-license/"* "$dest/ffmpeg/"
cp "$root/crates/marin-app/assets/icons/LICENSE" "$dest/lucide/LICENSE"
cp "$root/crates/marin-plugin-host/vendor/licenses/"*.txt "$dest/sucrase/"

cat > "$dest/README.txt" <<'EOF'
marin is licensed under either of the Apache License, Version 2.0 (LICENSE-APACHE) or the
MIT License (LICENSE-MIT), at your option. Source: https://github.com/howamun-day/marin

This package also contains:

- ffmpeg/     FFmpeg shared libraries, LGPL-2.1-or-later. SOURCE.txt says where the source is
              and how it was configured. You may replace the libraries with your own build.
- THIRD-PARTY-NOTICES.txt
              The Rust crates compiled into marin and their licenses.
- lucide/     Lucide icons, ISC License.
- sucrase/    sucrase and the packages bundled with it, used to load TypeScript plugins.
EOF
echo "licenses staged in $dest"
