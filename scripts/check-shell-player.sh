#!/usr/bin/env bash
# scripts/check-player.sh for marin-shell (Native Shell), on the same fixtures and limits:
#   1. two window screenshots 1 s apart in playback time (the burned-in counters must differ),
#   2. a 60 s run whose per-second log keeps the A/V offset within +-40 ms on every line,
#      and whose resident memory grows by no more than 100 MB between 10 s and 58 s,
#   3. Space (the keymap's TogglePause) pauses and resumes: the log shows the key and paused
#      meter lines in between.
# With FILTERS=file.json, every run plays with those native filters on (marin-shell --filters), and
# the summary adds the per-second "filters:" numbers.
# Usage: [FILTERS=file.json] scripts/check-shell-player.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
secs=60
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
[ -f fixtures/long.ts ] || scripts/make-fixture.sh fixtures/long.ts "$secs"
cargo build -q --release -p marin-shell
bin=target/release/marin-shell
args=()
[ -z "${FILTERS:-}" ] || args=(--filters "$FILTERS")
. scripts/drive.sh

scripts/shot.sh "$out/shell-player-3s.png" 3 -- "$bin" ${args[@]+"${args[@]}"} fixtures/sample.ts
scripts/shot.sh "$out/shell-player-4s.png" 4 -- "$bin" ${args[@]+"${args[@]}"} fixtures/sample.ts

log="$out/shell-player-av-${secs}s.log"
"$bin" ${args[@]+"${args[@]}"} fixtures/long.ts > "$log" 2>&1 & pid=$!
sleep 10; rss_early=$(ps -o rss= -p "$pid" | tr -d ' ')
sleep $((secs - 12)); rss_late=$(ps -o rss= -p "$pid" | tr -d ' ')
sleep 5
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true

summary=$(awk -v limit=40 -v rss_early="$rss_early" -v rss_late="$rss_late" '
  /^t=/ {
    for (i = 1; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] }
    if (v["shown"] == 0) next
    lines++
    if (v["av_min"] + 0 < worst_lo) worst_lo = v["av_min"] + 0
    if (v["av_max"] + 0 > worst_hi) worst_hi = v["av_max"] + 0
    if (v["av_min"] + 0 < -limit || v["av_max"] + 0 > limit) bad++
    shown += v["shown"]; dec += v["decode_ms"]; conv += v["convert_ms"]; up += v["upload_ms"]; drops = v["dropped_total"]
  }
  /^filters: frames=/ {
    for (i = 2; i <= NF; i++) { split($i, kv, "="); f[kv[1]] = kv[2] }
    flines++; fmean += f["mean_ms"]; if (f["max_ms"] + 0 > fmax) fmax = f["max_ms"] + 0; fskipped += f["skipped"]
  }
  END {
    growth_mb = (rss_late - rss_early) / 1024
    printf "lines=%d av_ms_range=[%+.1f, %+.1f] lines_over_%dms=%d shown=%d dropped_total=%d mean_decode_ms=%.2f mean_convert_ms=%.2f mean_upload_ms=%.2f rss_mb_10s=%d rss_growth_mb=%+d",
      lines, worst_lo, worst_hi, limit, bad, shown, drops, dec / lines, conv / lines, up / lines, rss_early / 1024, growth_mb
    if (flines) printf " filter_lines=%d filter_mean_ms=%.3f filter_max_ms=%.3f filter_skipped=%d", flines, fmean / flines, fmax, fskipped
    printf "\n"
    exit (bad > 0 || lines < 55 || growth_mb > 100)
  }' "$log") && status=0 || status=$?
echo "# $summary" >> "$log"
echo "player: $summary"

log="$out/shell-pause.log"
"$bin" ${args[@]+"${args[@]}"} fixtures/long.ts > "$log" 2>&1 & pid=$!
wait_for "$log" "first shown" 10
sleep 2
press "$pid" $K_SPACE "$log" "key: TogglePause" || status=1
sleep 2.5
press "$pid" $K_SPACE "$log" "key: TogglePause" || status=1
sleep 2.5
kill "$pid" 2>/dev/null || true
wait "$pid" 2>/dev/null || true
paused=$(grep -c '^t=.* paused$' "$log" || true)
resumed=$(awk '/key: TogglePause/ { k++ } k == 2 && /^t=/ && !/paused$/ { n++ } END { print n + 0 }' "$log")
echo "pause: keys=$(grep -c 'key: TogglePause' "$log") paused_lines=$paused playing_lines_after_resume=$resumed"
[ "$paused" -ge 1 ] && [ "$resumed" -ge 1 ] || status=1
exit "$status"
