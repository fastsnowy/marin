#!/usr/bin/env bash
# Builds the FFmpeg that marin links against and ships: shared libraries, LGPL-2.1-or-later,
# no external libraries. Nothing from GPL, nonfree or third-party codec libraries gets in, so the
# release archives carry no GPL code and FFmpeg's only obligations are the LGPL's.
#
#   scripts/build-ffmpeg.sh macos   PREFIX   # native build on macOS arm64
#   scripts/build-ffmpeg.sh windows PREFIX   # cross build on Linux with mingw-w64, x86_64
#
# The Windows build needs gcc-mingw-w64-x86-64-win32, binutils-mingw-w64-x86-64 and nasm.
#
# PREFIX gets bin/ (Windows DLLs), lib/ (dylibs, or MSVC import .lib files), include/,
# lib/pkgconfig/, and share/ffmpeg-license/ with the license texts, the configure line and the
# source tarball's URL and SHA-256 for the release archives.
#
# marin demuxes MPEG-TS, decodes ISDB video/audio (MPEG-2, H.264, HEVC, AAC/LATM, and common
# broadcast audio fallbacks), deinterlaces with bwdif and converts with swscale and swresample.
# All of that is native LGPL code. Everything else is disabled so cold builds stay fast and the
# bundled shared libraries stay small.
set -euo pipefail

VERSION=9.1
SHA256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
URL="https://ffmpeg.org/releases/ffmpeg-$VERSION.tar.xz"

target="${1:?usage: build-ffmpeg.sh macos|windows PREFIX}"
prefix="${2:?usage: build-ffmpeg.sh macos|windows PREFIX}"
mkdir -p "$prefix"
prefix="$(cd "$prefix" && pwd)"

common=(
  --prefix="$prefix"
  --enable-shared --disable-static
  --disable-gpl --disable-nonfree --disable-version3
  --disable-autodetect
  --disable-programs --disable-doc --disable-debug
  --disable-avdevice
  --disable-network
  --disable-everything
  # mpegts probes late or un-PMT'd elementary streams via raw ES demuxers (aac, loas, ...).
  --enable-demuxer=mpegts,mpegtsraw,aac,loas,mpegvideo,h264,hevc,mp3,ac3,eac3
  --enable-decoder=mpeg2video,mpeg1video,h264,hevc,aac,aac_latm,mp2,mp3,ac3,eac3
  --enable-parser=mpegvideo,h264,hevc,aac,aac_latm,mpegaudio,ac3
  --enable-filter=buffer,buffersink,bwdif,format,scale,null
  --enable-protocol=file
)

case "$target" in
  macos)
    # Matches LSMinimumSystemVersion in the app bundle.
    export MACOSX_DEPLOYMENT_TARGET=14.0
    extra=(
      --extra-cflags="-mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET"
      --extra-ldflags="-mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET"
    )
    jobs="$(sysctl -n hw.ncpu)"
    ;;
  windows)
    # The win32 thread model, w32threads instead of pthreads and a static libgcc: the DLLs then
    # import only Windows system DLLs, with no winpthread or libgcc DLL to ship. configure runs the cross dlltool to
    # write the MSVC import libraries (lib/*.lib) that ffmpeg-sys-next links on the msvc target.
    extra=(
      --target-os=mingw32 --arch=x86_64 --cross-prefix=x86_64-w64-mingw32-
      --cc=x86_64-w64-mingw32-gcc-win32
      --disable-pthreads --enable-w32threads
      --extra-ldflags=-static-libgcc
    )
    jobs="$(nproc)"
    ;;
  *)
    echo "unknown target: $target" >&2
    exit 2
    ;;
esac

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 3 -o "$work/ffmpeg.tar.xz" "$URL"
echo "$SHA256  $work/ffmpeg.tar.xz" | shasum -a 256 -c -
tar -xJf "$work/ffmpeg.tar.xz" -C "$work"
src="$work/ffmpeg-$VERSION"

(cd "$src" && ./configure "${common[@]}" "${extra[@]}")
# The build must come out LGPL; configure prints the license it settled on.
grep -q '^#define FFMPEG_LICENSE "LGPL version 2.1 or later"' "$src/config.h" || {
  echo "FFmpeg configured with a license other than LGPL-2.1-or-later" >&2
  exit 1
}
make -C "$src" -j"$jobs"
make -C "$src" install

# Make pkg-config files relocatable so a prebuilt archive works when extracted to any path.
for pc in "$prefix"/lib/pkgconfig/*.pc; do
  [[ -f "$pc" ]] || continue
  sed -e 's|^prefix=.*|prefix=${pcfiledir}/../..|' \
      -e 's|^libdir=.*|libdir=${prefix}/lib|' \
      -e 's|^includedir=.*|includedir=${prefix}/include|' \
      "$pc" > "$pc.tmp"
  mv "$pc.tmp" "$pc"
done

notice="$prefix/share/ffmpeg-license"
mkdir -p "$notice"
cp "$src/LICENSE.md" "$src/COPYING.LGPLv2.1" "$notice/"

runtime=""
if [[ "$target" == windows ]]; then
  # make install puts the MSVC import libraries next to the DLLs; ffmpeg-sys-next looks in lib/.
  mv "$prefix"/bin/*.lib "$prefix/lib/"
  for lib in avcodec avformat avfilter avutil swscale swresample; do
    [[ -f "$prefix/lib/$lib.lib" ]] || { echo "missing MSVC import library $lib.lib" >&2; exit 1; }
  done
  # Anything other than FFmpeg's own DLLs and Windows system DLLs would have to ship too.
  imports="$(x86_64-w64-mingw32-objdump -p "$prefix"/bin/*.dll | sed -n 's/^[[:space:]]*DLL Name: //p' | sort -fu)"
  unexpected="$(grep -viE '^((av(codec|format|filter|util)|sw(scale|resample))-[0-9]+|kernel32|msvcrt|ucrtbase|api-ms-win-.*|user32|gdi32|advapi32|bcrypt|ole32|oleaut32|shell32|shlwapi|psapi|secur32|ws2_32)\.dll$' <<< "$imports" || true)"
  [[ -z "$unexpected" ]] || { echo "FFmpeg DLLs import non-system DLLs:" >&2; echo "$unexpected" >&2; exit 1; }
  # The DLLs contain mingw-w64's runtime startup code; libgcc is linked statically under the
  # GCC Runtime Library Exception.
  cp /usr/share/doc/mingw-w64-common/copyright "$notice/mingw-w64-runtime.txt"
  runtime="
The DLLs were cross-compiled with mingw-w64 and contain its runtime startup code
(mingw-w64-runtime.txt) and a static libgcc, which the GCC Runtime Library Exception covers."
fi
configure_line="$(sed -n 's/^#define FFMPEG_CONFIGURATION "\(.*\)"$/\1/p' "$src/config.h" | sed "s|$prefix|PREFIX|g")"
cat > "$notice/SOURCE.txt" <<EOF
FFmpeg $VERSION, licensed under the GNU Lesser General Public License, version 2.1 or later
(COPYING.LGPLv2.1). marin loads it as shared libraries, which you may replace with your own build.

Source:    $URL
SHA-256:   $SHA256
Configure: $configure_line

The source was built unmodified with scripts/build-ffmpeg.sh in the marin repository.$runtime
EOF
echo "FFmpeg $VERSION installed to $prefix"
