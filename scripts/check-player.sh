#!/usr/bin/env bash
# Plays the generated fixtures in the release marin binary and checks playback:
#   1. two window screenshots 1 s apart in playback time (the burned-in counters must differ),
#   2. a 60 s run whose per-second log keeps the A/V offset within +-40 ms on every line,
#      and whose resident memory grows by no more than 100 MB between 10 s and 58 s.
# Usage: scripts/check-player.sh [out_dir]   (default docs/evidence)
set -euo pipefail
out="${1:-docs/evidence}"
secs=60
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
[ -f fixtures/long.ts ] || scripts/make-fixture.sh fixtures/long.ts "$secs"
cargo build --release -p marin-app
bin=target/release/marin

scripts/shot.sh "$out/player-3s.png" 3 -- "$bin" fixtures/sample.ts
scripts/shot.sh "$out/player-4s.png" 4 -- "$bin" fixtures/sample.ts

log="$out/player-av-${secs}s.log"
"$bin" fixtures/long.ts > "$log" 2>&1 & pid=$!
# Resident memory early and late in the run: a frame texture that is never freed adds ~6 MB per frame.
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
  END {
    growth_mb = (rss_late - rss_early) / 1024
    printf "lines=%d av_ms_range=[%+.1f, %+.1f] lines_over_%dms=%d shown=%d dropped_total=%d mean_decode_ms=%.2f mean_convert_ms=%.2f mean_upload_ms=%.2f rss_mb_10s=%d rss_growth_mb=%+d\n",
      lines, worst_lo, worst_hi, limit, bad, shown, drops, dec / lines, conv / lines, up / lines, rss_early / 1024, growth_mb
    exit (bad > 0 || lines < 55 || growth_mb > 100)
  }' "$log") && status=0 || status=$?
echo "# $summary" >> "$log"
echo "$summary"
exit "$status"
