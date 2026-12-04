#!/usr/bin/env bash
# Checks marin-image colour and resize against FFmpeg's own conversion of one fixture frame.
# Prints a PSNR table (native 1440x1080 colour, resized 1920x1080, and a BT.601 wrong-matrix control),
# checks the PNG opens in sips and carries the iTXt chunk, and prints release timing per frame.
# Usage: scripts/check-image.sh [frame_index]
set -euo pipefail
cd "$(dirname "$0")/.."
n="${1:-45}"
ts=fixtures/sample.ts
out=target/check-image
mkdir -p "$out"
[ -f "$ts" ] || scripts/make-fixture.sh "$ts" >/dev/null

ff() { ffmpeg -hide_banner -loglevel error -y "$@"; }
# $2 is extra scale options. The briefed command leaves swscale at its default centre chroma siting;
# "sited" passes the stream's MPEG-2 siting (chroma_location=left: h 0, v 128 in 1/256 luma units).
ref_vf() { echo "select=eq(n\,$n),scale=$1:flags=lanczos+accurate_rnd+full_chroma_int:in_color_matrix=bt709:in_range=tv:out_range=pc${2:-},format=rgb24"; }
sited=":in_h_chr_pos=0:in_v_chr_pos=128"

ff -i "$ts" -vf "select=eq(n\,$n)" -frames:v 1 -f rawvideo -pix_fmt yuv420p "$out/f$n.yuv"
ff -i "$ts" -vf "$(ref_vf 1440:1080)" -frames:v 1 -f rawvideo "$out/ref-1440.rgb"
ff -i "$ts" -vf "$(ref_vf 1920:1080)" -frames:v 1 -f rawvideo "$out/ref-1920.rgb"
ff -i "$ts" -vf "$(ref_vf 1440:1080 "$sited")" -frames:v 1 -f rawvideo "$out/sited-1440.rgb"
ff -i "$ts" -vf "$(ref_vf 1920:1080 "$sited")" -frames:v 1 -f rawvideo "$out/sited-1920.rgb"

cargo build -q --release -p marin-image --example capture
bin=target/release/examples/capture
meta='{"frame":'"$n"',"source":"fixtures/sample.ts"}'
$bin "$out/f$n.yuv" 1440 1080 "$out/marin-1440.rgb" --size 1440x1080
$bin "$out/f$n.yuv" 1440 1080 "$out/marin-1920.rgb" --png "$out/marin-1920.png" --meta "$meta" --bench 30
$bin "$out/f$n.yuv" 1440 1080 "$out/bt601-1440.rgb" --size 1440x1080 --matrix bt601

# psnr filter prints "r:.. g:.. b:.. average:.." for rgb24 input.
psnr() {
  ffmpeg -hide_banner -nostats -f rawvideo -pix_fmt rgb24 -s "$1" -i "$2" -f rawvideo -pix_fmt rgb24 -s "$1" -i "$3" \
    -lavfi psnr -f null - 2>&1 | grep -o 'PSNR r:.*' | sed 's/ min:.*//; s/ max:.*//'
}
row() { printf '%-36s %s\n' "$1" "$(psnr "$2" "$out/$3" "$out/$4")"; }
echo "PSNR vs ffmpeg with the stream's siting (left), the gate:"
row "  native 1440x1080 (>= 48)" 1440x1080 marin-1440.rgb sited-1440.rgb
row "  resized 1920x1080 (>= 45)" 1920x1080 marin-1920.rgb sited-1920.rgb
row "  bt601 control 1440 (must drop)" 1440x1080 bt601-1440.rgb sited-1440.rgb
echo "PSNR vs ffmpeg as briefed (centre siting):"
row "  native 1440x1080" 1440x1080 marin-1440.rgb ref-1440.rgb
row "  resized 1920x1080" 1920x1080 marin-1920.rgb ref-1920.rgb
row "  ffmpeg centre vs ffmpeg left" 1440x1080 ref-1440.rgb sited-1440.rgb

sips -g pixelWidth -g pixelHeight "$out/marin-1920.png" | tail -2
python3 -I - "$out/marin-1920.png" "$meta" <<'EOF'
import struct, sys, zlib
data = open(sys.argv[1], 'rb').read()
pos, found = 8, None
while pos < len(data):
    length, kind = struct.unpack('>I4s', data[pos:pos + 8])
    body = data[pos + 8:pos + 8 + length]
    if kind == b'iTXt' and body.startswith(b'marin\0'):
        # keyword\0 flag method lang\0 translated\0 text
        flag = body[6]
        _lang, _translated, text = body[8:].split(b'\0', 2)
        found = (zlib.decompress(text) if flag else text).decode()
    pos += 12 + length
print('iTXt marin:', found)
sys.exit(0 if found == sys.argv[2] else 1)
EOF
