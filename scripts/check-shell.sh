#!/usr/bin/env bash
# B1 spike gate for marin-shell (Native Shell + Metal) next to marin-app (GPUI) on the same files:
#   1. a 60 s run of each on fixtures/long.ts, summarised from the per-second meter lines,
#   2. time to first frame: process launch to "startup: first_shown", <runs> launches of each,
#   3. marin-shell screenshots with the overlay, before and after clicking its button,
#   4. the shader colour check against yuvutils (fixtures/bars.ts).
# Usage: scripts/check-shell.sh [out_dir] [runs]   (default target/b1-evidence, 5)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/b1-evidence}"; runs="${2:-5}"
mkdir -p "$out"
[ -f fixtures/long.ts ] || scripts/make-fixture.sh fixtures/long.ts 60
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
[ -f fixtures/bars.ts ] || ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i "smptehdbars=size=1440x1080:rate=30000/1001,format=yuv420p" -f lavfi -i "sine=frequency=440:sample_rate=48000" \
  -t 3 -vf setfield=tff -c:v mpeg2video -flags +ilme+ildct -b:v 15M -g 15 -aspect 16:9 \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv -c:a aac -ac 2 -f mpegts fixtures/bars.ts
cargo build -q --release -p marin-shell && cargo build -q --release -p marin-app
shell=target/release/marin-shell; app=target/release/marin
mouse=target/tools/mouse
[ -x "$mouse" ] || { mkdir -p target/tools && swiftc -O scripts/tools/mouse.swift -o "$mouse"; }

summarise() {
  awk '
    /^t=/ {
      for (i = 1; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] }
      if (v["shown"] == 0 || (v["vq"] == 0 && v["aq_ms"] == 0)) next
      lines++
      if (lines == 1) next
      n++; shown += v["shown"]; dropped += v["dropped"]
      if (min_fps == "" || v["shown"] + 0 < min_fps) min_fps = v["shown"] + 0
      if (v["av_min"] + 0 < lo) lo = v["av_min"] + 0
      if (v["av_max"] + 0 > hi) hi = v["av_max"] + 0
      up += v["upload_ms"]; conv += v["convert_ms"]
    }
    END { printf "seconds=%d mean_fps=%.2f min_fps=%d dropped_per_s=%.2f av_ms_range=[%+.1f, %+.1f] mean_convert_ms=%.2f mean_upload_ms=%.2f (first second and drained end excluded)\n", n, shown / n, min_fps, dropped / n, lo, hi, conv / n, up / n }' "$1"
}

for bin in "$shell" "$app"; do
  name=$(basename "$bin"); log="$out/av-60s-$name.log"
  "$bin" fixtures/long.ts > "$log" 2>&1 & pid=$!
  sleep 63; kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true
  echo "av $name: $(summarise "$log")"
  sleep 2
done

now_ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
for bin in "$shell" "$app"; do
  name=$(basename "$bin"); all=()
  for run in $(seq "$runs"); do
    log="$out/ttff-$name-$run.log"
    start=$(now_ms)
    "$bin" fixtures/sample.ts > "$log" 2>&1 & pid=$!
    for _ in $(seq 200); do grep -q "startup: first_shown" "$log" && break; sleep 0.01; done
    end=$(now_ms)
    kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true
    all+=($((end - start)))
    sleep 1
  done
  echo "ttff $name (launch to first_shown, ms): ${all[*]} median=$(printf '%s\n' "${all[@]}" | sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}')"
done

log="$out/overlay.log"
"$shell" fixtures/long.ts > "$log" 2>&1 & pid=$!
sleep 4
id=$(target/tools/winid marin-shell | awk '$5==1 && $3>100 {print $1; exit}')
screencapture -x -o -l "$id" "$out/overlay-before-click.png"
"$mouse" marin-shell 720 click 60 692
sleep 1.5
screencapture -x -o -l "$id" "$out/overlay-after-click.png"
"$mouse" marin-shell 720 click 60 692
sleep 2
kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true
echo "overlay: $(grep -c 'overlay: button pressed' "$log") presses, $(grep 'overlay: paused' "$log" | tr '\n' ' ')"

"$shell" --bars fixtures/bars.ts | tee "$out/bars.log"
