#!/usr/bin/env bash
# scripts/check-capture.sh for marin-shell (Native Shell): drives its capture window from the
# fixture file and from a fake Mirakurun looping it, and checks the saved frame is the right one
# against the same references and limits:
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
# Then, on fixtures/tracks.ts with capture_caption_mode "both":
#   6. the window draws the caption over the preview, and Enter saves a clean PNG and a captioned
#      one whose iTXt says "caption": true and whose pixels differ where the caption is.
# Then, live again:
#   7. dragging the timeshift bar shows keyframe previews before the release jumps there.
# Screenshots: the window as it opens, mid-navigation, with the caption burn on, and mid-drag.
# Enter puts the capture on your clipboard. Keys go through System Events (see scripts/drive.sh).
# Usage: scripts/check-shell-capture.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
work=target/check-shell-capture
addr=127.0.0.1:40798
ts=fixtures/sample.ts
mkdir -p "$out" "$work"
[ -f "$ts" ] || scripts/make-fixture.sh "$ts"
[ -f fixtures/tracks.ts ] || scripts/make-tracks-fixture.sh fixtures/tracks.ts
cargo build -q --release -p marin-shell && cargo build -q --release -p fake-mirakurun
bin=target/release/marin-shell
. scripts/drive.sh
# The capture window is 1140 points wide; the player 1120.
window_id() { "$winid_bin" marin-shell | awk '$5==1 && $3>=1130 && $3<1190 {print $1; exit}'; }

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
  python3 -I - "$@" <<'EOF'
import json, struct, sys, zlib
data = open(sys.argv[1], 'rb').read()
pos = 8
while pos < len(data):
    length, kind = struct.unpack('>I4s', data[pos:pos + 8])
    body = data[pos + 8:pos + 8 + length]
    if kind == b'iTXt' and body.startswith(b'marin\0'):
        flag = body[6]
        _lang, _translated, text = body[8:].split(b'\0', 2)
        print(json.loads(zlib.decompress(text) if flag else text).get(sys.argv[2] if len(sys.argv) > 2 else 'pts90k'))
        sys.exit(0)
    pos += 12 + length
sys.exit(1)
EOF
}

