#!/usr/bin/env bash
# scripts/check-live.sh for marin-shell (Native Shell), against the same fake Mirakurun:
#   1. a 60 s run crosses the fake's 10 s loop point at least 5 times without stalling, and keeps
#      the A/V offset within +-40 ms on every per-second line except the line where the epoch
#      changes (the loop jump),
#   2. the channel drawer switches to the next channel: the log shows the new stream opening and
#      frames shown after it; window screenshots before and after (drawer open) go to the out dir.
# Usage: scripts/check-shell-live.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
secs=60
addr=127.0.0.1:40799
url="http://$addr"
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
cargo build -q --release -p marin-shell && cargo build -q --release -p fake-mirakurun
bin=target/release/marin-shell
. scripts/drive.sh
window_id() { "$winid_bin" marin-shell | awk '$5==1 && $3>100 {print $1; exit}'; }
# The player window is 1120x630 points with the content under the title bar.
pointer() { "$mouse_bin" marin-shell 630 "$@"; }

app_pid=
cleanup() { kill $app_pid $fake_pid 2>/dev/null || true; }
trap cleanup EXIT
start_fake "$addr" fixtures/sample.ts

log="$out/shell-live-av-${secs}s.log"
"$bin" --mirakurun "$url" > "$log" 2>&1 & app_pid=$!
sleep $((secs + 2))
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

summary=$(awk -v limit=40 '
  /^t=/ {
    for (i = 1; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] }
    if (v["shown"] == 0) next
    lines++
    jump = (lines > 1 && v["epoch"] != epoch); epoch = v["epoch"]
    lo = v["av_min"] + 0; hi = v["av_max"] + 0
    if (jump) { jumps++; if (lo < jlo) jlo = lo; if (hi > jhi) jhi = hi; next }
    if (lo < worst_lo) worst_lo = lo
    if (hi > worst_hi) worst_hi = hi
    if (lo < -limit || hi > limit) bad++
    if (lines > 1 && v["shown"] < 55) stalls++
    drops = v["dropped_total"]
  }
  END {
    printf "lines=%d loop_jumps=%d av_ms_range=[%+.1f, %+.1f] at_jumps=[%+.1f, %+.1f] lines_over_%dms=%d stalled_lines=%d dropped_total=%d\n",
      lines, jumps, worst_lo, worst_hi, jlo, jhi, limit, bad, stalls, drops
    exit (bad > 0 || stalls > 0 || jumps < 5 || lines < secs - 5)
  }' secs=$secs "$log") && status=0 || status=$?
echo "# $summary" >> "$log"
echo "live: $summary"

switch_log="$out/shell-live-switch.log"
"$bin" --mirakurun "$url" > "$switch_log" 2>&1 & app_pid=$!
wait_for "$switch_log" "opened in" 15
sleep 3
pointer move 560 300; sleep 0.3; pointer move 560 590; sleep 0.5
pointer click 764 600
wait_for "$switch_log" "ui: panel Channels" 5
sleep 1
shot "$out/shell-live-switch-before.png"
pointer click 950 258
wait_for "$switch_log" "tune: start .*/services/3273601025/stream" 5
sleep 6
[ "$(grep -c 'opened in' "$switch_log")" -ge 2 ] || { echo "second channel did not open" >&2; exit 1; }
shot "$out/shell-live-switch-after.png"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true
shown_after=$(awk '/opened in/ { n++ } n == 2 && /^t=/ { split($0, a, "shown="); split(a[2], b, " "); s += b[1] } END { print s + 0 }' "$switch_log")
echo "switch: $(grep 'opened in' "$switch_log" | sed 's/^tune: //' | paste -sd ';' -) frames_after_switch=$shown_after"
[ "$shown_after" -gt 100 ] || status=1
exit "$status"
