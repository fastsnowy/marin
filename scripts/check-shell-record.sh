#!/usr/bin/env bash
# scripts/check-record.sh for marin-shell (Native Shell), against a fake Mirakurun:
#   1. R about a second after the first frame starts a recording, R 5 s later stops it with
#      ended=stopped. The file has a video and an audio stream, at least 4 s of video (packets at
#      29.97 fps, since the fake's loop makes PTS jump back), and decodes from a keyframe,
#   2. R, then Down (next channel) ends the recording with ended=stream-ended, and that file has
#      a video and an audio stream too,
#   3. with the mouse: clicking the record button in the bottom bar starts a recording, and
#      clicking the 録画中 pill in the top bar stops it with ended=stopped,
#   4. with 番組終了で録画を停止 on and a fake whose programmes last one minute, R pressed in the
#      last seconds of a minute ends the recording at the minute with ended=program-ended.
# Recordings go to a scratch folder through $MARIN_STATE_DIR/settings.json and are deleted at the
# end. The log and screenshots (the pill in the top bar, the bottom bar while recording, the saved
# notice) go to the out dir. Keys go through System Events (see scripts/drive.sh), so the terminal
# needs Accessibility access.
# Usage: scripts/check-shell-record.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
work=target/check-shell-record
addr=127.0.0.1:40799
ts=fixtures/sample.ts
mkdir -p "$out" "$work" target/tools
[ -f "$ts" ] || scripts/make-fixture.sh "$ts"
cargo build -q --release -p marin-shell && cargo build -q --release -p fake-mirakurun
# A name of its own, so other marin-shell windows on the machine are never captured or clicked.
bin=target/tools/marin-shell-record
cp target/release/marin-shell "$bin"
. scripts/drive.sh
pointer() { "$mouse_bin" "$MARIN_BIN_NAME" 630 "$@"; }

# Relative, so the log holds no home folder path; marin-shell runs from the repo root.
rec_dir="$work/recordings"
rm -rf "$rec_dir"
printf '{"record_dir": "%s"}\n' "$rec_dir" > "$MARIN_STATE_DIR/settings.json"

app_pid=; fake_pid=; fake2_pid=
cleanup() { kill $app_pid $fake_pid $fake2_pid 2>/dev/null || true; rm -rf "$rec_dir"; }
trap cleanup EXIT
start_fake "$addr" "$ts"

log="$out/shell-record.log"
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
pointer move 560 300; sleep 0.2; pointer move 560 28; sleep 0.4
shot "$out/shell-record-pill.png" || true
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

# 3. Mouse. The player window opens at 1120x630 points; the record button is the fifth from the
# right in the bottom bar (x=944, y=600), and the 録画中 pill sits at the right end of the 56 pt
# top bar (x=1055, y=28).
# click_until <x> <y> <pattern>: wakes the hover chrome and clicks until one more log line matches.
click_until() {
  local before; before=$(grep -c "$3" "$log" || true)
  for _ in 1 2 3; do
    pointer move 560 300; sleep 0.2; pointer move "$1" "$2"; sleep 0.3
    click 630 "$1" "$2"
    for _ in $(seq 20); do [ "$(grep -c "$3" "$log" || true)" -gt "$before" ] && return 0; sleep 0.1; done
  done
  echo "click at $1,$2 got no '$3' in $log" >&2; return 1
}
wait_for_count "$log" "startup: first_shown" 2 20
sleep 2
osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $app_pid) to true" > /dev/null
sleep 0.3
click_until 944 600 "record: start"
pointer move 560 600
sleep 0.5
shot "$out/shell-record-bar.png" || true
sleep 2
click_until 1055 28 "^record: done "
sleep 0.5
shot "$out/shell-record-saved.png" || true
p3=$(done_path 3); e3=$(done_ended 3); s3=$(streams "$p3"); v3=$(video_secs "$p3")
verdict=PASS
[ "$e3" = stopped ] && [ "$s3" = "audio video" ] || verdict=FAIL
awk -v v="$v3" 'BEGIN { exit !(v >= 2) }' || verdict=FAIL
summary="mouse: $verdict ended=$e3 streams=[$s3] video_s=$v3 bytes=$(stat -f%z "$p3") file=$(basename "$p3")"
echo "# $summary" >> "$log"; echo "$summary"
[ "$verdict" = PASS ] || status=1

kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=

# 4. Stop at the programme's end. One service whose programmes start on every whole minute.
cat > "$work/one-minute.toml" <<'EOF2'
event_interval_ms = 1000

[[services]]
network_id = 32736
service_id = 1024
name = "マリンテレビ"
channel_type = "GR"
channel = "27"

[[tuners]]
name = "fake-gr-0"
types = ["GR"]

[[schedule]]
name = "一分番組"
description = "一分で終わる。"
minutes = 1
genre = [0, 0]
EOF2
printf '{"record_dir": "%s", "record_stop_at_program_end": true}\n' "$rec_dir" > "$MARIN_STATE_DIR/settings.json"
addr2=127.0.0.1:40800
target/release/fake-mirakurun --listen "$addr2" --ts "$ts" --config "$work/one-minute.toml" > /dev/null 2>&1 & fake2_pid=$!
for _ in $(seq 50); do curl -sf "http://$addr2/api/services" > /dev/null && break; sleep 0.1; done
"$bin" --mirakurun "http://$addr2" >> "$log" 2>&1 & app_pid=$!
wait_for_count "$log" "guide: loaded" 2 20
# Start between :50 and :54 of a minute, so the programme on air ends a few seconds in. Entering
# later than :54 waits for the next minute, so R never lands on the far side of the boundary.
until sec=$((10#$(date +%S))); [ "$sec" -ge 50 ] && [ "$sec" -le 54 ]; do sleep 0.5; done
press "$app_pid" $K_R "$log" "record: start"
sleep 1
shot "$out/shell-record-program-end.png" || true
wait_for_count "$log" "^record: done " 4 20
p4=$(done_path 4); e4=$(done_ended 4); s4=$(streams "$p4"); v4=$(video_secs "$p4")
stopped_at=$(date +%S)
verdict=PASS
[ "$e4" = program-ended ] && [ "$s4" = "audio video" ] || verdict=FAIL
# Stopped within a few seconds after the minute turned, not before it.
[ "$((10#$stopped_at))" -lt 15 ] || verdict=FAIL
summary="program-end: $verdict ended=$e4 streams=[$s4] video_s=$v4 stopped_at_second=$stopped_at bytes=$(stat -f%z "$p4") file=$(basename "$p4")"
echo "# $summary" >> "$log"; echo "$summary"
[ "$verdict" = PASS ] || status=1

kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=
exit "$status"