# check_source <name> <seconds before C> <marin args...>
check_source() {
  local name=$1 delay=$2; shift 2
  local log="$out/shell-capture-$name.log" saves="$work/out-$name"
  rm -rf "$saves"
  "$bin" --out "$saves" "$@" > "$log" 2>&1 & app_pid=$!
  wait_for "$log" "opened in" 15
  sleep "$delay"
  press "$app_pid" $K_C "$log" "capture: shown"
  wait_for "$log" "capture: session" 15
  sleep 0.5
  shot "$out/shell-capture-$name-picker.png"
  local k i=0
  for k in $K_PAGEDOWN $K_PAGEUP $K_RIGHT $K_RIGHT $K_LEFT; do
    press "$app_pid" "$k" "$log" "capture: select"
    i=$((i + 1))
    if [ "$i" = 1 ]; then sleep 0.5; shot "$out/shell-capture-$name-navigated.png"; fi
  done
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

# Captions burned: C about 3 s into tracks.ts, while the two-line caption from 2.5 s shows, with
# capture_caption_mode "both": one save writes the clean frame and the captioned one.
check_caption() {
  local log="$out/shell-capture-caption.log" saves="$work/out-caption"
  rm -rf "$saves"
  printf '{"capture_caption_mode": "both"}' > "$MARIN_STATE_DIR/settings.json"
  "$bin" --out "$saves" fixtures/tracks.ts > "$log" 2>&1 & app_pid=$!
  wait_for "$log" "opened in" 15
  sleep 2.4
  press "$app_pid" $K_C "$log" "capture: shown"
  wait_for "$log" "capture: session" 15
  wait_for "$log" "capture: caption drawn" 10 || true
  sleep 0.5
  shot "$out/shell-capture-caption.png"
  press "$app_pid" $K_RETURN "$log" "capture: saved"
  wait_for "$log" "capture: copied to clipboard" 10
  press "$app_pid" $K_ESCAPE "$log" "capture: closed"
  kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=
  rm -f "$MARIN_STATE_DIR/settings.json"
  local clean captioned flags changed verdict=PASS
  clean=$(sed -n 's/^capture: saved path=\(.*\) pts=[0-9]*$/\1/p' "$log" | head -1)
  captioned=$(sed -n 's/^capture: saved path=\(.*\) pts=[0-9]*$/\1/p' "$log" | sed -n 2p)
  flags="$(itxt "$clean" caption || echo none),$(itxt "$captioned" caption || echo none)"
  # Pixels the burned caption changed by more than 64 in some channel.
  changed=$(ffmpeg -v error -i "$clean" -i "$captioned" -lavfi "[0:v]format=rgb24[a];[1:v]format=rgb24[b];[a][b]blend=all_mode=difference,format=gray,lut=y='if(gt(val,40),255,0)'" -f rawvideo - | python3 -I -c '
import sys
print(sys.stdin.buffer.read().count(255))')
  [ "$flags" = "None,True" ] || [ "$flags" = "False,True" ] || verdict=FAIL
  [ "$changed" -gt 2000 ] || verdict=FAIL
  local summary="caption: $verdict itxt_caption(clean,captioned)=$flags changed_px=$changed overlay_drawn=$(grep -c 'capture: caption drawn' "$log" || true) files=$(basename "$clean"),$(basename "$captioned")"
  echo "# $summary" >> "$log"
  echo "$summary"
  [ "$verdict" = PASS ]
}

# Drags the timeshift bar from near its live end to 40 % and holds it there for 1.5 s, taking the
# mid-drag screenshot while it is held.
check_scrub() {
  local log="$out/shell-capture-scrub.log"
  "$bin" --mirakurun "http://$addr" > "$log" 2>&1 & app_pid=$!
  wait_for "$log" "opened in" 15
  sleep 8
  press "$app_pid" $K_C "$log" "capture: shown"
  wait_for "$log" "capture: session" 15
  wait_for "$log" "capture: timeshift bar" 5
  sleep 0.5
  local cy ch bx by bw bh
  cy=$(log_value "$log" "capture: controls" y); ch=$(log_value "$log" "capture: controls" h)
  bx=$(log_value "$log" "capture: timeshift bar" x); by=$(log_value "$log" "capture: timeshift bar" y)
  bw=$(log_value "$log" "capture: timeshift bar" w); bh=$(log_value "$log" "capture: timeshift bar" h)
  local content_h y x0 x1
  content_h=$(echo "$cy + $ch" | bc); y=$(echo "$cy + 8 + $by + $bh / 2" | bc)
  x0=$(echo "16 + $bx + $bw * 0.95" | bc); x1=$(echo "16 + $bx + $bw * 0.4" | bc)
  "$mouse_bin" marin-shell "$content_h" drag "$x0" "$y" "$x1" "$y" 1500 & local drag=$!
  sleep 1.3
  shot "$out/shell-capture-scrub.png"
  wait "$drag"
  wait_for_count "$log" "capture: session" 2 15
  sleep 0.5
  press "$app_pid" $K_ESCAPE "$log" "capture: closed"
  kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=
  local previews first_preview jump verdict=PASS
  previews=$(grep -c 'capture: scrub preview' "$log" || true)
  first_preview=$(grep -n 'capture: scrub preview' "$log" | head -1 | cut -d: -f1)
  jump=$(grep -n 'capture: jump' "$log" | head -1 | cut -d: -f1)
  [ "$previews" -gt 0 ] && [ -n "$jump" ] && [ "${first_preview:-999999}" -lt "$jump" ] || verdict=FAIL
  local summary="scrub: $verdict previews=$previews first_preview_line=${first_preview:-none} jump_line=${jump:-none} sessions=$(grep -c 'capture: session' "$log" || true)"
  echo "# $summary" >> "$log"
  echo "$summary"
  [ "$verdict" = PASS ]
}

status=0
check_source file 3 "$ts" || status=1
check_caption || status=1
start_fake "$addr" "$ts"
check_source live 13 --mirakurun "http://$addr" || status=1
check_scrub || status=1
exit "$status"
