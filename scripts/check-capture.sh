#!/usr/bin/env bash
# Drives the capture picker in the release marin binary, from the fixture file and from a fake
# Mirakurun looping it, and checks the saved frame is the right one:
#   1. C opens a session whose selected field has the PTS that was on screen. Live presses C 13 s in,
#      past the fake's 10 s loop point, so the buffer holds that PTS twice,
#   2. PgDn, PgUp, Right, Right, Left net one field forward; Enter saves and copies; Esc resumes,
#   3. the PNG is 1920x1080 (sips) with an iTXt "marin" JSON whose pts90k is that field,
#   4. its pixels are that field: against ffmpeg's bwdif=mode=send_field output for fields n-2..n+2,
#      scaled as scripts/check-image.sh does, field n scores PSNR >= 45 dB, the best of the five,
#      and at least 3 dB (half the error) above the runner-up. The margin is small because both
#      fields of one coded frame of this progressive fixture differ by about 50 dB, while the
#      resize caps the match at about 55.5 dB (check-image.sh). Exact identity is checked in
#      YUV by marin-capture's tests.
#   5. the clipboard holds an image.
# Enter puts the capture on your clipboard. Keys go through System Events (see scripts/drive.sh).
# Usage: scripts/check-capture.sh [out_dir]   (default docs/evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-docs/evidence}"
work=target/check-capture
addr=127.0.0.1:40798
ts=fixtures/sample.ts
mkdir -p "$out" "$work"
[ -f "$ts" ] || scripts/make-fixture.sh "$ts"
cargo build -q --release -p marin-app -p fake-mirakurun
bin=target/release/marin
. scripts/drive.sh

app_pid=; fake_pid=
cleanup() { kill $app_pid $fake_pid 2>/dev/null || true; }
trap cleanup EXIT

# PTS of the first picture: ffmpeg's field 0.
pts0=$(ffprobe -v error -select_streams v:0 -show_entries frame=pts -read_intervals '%+#1' -of csv=p=0 "$ts" | tr -d ', ' | head -1)
field_of() { echo $(( (($1 - pts0) * 2 + 1501) / 3003 )); }
pts_of() { echo $(( pts0 + $1 / 2 * 3003 + $1 % 2 * 1502 )); }
log_value() { grep "$2" "$1" | tail -1 | tr ' ' '\n' | sed -n "s/^$3=//p"; }

reference() {
  local f="$work/ref-$1.rgb"
  [ -f "$f" ] || ffmpeg -v error -y -i "$ts" -vf "bwdif=mode=send_field:parity=auto:deint=all,select=eq(n\,$1),scale=1920:1080:flags=lanczos+accurate_rnd+full_chroma_int:in_color_matrix=bt709:in_range=tv:out_range=pc:in_h_chr_pos=0:in_v_chr_pos=128,format=rgb24" -frames:v 1 -f rawvideo "$f"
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

# check_source <name> <seconds before C> <marin args...>
check_source() {
  local name=$1 delay=$2; shift 2
  local log="$out/capture-$name.log" saves="$work/out-$name"
  rm -rf "$saves"
  "$bin" --out "$saves" "$@" > "$log" 2>&1 & app_pid=$!
  wait_for "$log" "opened in" 15
  sleep "$delay"
  press "$app_pid" $K_C "$log" "capture: shown"
  wait_for "$log" "capture: session" 15
  sleep 0.5
  shot "$out/capture-$name-picker.png"
  for k in $K_PAGEDOWN $K_PAGEUP $K_RIGHT $K_RIGHT $K_LEFT; do press "$app_pid" "$k" "$log" "capture: select"; done
  press "$app_pid" $K_RETURN "$log" "capture: saved"
  wait_for "$log" "capture: copied to clipboard" 10
  press "$app_pid" $K_ESCAPE "$log" "capture: closed"
  sleep 2
  kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=

  local shown selected saved path n expected
  shown=$(log_value "$log" "capture: shown" pts)
  selected=$(log_value "$log" "capture: session" pts)
  saved=$(log_value "$log" "capture: saved" pts)
  # The program name in the path may hold spaces.
  path=$(sed -n 's/^capture: saved path=\(.*\) pts=[0-9]*$/\1/p' "$log" | tail -1)
  n=$(( $(field_of "$shown") + 1 ))
  expected=$(pts_of "$n")
  local size meta psnrs resumed clip
  size=$(sips -g pixelWidth -g pixelHeight "$path" | awk '/pixel/ {printf "%s%s", sep, $2; sep="x"}')
  meta=$(itxt "$path" || echo none)
  # "field:psnr" for n-2..n+2.
  psnrs=$(for k in $((n - 2)) $((n - 1)) $n $((n + 1)) $((n + 2)); do printf '%s:%s ' "$k" "$(psnr "$path" "$(reference "$k")")"; done)
  # Playback after Esc: a per-second line after "closed" that showed frames and is not paused.
  resumed=$(awk '/capture: closed/ { c = 1 } c && /^t=/ && !/paused/ && !/shown=0 / { n++ } END { print n + 0 }' "$log")
  clip=$(osascript -e 'clipboard info' | grep -o 'PNGf' | head -1 || true)
  local verdict=PASS
  [ "$selected" = "$shown" ] || verdict=FAIL
  [ "$saved" = "$expected" ] && [ "$meta" = "$expected" ] || verdict=FAIL
  [ "$size" = "1920x1080" ] || verdict=FAIL
  local margin
  margin=$(echo "$psnrs" | tr ' ' '\n' | awk -F: -v n="$n" 'NF == 2 { if ($1 == n) own = $2; else if ($2 > best) best = $2 }
    END { printf "%.1f", own - best; exit !(own >= 45 && own >= best + 3) }') || verdict=FAIL
  [ "$resumed" -gt 0 ] && [ "$clip" = "PNGf" ] || verdict=FAIL
  # Which lap of the file the player was reading when C was pressed. From lap 2 on, the buffer
  # also holds the shown PTS from the lap before.
  local lap
  lap=$(( $(log_value "$log" "capture: shown" read_before) / $(stat -f%z "$ts") + 1 ))
  [ "$name" = file ] || [ "$lap" -ge 2 ] || verdict=FAIL
  local summary="$name: $verdict lap=$lap shown_pts=$shown selected_pts=$selected field=$n expected_pts=$expected saved_pts=$saved itxt_pts=$meta size=$size psnr_db_by_field=[${psnrs% }] margin_db=$margin resumed_lines=$resumed clipboard=$clip file=$(basename "$path")"
  echo "# $summary" >> "$log"
  echo "$summary"
  [ "$verdict" = PASS ]
}

status=0
check_source file 3 "$ts" || status=1
start_fake "$addr" "$ts"
check_source live 13 --mirakurun "http://$addr" || status=1
exit "$status"
