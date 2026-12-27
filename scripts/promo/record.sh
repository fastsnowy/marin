#!/usr/bin/env bash
# Records marin's windows for the feature video, against server.py. It moves the pointer and brings
# marin to the front, so leave the mouse and keyboard alone until it ends. It plays no sound, leaves
# the clipboard alone, and uses a state directory of its own.
# Takes: live and cap (watch, rewind, step to the burst, save), guide, lib, plugin.
# The edit points go to marks.txt as "<clip> <mark> <seconds into the take>".
# Usage: scripts/promo/record.sh [out_dir]   (run scripts/promo/make.sh scenes first)
# CAMERA_AT: seconds after tuning at which the capture window is opened; it should land 6 to 60
# fields before the burst.
set -euo pipefail
cd "$(dirname "$0")/../.."
here=scripts/promo
out="$(cd "${1:-target/promo}" && pwd)"
port=40821
camera_at="${CAMERA_AT:-22.35}"
[ -f "$out/ts/marin.ts" ] && [ -d "$out/lib" ] || { echo "run scripts/promo/make.sh scenes first" >&2; exit 1; }
# The programme on air changes on the half hour.
[ $((10#$(date +%M) % 30)) -lt 27 ] || { echo "start again after the half hour: the programme would change mid-take" >&2; exit 1; }

cargo build -q --release -p marin-shell
# A name of its own, so no other marin window is recorded or clicked. Replacing the file, not its
# contents, keeps its code signature valid.
bin="$out/marin-promo"
rm -f "$bin"; cp target/release/marin "$bin"
. scripts/drive.sh
tools="$out/tools"; mkdir -p "$tools"
for tool in rec glide pidkey; do
  [ "$tools/$tool" -nt "$here/$tool.swift" ] || swiftc -O "$here/$tool.swift" -o "$tools/$tool"
done

mkdir -p "$MARIN_STATE_DIR/plugins"
echo '{"enabled":["dev.marin.capture-tone"]}' > "$MARIN_STATE_DIR/plugins/host.json"
python3 -I - "$MARIN_STATE_DIR/settings.json" "$out" "$port" <<'PY'
import json, sys
path, out, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
json.dump({
    "mirakurun": f"http://127.0.0.1:{port}", "epgstation_url": f"http://127.0.0.1:{port + 1}",
    "record_dir": f"{out}/lib/rec", "capture_dir": f"{out}/lib/cap", "copy_on_save": False, "muted": True,
    "check_updates_at_start": False, "seek_step_secs": 5, "controls_hide_ms": 1800,
}, open(path, "w"))
PY

app_pid=; rec_pid=; server_pid=
cleanup() {
  set +e
  [ -z "$rec_pid" ] || kill -INT "$rec_pid"
  [ -z "$app_pid" ] || kill "$app_pid"
  [ -z "$server_pid" ] || kill "$server_pid"
} 2> /dev/null
trap cleanup EXIT
python3 -I "$here/server.py" "$port" "$out" > "$out/server.log" 2>&1 & server_pid=$!
for _ in $(seq 50); do curl -sf "http://127.0.0.1:$port/api/services" > /dev/null && break; sleep 0.1; done

log="$out/app.log"; marks="$out/marks.txt"
: > "$marks"
now() { python3 -Ic 'import time; print(time.time())'; }
launch() {
  "$bin" --mirakurun "http://127.0.0.1:$port" --out "$out/saved" > "$log" 2>&1 & app_pid=$!
  wait_for "$log" "opened in" 15
  tuned=$(now)
  sleep 1.2 # the window grows to its size as it opens
}
quit() { kill "$app_pid"; wait "$app_pid" 2> /dev/null || true; app_pid=; }
until_tuned() { python3 -Ic "import time; time.sleep(max(0, $tuned + $1 - time.time()))"; }
window() { "$winid_bin" marin-promo | awk -v w="$1" -v h="$2" '$5==1 && $3==w && $4==h {print $1; exit}'; }
press_key() { "$tools/pidkey" "$app_pid" "$1"; }
glide() { "$tools/glide" "$win" "$@"; }
start_take() {
  clip=$1
  : > "$out/rec.log"
  "$tools/rec" "$win" "$out/rec-$clip.mov" > "$out/rec.log" & rec_pid=$!
  wait_for "$out/rec.log" recording 8
  started=$(sed -n 's/^recording //p' "$out/rec.log")
}
end_take() { kill -INT "$rec_pid"; wait "$rec_pid"; rec_pid=; }
# mark <name> [seconds ago]
mark() { python3 -Ic "import time; print('$clip $1', round(time.time() - $started - ${2:-0}, 2))" | tee -a "$marks"; }
click() { glide "$1" "$2" "$3" click; mark "$4" 0.12; }

take_main() {
  launch; win=$(window 1120 630); glide 560 330 200
  until_tuned 9; start_take live
  until_tuned 13.2; glide 620 420 500
  until_tuned 17.9; click 69 601 700 rewind
  glide 962 601 900; until_tuned "$camera_at"; click 962 601 10 camera
  wait_for "$log" "capture: session" 10
  sleep 0.25; end_take

  win=$(window 1140 740); start_take cap
  local first selected left
  first=$(ffprobe -v error -select_streams v:0 -show_entries frame=pts -read_intervals '%+#1' -of csv=p=0 "$out/ts/marin.ts" | tr -dc '0-9\n' | head -1)
  selected=$(grep -a 'capture: session' "$log" | tail -1 | sed 's/.*pts=//')
  left=$(python3 -Ic "print(995 - round(($selected - $first) * 2 / 3003))") # the burst is field 995
  [ "$left" -ge 6 ] && [ "$left" -le 60 ] || { echo "the capture opened $left fields before the burst; adjust CAMERA_AT=$camera_at" >&2; return 1; }
  glide 102 711 600; mark step
  while [ "$left" -gt 7 ]; do glide 102 711 8 click; left=$((left - 1)); done
  mark slow
  while [ "$left" -gt 0 ]; do glide 102 711 8 click; sleep 0.16; left=$((left - 1)); done
  mark burst 0.17
  sleep 1.3; click 1085 711 700 save
  wait_for "$log" "capture: saved" 5
  sleep 1.6; end_take; quit
}

take_guide() {
  launch; press_key $K_G; wait_for "$log" "guide: open" 5
  sleep 1.2; win=$(window 1200 760); glide 640 420 200
  start_take guide; sleep 0.5
  glide 640 420 10 scroll -330 60; sleep 0.35; glide 640 420 10 scroll 330 45; sleep 0.3
  click 104 60 450 anime; sleep 0.9
  click 440 540 600 select; sleep 1.1
  click 1036 265 500 reserve
  wait_for "$log" "guide: reserved program" 5
  sleep 1.6; end_take; quit
}

take_lib() {
  launch; press_key 37; wait_for "$log" "library: open" 5
  sleep 2; win=$(window 1120 700); glide 700 420 200
  start_take lib; sleep 0.6
  glide 700 420 10 scroll -420 50; sleep 0.25; glide 700 420 10 scroll 420 35; sleep 0.3
  click 214 22 500 captures; sleep 1.2
  glide 600 180 500; sleep 1.2; end_take; quit
}

take_plugin() {
  launch; until_tuned 11; press_key $K_C; wait_for "$log" "capture: session" 10
  sleep 1; win=$(window 1140 740); glide 760 330 200
  start_take plugin; sleep 0.4
  click 1036 21 600 panel; sleep 0.9
  glide 970 344 450 drag 1085 344 700; sleep 0.25
  glide 918 404 450 drag 985 404 700; mark drag
  sleep 1.5; end_take; quit
}

take_main
take_guide
take_lib
take_plugin
