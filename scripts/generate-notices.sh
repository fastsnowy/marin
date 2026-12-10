#!/usr/bin/env bash
# Generates THIRD-PARTY-NOTICES.txt using a prebuilt cargo-about binary verified by SHA-256.
#
#   scripts/generate-notices.sh OUTPUT_FILE
set -euo pipefail

out="${1:?usage: generate-notices.sh OUTPUT_FILE}"
root="$(cd "$(dirname "$0")/.." && pwd)"

VERSION=0.9.3
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)
    target="x86_64-unknown-linux-musl"
    sha256="3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4"
    exe="cargo-about"
    ;;
  Darwin-arm64)
    target="aarch64-apple-darwin"
    sha256="45520df8680978a6e7c4023ace0e3f311c73efc208cd68e5a7f4ed4822fa0349"
    exe="cargo-about"
    ;;
  MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64)
    target="x86_64-pc-windows-msvc"
    sha256="9e2942533ef1c592c4a70bdb384cae1550a3f5fc9ae40379b6662e3d2f16fe02"
    exe="cargo-about.exe"
    ;;
  *)
    echo "unsupported host: $(uname -s)-$(uname -m)" >&2
    exit 2
    ;;
esac

archive="cargo-about-${VERSION}-${target}.tar.gz"
url="https://github.com/EmbarkStudios/cargo-about/releases/download/${VERSION}/${archive}"

work="$(mktemp -d)"
cleanup() { rm -rf "$work"; }
trap cleanup EXIT

curl -fsSL --retry 3 -o "$work/$archive" "$url"
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$work/$archive" | awk '{print $1}')"
else
  actual="$(shasum -a 256 "$work/$archive" | awk '{print $1}')"
fi
if [[ "$actual" != "$sha256" ]]; then
  echo "SHA-256 mismatch for $archive (expected $sha256, got $actual)" >&2
  exit 1
fi

if [[ -n "${SYSTEMROOT:-}" && -x "$SYSTEMROOT/System32/tar.exe" ]] && command -v cygpath >/dev/null 2>&1; then
  "$SYSTEMROOT/System32/tar.exe" -xzf "$(cygpath -w "$work/$archive")" -C "$(cygpath -w "$work")"
else
  tar -xzf "$work/$archive" -C "$work"
fi

bin="$(find "$work" -type f -name "$exe" -print -quit)"
[[ -n "$bin" ]] || { echo "$exe not found in $archive" >&2; exit 1; }
chmod +x "$bin" 2>/dev/null || true

mkdir -p "$(dirname "$out")"
(cd "$root" && "$bin" generate --locked --fail -o "$out" "$root/scripts/third-party-notices.hbs")
