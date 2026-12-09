#!/usr/bin/env bash
# scripts/check-image.sh for marin-shell (Native Shell): the colours of the capture window's
# preview and of what it saves, against the same references and limits:
#   1. the preview draws with the player's Metal shader; `marin-shell --bars` renders fixtures/bars.ts's
#      first frame (as scripts/check-shell.sh does) with it under every matrix and range and must match yuvutils within 2/255,
#   2. a capture saved through the window (default size) is 1920x1080 (sips), carries the iTXt
#      "marin" chunk with its pts90k, and scores PSNR >= 45 dB (check-image.sh's resized gate)
#      against ffmpeg's conversion of the same field with the stream's chroma siting. (The app's
#      "source" size is the display size, 1920x1080 for this 1440x1080 SAR 4:3 stream, so
#      check-image.sh's native 1440 gate has no app setting to reach it.)
#   3. the BT.601 wrong-matrix control: the same reference converted with BT.601 must score lower.
# Keys go through System Events (see scripts/drive.sh). macOS only.
# Usage: scripts/check-shell-image.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
work=target/check-shell-image
ts=fixtures/sample.ts
mkdir -p "$out" "$work"
[ -f "$ts" ] || scripts/make-fixture.sh "$ts"
[ -f fixtures/bars.ts ] || ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i "smptehdbars=size=1440x1080:rate=30000/1001,format=yuv420p" -f lavfi -i "sine=frequency=440:sample_rate=48000" \
  -t 3 -vf setfield=tff -c:v mpeg2video -flags +ilme+ildct -b:v 15M -g 15 -aspect 16:9 \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv -c:a aac -ac 2 -f mpegts fixtures/bars.ts
cargo build -q --release -p marin-shell
bin=target/release/marin-shell
. scripts/drive.sh

app_pid=
cleanup() { kill $app_pid 2>/dev/null || true; }
trap cleanup EXIT
status=0

log="$out/shell-image.log"
"$bin" --bars fixtures/bars.ts > "$log" 2>&1 || status=1
cat "$log"

pts0=$(ffprobe -v error -select_streams v:0 -show_entries frame=pts -read_intervals '%+#1' -of csv=p=0 "$ts" | tr -d ', ' | head -1)
field_of() { echo $(( (($1 - pts0) * 2 + 1501) / 3003 )); }
# reference <field> <matrix>: ffmpeg's rgb24 of that field at 1920x1080, sited as the stream says.
reference() {
  local f="$work/ref-1920-$1-$2.rgb"
  [ -f "$f" ] || ffmpeg -v error -y -i "$ts" -vf "bwdif=mode=send_field:parity=auto:deint=all,select=eq(n\,$1),scale=1920:1080:flags=lanczos+accurate_rnd+full_chroma_int:in_color_matrix=$2:in_range=tv:out_range=pc:in_h_chr_pos=0:in_v_chr_pos=128,format=rgb24" -frames:v 1 -f rawvideo "$f"
  echo "$f"
}
psnr() {
  ffmpeg -hide_banner -nostats -i "$1" -f rawvideo -pix_fmt rgb24 -s 1920x1080 -i "$2" \
    -lavfi '[0:v]format=rgb24[a];[a][1:v]psnr' -f null - 2>&1 | sed -n 's/.*average:\([0-9.inf]*\).*/\1/p'
}
itxt() {
  python3 -I - "$1" <<'EOF'
import json, struct, sys, zlib
data = open(sys.argv[1], 'rb').read()
pos = 8
while pos < len(data):
    length, kind = struct.unpack('>I4s', data[pos:pos + 8])
    body = data[pos + 8:pos + 8 + length]
    if kind == b'iTXt' and body.startswith(b'marin\0'):
        flag = body[6]
        _lang, _translated, text = body[8:].split(b'\0', 2)
        print(json.loads(zlib.decompress(text) if flag else text)['pts90k'])
        sys.exit(0)
    pos += 12 + length
sys.exit(1)
EOF
}

saves="$work/out"
rm -rf "$saves"
"$bin" --out "$saves" "$ts" >> "$log" 2>&1 & app_pid=$!
wait_for "$log" "opened in" 15
sleep 3
press "$app_pid" $K_C "$log" "capture: shown"
wait_for "$log" "capture: session" 15
sleep 0.5
press "$app_pid" $K_RETURN "$log" "capture: saved"
wait_for "$log" "capture: copied to clipboard" 10
press "$app_pid" $K_ESCAPE "$log" "capture: closed"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=

path=$(sed -n 's/^capture: saved path=\(.*\) pts=[0-9]*$/\1/p' "$log" | tail -1)
saved=$(sed -n 's/^capture: saved path=.* pts=\([0-9]*\)$/\1/p' "$log" | tail -1)
n=$(field_of "$saved")
size=$(sips -g pixelWidth -g pixelHeight "$path" | awk '/pixel/ {printf "%s%s", sep, $2; sep="x"}')
meta=$(itxt "$path" || echo none)
native=$(psnr "$path" "$(reference "$n" bt709)")
control=$(psnr "$path" "$(reference "$n" bt601)")
verdict=PASS
[ "$size" = 1920x1080 ] && [ "$meta" = "$saved" ] || verdict=FAIL
awk -v p="$native" -v c="$control" 'BEGIN { exit !(p >= 45 && c < p) }' || verdict=FAIL
[ "$status" = 0 ] || verdict=FAIL
summary="image: $verdict bars=$(grep -c 'bars: .* pass' "$log")/4 field=$n saved_pts=$saved itxt_pts=$meta size=$size psnr_bt709_db=$native psnr_bt601_control_db=$control file=$(basename "$path")"
echo "# $summary" >> "$log"
echo "$summary"
[ "$verdict" = PASS ]
