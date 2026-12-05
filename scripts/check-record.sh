#!/usr/bin/env bash
# Drives recording in the release marin binary against a fake Mirakurun and checks the files:
#   1. R about a second after the first frame starts a recording, R 5 s later stops it with
#      ended=stopped. The file has a video and an audio stream, at least 4 s of video (packets at
#      29.97 fps, since the fake's loop makes PTS jump back), and decodes from a keyframe,
#   2. R, then Down (next channel) ends the recording with ended=stream-ended, and that file has
#      a video and an audio stream too,
#   3. with the mouse: clicking the record button in the bottom bar starts a recording, and
#      clicking the 録画中 pill in the top right stops it with ended=stopped.
# Recordings go to a scratch folder through $MARIN_STATE_DIR/settings.json and are deleted at the
# end. The log and screenshots (the pill with the controls hidden, the bar while recording, the
# saved notice) go to the out dir. Keys go through System
# Events (see scripts/drive.sh), so the terminal needs Accessibility access.
# Usage: scripts/check-record.sh [out_dir]   (default docs/evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-docs/evidence}"
work=target/check-record
addr=127.0.0.1:40799
ts=fixtures/sample.ts
mkdir -p "$out" "$work"
[ -f "$ts" ] || scripts/make-fixture.sh "$ts"
cargo build -q --release -p marin-app -p fake-mirakurun
bin=target/release/marin
. scripts/drive.sh

# Relative, so the log holds no home folder path; marin runs from the repo root.
rec_dir="$work/recordings"
rm -rf "$rec_dir"
printf '{"record_dir": "%s"}\n' "$rec_dir" > "$MARIN_STATE_DIR/settings.json"

app_pid=; fake_pid=
cleanup() { kill $app_pid $fake_pid 2>/dev/null || true; rm -rf "$rec_dir"; }
trap cleanup EXIT
start_fake "$addr" "$ts"

log="$out/record.log"
"$bin" --mirakurun "http://$addr" > "$log" 2>&1 & app_pid=$!
wait_for "$log" "frame: first shown" 20
sleep 1

# The n-th "record: done" line: its path (which may hold spaces) and its ended= value.
done_path() { sed -n 's/^record: done path=\(.*\) bytes=[0-9]* skipped=[0-9]* ended=.*$/\1/p' "$log" | sed -n "${1}p"; }
done_ended() { grep '^record: done ' "$log" | sed -n "${1}p" | sed 's/.* ended=//'; }
# ffprobe lists each stream twice, under its program and on its own, so values are deduplicated or
# the first one taken.
streams() { ffprobe -v error -show_entries stream=codec_type -of default=nw=1:nk=1 "$1" | sort -u | tr '\n' ' ' | sed 's/ $//'; }
video_secs() {
  ffprobe -v error -select_streams v:0 -count_packets -show_entries stream=nb_read_packets -of default=nw=1:nk=1 "$1" |
    awk 'NF { printf "%.2f", $1 * 1001 / 30000; exit }'
}
first_pict() { ffprobe -v error -select_streams v:0 -show_entries frame=pict_type -read_intervals '%+#1' -of default=nw=1:nk=1 "$1" | head -1; }

status=0

# 1. Start and stop.
press "$app_pid" $K_R "$log" "record: start"
sleep 3
shot "$out/record-pill.png" || true
sleep 2
press "$app_pid" $K_R "$log" "record: done"
p1=$(done_path 1); e1=$(done_ended 1)
s1=$(streams "$p1"); v1=$(video_secs "$p1"); f1=$(first_pict "$p1")
d1=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$p1")
verdict=PASS
[ "$e1" = stopped ] && [ "$s1" = "audio video" ] && [ "$f1" = I ] || verdict=FAIL
awk -v v="$v1" 'BEGIN { exit !(v >= 4) }' || verdict=FAIL
summary="stop: $verdict ended=$e1 streams=[$s1] video_s=$v1 format_duration_s=$d1 first_picture=$f1 bytes=$(stat -f%z "$p1") file=$(basename "$p1")"
echo "# $summary" >> "$log"; echo "$summary"
[ "$verdict" = PASS ] || status=1

# 2. A channel change ends the recording.
sleep 1
press "$app_pid" $K_R "$log" "record: start"
sleep 3
press "$app_pid" $K_DOWN "$log" "tune: start"
wait_for_count "$log" "^record: done " 2 10
p2=$(done_path 2); e2=$(done_ended 2)
s2=$(streams "$p2"); v2=$(video_secs "$p2"); f2=$(first_pict "$p2")
verdict=PASS
[ "$e2" = stream-ended ] && [ "$s2" = "audio video" ] && [ "$f2" = I ] || verdict=FAIL
awk -v v="$v2" 'BEGIN { exit !(v >= 2) }' || verdict=FAIL
summary="channel-change: $verdict ended=$e2 streams=[$s2] video_s=$v2 first_picture=$f2 bytes=$(stat -f%z "$p2") file=$(basename "$p2")"
echo "# $summary" >> "$log"; echo "$summary"
[ "$verdict" = PASS ] || status=1

# 3. Mouse. The player window opens at 1120x630 points; the record button is the fourth from the
# right in the bottom bar, the pill sits 16 pt from the right edge and 64 pt from the top.
# click_until <x> <y> <pattern>: clicks until one more log line matches, up to 3 tries.
click_until() {
  local before; before=$(grep -c "$3" "$log" || true)
  for _ in 1 2 3; do
    click 630 "$1" "$2"
    for _ in $(seq 20); do [ "$(grep -c "$3" "$log" || true)" -gt "$before" ] && return 0; sleep 0.1; done
  done
  echo "click at $1,$2 got no '$3' in $log" >&2; return 1
}
wait_for "$log" "frame: first shown" 20
sleep 2
osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $app_pid) to true" > /dev/null
sleep 0.3
click_until 980 602 "record: start"
# A zero scroll moves the pointer without clicking, which brings the controls back up.
wheel 630 600 300 0
sleep 0.5
shot "$out/record-bar.png" || true
sleep 2
click_until 1060 80 "^record: done "
sleep 0.5
shot "$out/record-saved.png" || true
p3=$(done_path 3); e3=$(done_ended 3); s3=$(streams "$p3"); v3=$(video_secs "$p3")
verdict=PASS
[ "$e3" = stopped ] && [ "$s3" = "audio video" ] || verdict=FAIL
awk -v v="$v3" 'BEGIN { exit !(v >= 2) }' || verdict=FAIL
summary="mouse: $verdict ended=$e3 streams=[$s3] video_s=$v3 bytes=$(stat -f%z "$p3") file=$(basename "$p3")"
echo "# $summary" >> "$log"; echo "$summary"
[ "$verdict" = PASS ] || status=1

kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=
exit "$status"
