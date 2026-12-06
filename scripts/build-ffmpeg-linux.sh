#!/usr/bin/env bash
# Builds the minimal LGPL FFmpeg 9.1 shared libraries for Linux CI (ubuntu-latest).
# Kept separate from scripts/build-ffmpeg.sh so prebuilt macOS/Windows archive keys stay stable.
set -euo pipefail

VERSION=9.1
SHA256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
URL="https://ffmpeg.org/releases/ffmpeg-$VERSION.tar.xz"

prefix="${1:?usage: build-ffmpeg-linux.sh PREFIX}"
mkdir -p "$prefix"
prefix="$(cd "$prefix" && pwd)"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 3 -o "$work/ffmpeg.tar.xz" "$URL"
echo "$SHA256  $work/ffmpeg.tar.xz" | sha256sum -c -
tar -xJf "$work/ffmpeg.tar.xz" -C "$work"
src="$work/ffmpeg-$VERSION"

(
  cd "$src" && ./configure \
    --prefix="$prefix" \
    --enable-shared --disable-static \
    --disable-gpl --disable-nonfree --disable-version3 \
    --disable-autodetect \
    --disable-programs --disable-doc --disable-debug \
    --disable-avdevice \
    --disable-network \
    --disable-everything \
    --enable-demuxer=mpegts,mpegtsraw,aac,loas,mpegvideo,h264,hevc,mp3,ac3,eac3 \
    --enable-decoder=mpeg2video,mpeg1video,h264,hevc,aac,aac_latm,mp2,mp3,ac3,eac3 \
    --enable-parser=mpegvideo,h264,hevc,aac,aac_latm,mpegaudio,ac3 \
    --enable-filter=buffer,buffersink,bwdif,format,scale,null \
    --enable-protocol=file
)

grep -q '^#define FFMPEG_LICENSE "LGPL version 2.1 or later"' "$src/config.h" || {
  echo "FFmpeg configured with a license other than LGPL-2.1-or-later" >&2
  exit 1
}

make -C "$src" -j"$(nproc)"
make -C "$src" install

for pc in "$prefix"/lib/pkgconfig/*.pc; do
  [[ -f "$pc" ]] || continue
  sed -e 's|^prefix=.*|prefix=${pcfiledir}/../..|' \
      -e 's|^libdir=.*|libdir=${prefix}/lib|' \
      -e 's|^includedir=.*|includedir=${prefix}/include|' \
      "$pc" > "$pc.tmp"
  mv "$pc.tmp" "$pc"
done

echo "FFmpeg $VERSION (Linux) installed to $prefix"
