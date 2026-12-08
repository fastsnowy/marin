#!/usr/bin/env bash
# Resizes the marin-shell window step by step and toggles full screen through System Events while
# recording the screen, then reports the share of near-black pixels in each recorded frame (a
# black flash shows as frames far darker than their neighbours) and the app's resize log lines
# (drawable size in pixels against the size in points gives the backing scale).
# Usage: scripts/check-shell-resize.sh [out_dir]   (default target/b1-evidence/resize)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/b1-evidence/resize}"; rm -rf "$out"; mkdir -p "$out"
bin=target/release/marin-shell
cargo build -q --release -p marin-shell
"$bin" fixtures/long.ts > "$out/app.log" 2>&1 & pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT
sleep 3
screencapture -x -v -V 25 "$out/screen.mov" & cap=$!
sleep 1; t0=$(perl -MTime::HiRes=time -e "printf q(%.2f), time")
ax() { echo "action $(perl -MTime::HiRes=time -e "printf q(%.2f), time - $t0") $1" >> "$out/actions.log"; osascript -e "tell application \"System Events\" to tell (first process whose unix id is $pid) to $1" > /dev/null; }
for size in "900, 600" "1400, 800" "700, 700" "1600, 900" "1280, 752"; do ax "set size of (first window whose name is \"marin-shell\") to {$size}"; sleep 0.4; done
ax 'set value of attribute "AXFullScreen" of (first window whose name is "marin-shell") to true'; sleep 3
ax 'set value of attribute "AXFullScreen" of (first window whose name is "marin-shell") to false'; sleep 4
wait $cap 2>/dev/null || true
ffmpeg -hide_banner -i "$out/screen.mov" -vf "blackframe=amount=0:threshold=24" -f null - 2>&1 \
  | sed -n 's/.*frame:\([0-9]*\) pblack:\([0-9]*\) .* t:\([0-9.]*\).*/\1 \2 \3/p' > "$out/black.txt"
awk '{ if (NR > 1) { d = $2 - prev; if (d > max_jump) { max_jump = d; at = $3 } } prev = $2 }
  END { printf "frames=%d largest frame-to-frame rise in black share=%d%% at t=%ss\n", NR, max_jump, at }' "$out/black.txt"
grep '^resize:' "$out/app.log" | sort | uniq -c | sort -rn | head -20
echo "resizes not drawn: $(grep -c 'drawn=false' "$out/app.log" || true)"
