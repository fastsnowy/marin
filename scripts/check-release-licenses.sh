#!/usr/bin/env bash
# Fails when a release archive is missing its license files or bundles anything but an LGPL
# FFmpeg. The release workflow runs it on every archive before publishing.
#
#   scripts/check-release-licenses.sh app ARCHIVE       # marin-macos-*.tar.gz, marin-windows-*.zip
#   scripts/check-release-licenses.sh plugins ARCHIVE   # marin-plugins.zip
set -euo pipefail

kind="${1:?usage: check-release-licenses.sh app|plugins ARCHIVE}"
archive="${2:?usage: check-release-licenses.sh app|plugins ARCHIVE}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
case "$archive" in
  *.tar.gz) tar -xzf "$archive" -C "$work" ;;
  *.zip) unzip -q "$archive" -d "$work" ;;
  *) echo "unknown archive type: $archive" >&2; exit 2 ;;
esac

failed=0
fail() {
  echo "::error::$(basename "$archive"): $*" >&2
  failed=1
}
require() {
  local dir="$1" rel
  shift
  rel="${dir#"$work"}"
  rel="${rel#/}"
  for f in "$@"; do
    [[ -s "$dir/$f" ]] || fail "missing ${rel:+$rel/}$f"
  done
}

case "$kind" in
  plugins)
    require "$work" LICENSE-MIT LICENSE-APACHE
    ok="license files present"
    ;;
  app)
    licenses="$(find "$work" -type d -name licenses -print -quit)"
    if [[ -z "$licenses" ]]; then
      fail "no licenses directory"
    else
      require "$licenses" README.txt LICENSE-MIT LICENSE-APACHE THIRD-PARTY-NOTICES.txt \
        ffmpeg/COPYING.LGPLv2.1 ffmpeg/LICENSE.md ffmpeg/SOURCE.txt lucide/LICENSE sucrase/sucrase.txt
    fi

    # Every bundled shared library must be one of FFmpeg's, and each FFmpeg library must have
    # been configured LGPL. FFmpeg embeds "<lib> license: <license>" in each library.
    libs=0
    while IFS= read -r lib; do
      name="$(basename "$lib")"
      if [[ ! "$name" =~ ^(lib)?(avcodec|avformat|avfilter|avutil|swscale|swresample)[-.] ]]; then
        fail "bundles $name, which is not an FFmpeg library"
        continue
      fi
      libs=$((libs + 1))
      if ! LC_ALL=C grep -aq 'license: LGPL version 2.1 or later' "$lib"; then
        found="$(LC_ALL=C grep -ao 'license: [A-Za-z0-9. ]*' "$lib" | head -n 1 || true)"
        fail "$name is not LGPL-2.1-or-later (${found:-no license string})"
      fi
    done < <(find "$work" -type f \( -name '*.dylib' -o -name '*.dll' -o -name '*.so*' \))
    [[ $libs -gt 0 ]] || fail "no FFmpeg libraries found"
    ok="license files present, $libs FFmpeg libraries, all LGPL"
    ;;
  *)
    echo "unknown kind: $kind" >&2
    exit 2
    ;;
esac

[[ $failed -eq 0 ]] || exit 1
echo "$(basename "$archive"): $ok"
