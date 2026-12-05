#!/usr/bin/env bash
# Resolves, downloads, verifies, and extracts the prebuilt LGPL FFmpeg archive published by
# .github/workflows/ffmpeg.yml. Asset names include a 12-hex-char SHA-256 prefix of
# scripts/build-ffmpeg.sh (LF-normalized), so any change to the build script automatically
# selects a new asset and falls back to building until the new prebuilt archive is published.
#
#   scripts/fetch-ffmpeg.sh version
#   scripts/fetch-ffmpeg.sh key
#   scripts/fetch-ffmpeg.sh tag
#   scripts/fetch-ffmpeg.sh asset    macos|windows
#   scripts/fetch-ffmpeg.sh has      macos|windows
#   scripts/fetch-ffmpeg.sh extract  macos|windows TARBALL DEST
#   scripts/fetch-ffmpeg.sh download macos|windows DEST
#   scripts/fetch-ffmpeg.sh install  macos         DEST   # download, or fall back to build-ffmpeg.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
build_script="$root/scripts/build-ffmpeg.sh"
repo="${FFMPEG_RELEASE_REPO:-${GITHUB_REPOSITORY:-howamun-day/marin}}"

sha256_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum | awk '{print $1}'
  else
    shasum -a 256 | awk '{print $1}'
  fi
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

ffmpeg_version() {
  sed -n 's/^VERSION=\([0-9A-Za-z._-]*\).*/\1/p' "$build_script" | head -n 1
}

ffmpeg_key() {
  tr -d '\r' < "$build_script" | sha256_stdin | cut -c1-12
}

ffmpeg_tag() {
  echo "ffmpeg-$(ffmpeg_version)"
}

asset_name() {
  local target="$1" key
  key="$(ffmpeg_key)"
  case "$target" in
    macos)   echo "ffmpeg-macos-arm64-$key.tar.gz" ;;
    windows) echo "ffmpeg-windows-x86_64-$key.tar.gz" ;;
    *) echo "unknown target: $target" >&2; exit 2 ;;
  esac
}

has_asset() {
  local target="$1" tag asset assets
  tag="$(ffmpeg_tag)"
  asset="$(asset_name "$target")"
  assets="$(gh release view "$tag" --repo "$repo" --json assets --jq '.assets[].name' 2>/dev/null || true)"
  grep -Fxq "$asset" <<< "$assets" && grep -Fxq "$asset.sha256" <<< "$assets"
}

relocate_macos() {
  local libdir="$1/lib"
  local lib id dep base
  for lib in "$libdir"/*.dylib; do
    [[ -f "$lib" && ! -L "$lib" ]] || continue
    id="$(otool -D "$lib" | tail -n +2 | head -n 1)"
    if [[ -n "$id" ]]; then
      base="$(basename "$id")"
      if [[ "$id" != "$libdir/$base" ]]; then
        install_name_tool -id "$libdir/$base" "$lib"
      fi
    fi
    while IFS= read -r dep; do
      [[ -n "$dep" ]] || continue
      base="$(basename "$dep")"
      if [[ -e "$libdir/$base" && "$dep" != "$libdir/$base" ]]; then
        install_name_tool -change "$dep" "$libdir/$base" "$lib"
      fi
    done < <(otool -L "$lib" | tail -n +2 | awk '{print $1}')
    codesign --force --sign - "$lib" >/dev/null 2>&1
  done
}

extract_tarball() {
  local target="$1" tarball="$2" dest="$3"
  mkdir -p "$dest"
  dest="$(cd "$dest" && pwd)"
  if [[ "$target" == windows && -n "${SYSTEMROOT:-}" && -x "$SYSTEMROOT/System32/tar.exe" ]]; then
    # Windows' own bsdtar avoids Git GNU tar treating "C:" as a remote host.
    local win_tarball win_dest
    win_tarball="$(cygpath -w "$tarball")"
    win_dest="$(cygpath -w "$dest")"
    "$SYSTEMROOT/System32/tar.exe" -xzf "$win_tarball" -C "$win_dest"
  else
    tar -xzf "$tarball" -C "$dest"
  fi
  if [[ "$target" == macos ]]; then
    relocate_macos "$dest"
  fi
}

download_asset() {
  local target="$1" dest="$2" tag asset expected actual
  tag="$(ffmpeg_tag)"
  asset="$(asset_name "$target")"
  local tmp_dir
  tmp_dir="$(mktemp -d)"
  # Clean up on normal or error exit.
  _cleanup_tmp() { rm -rf "${tmp_dir:-}"; }
  trap _cleanup_tmp EXIT
  gh release download "$tag" --repo "$repo" \
    --pattern "$asset" --pattern "$asset.sha256" \
    --dir "$tmp_dir"
  expected="$(awk '{print $1}' "$tmp_dir/$asset.sha256")"
  actual="$(sha256_file "$tmp_dir/$asset")"
  if [[ -z "$expected" || "$expected" != "$actual" ]]; then
    echo "SHA-256 mismatch for $asset (expected ${expected:-empty}, got $actual)" >&2
    exit 1
  fi
  extract_tarball "$target" "$tmp_dir/$asset" "$dest"
  rm -rf "$tmp_dir"
  trap - EXIT
  echo "Fetched prebuilt FFmpeg ($tag / $asset) into $dest"
}

cmd="${1:?usage: fetch-ffmpeg.sh version|key|tag|asset|has|extract|download|install ...}"
shift
case "$cmd" in
  version) ffmpeg_version ;;
  key)     ffmpeg_key ;;
  tag)     ffmpeg_tag ;;
  asset)   asset_name "${1:?usage: fetch-ffmpeg.sh asset macos|windows}" ;;
  has)     has_asset "${1:?usage: fetch-ffmpeg.sh has macos|windows}" ;;
  extract)
    extract_tarball \
      "${1:?usage: fetch-ffmpeg.sh extract macos|windows TARBALL DEST}" \
      "${2:?usage: fetch-ffmpeg.sh extract macos|windows TARBALL DEST}" \
      "${3:?usage: fetch-ffmpeg.sh extract macos|windows TARBALL DEST}"
    ;;
  download)
    download_asset \
      "${1:?usage: fetch-ffmpeg.sh download macos|windows DEST}" \
      "${2:?usage: fetch-ffmpeg.sh download macos|windows DEST}"
    ;;
  install)
    target="${1:?usage: fetch-ffmpeg.sh install macos DEST}"
    dest="${2:?usage: fetch-ffmpeg.sh install macos DEST}"
    if [[ "$target" != macos ]]; then
      echo "install fallback is only supported for macos; use download on windows" >&2
      exit 2
    fi
    if has_asset macos; then
      download_asset macos "$dest"
    else
      echo "Prebuilt FFmpeg $(asset_name macos) not found in release $(ffmpeg_tag); building from source..." >&2
      "$build_script" macos "$dest"
    fi
    ;;
  *)
    echo "unknown command: $cmd" >&2
    exit 2
    ;;
esac
