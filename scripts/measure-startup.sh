#!/usr/bin/env bash
# Times starting playback on a Mirakurun, from the startup: lines marin logs for each tune.
#   scripts/measure-startup.sh <url> <runs> <out_dir> <service_id>...
# Each run launches the release marin once per service, in turn (A, B, A, B, ...), waits for the
# first frame shown, presses Down once to switch to the next service and waits for its first
# frame, then quits. Prints one TSV row per tune: ms since that tune started for every mark, and
# first_shown - first_bytes. Logs go to <out_dir>/startup-<service>-<run>.log.
set -euo pipefail
cd "$(dirname "$0")/.."
url="$1"; runs="$2"; out="$3"; shift 3
mkdir -p "$out"
cargo build -q --release -p marin-shell
bin=target/release/marin-shell
. scripts/drive.sh

marks="response_headers first_bytes opened first_video_packet first_keyframe first_decoded first_deinterlaced first_audio audio_device clock_started first_shown first_due"
app_pid=
cleanup() { [ -n "$app_pid" ] && kill "$app_pid" 2>/dev/null || true; }
trap cleanup EXIT

printf 'service\trun\ttune\tteardown'; for m in $marks; do printf '\t%s' "$m"; done; printf '\tbytes_to_shown\n'
for run in $(seq "$runs"); do
  for service in "$@"; do
    log="$out/startup-$service-$run.log"
    "$bin" --mirakurun "$url" --service "$service" > "$log" 2>&1 & app_pid=$!
    if wait_for "$log" "startup: first_shown" 20; then
      sleep 1
      press "$app_pid" $K_DOWN "$log" "tune: start" || true
      wait_for_count "$log" "startup: first_shown" 2 20 || true
      sleep 1
    fi
    kill "$app_pid" 2>/dev/null || true; wait "$app_pid" 2>/dev/null || true; app_pid=
    awk -v service="$service" -v run="$run" -v marks="$marks" '
      function row() {
        if (!tune) return
        printf "%s\t%s\t%d\t%s", service, run, tune, teardown
        for (i = 1; i <= n; i++) printf "\t%s", (names[i] in v) ? v[names[i]] : "-"
        printf "\t%s\n", ("first_shown" in v && "first_bytes" in v) ? v["first_shown"] - v["first_bytes"] : "-"
      }
      BEGIN { n = split(marks, names, " ") }
      /^tune: start/ { row(); tune++; delete v; match($0, /, [0-9]+ ms after the request/); teardown = substr($0, RSTART + 2, RLENGTH - 2) + 0 }
      /^startup: / { v[$2] = $3 }
      END { row() }' "$log"
    sleep 2
  done
done
