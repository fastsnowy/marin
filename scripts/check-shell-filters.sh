#!/usr/bin/env bash
# Native filters in marin-shell, on fixtures/logo.ts (scripts/make-logo-fixture.sh: a synthetic
# logo at 55 % opacity over static colour bars) with delogo on (--filters) and off:
#   1. a window screenshot of each, side by side,
#   2. C then Enter saves the frame on screen; in the PNG the logo box is compared with the same box
#      of fixtures/sample.ts (the stream without the logo), scaled as the save scales: with delogo
#      it scores PSNR >= 28 dB and at least 10 dB above the save without it. MPEG-2 rings around
#      the logo's hard edges, and those faint edges are what keeps it from scoring higher,
#   3. the per-second "filters:" lines next to the player's meter while delogo is on.
# Usage: scripts/check-shell-filters.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
work=target/check-shell-filters
mkdir -p "$out" "$work"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
[ -f fixtures/logo.ts ] && [ -f fixtures/logo-filters.json ] || scripts/make-logo-fixture.sh fixtures/logo.ts
cargo build -q --release -p marin-shell
bin=target/release/marin-shell
. scripts/drive.sh
# The player window is 1120 points wide; the capture window 1140.
window_id() { "$winid_bin" marin-shell | awk -v lo="$min_w" -v hi="$max_w" '$5==1 && $3>=lo && $3<hi {print $1; exit}'; }
min_w=1100; max_w=1130

app_pid=
trap 'kill $app_pid 2>/dev/null || true' EXIT

# The logo box (820,60 200x80 in the 1440x1080 stream) in a 1920x1080 save, with a margin.
box="crop=290:100:1080:50"
ffmpeg -v error -y -i fixtures/sample.ts -frames:v 1 -vf "scale=1920:1080:flags=lanczos:in_color_matrix=bt709:in_range=tv:out_range=pc,$box" "$work/clean.png"
box_psnr() {
  ffmpeg -hide_banner -nostats -i "$1" -i "$work/clean.png" -lavfi "[0:v]$box,format=rgb24[a];[1:v]format=rgb24[b];[a][b]psnr" -f null - 2>&1 |
    sed -n 's/.*average:\([0-9.inf]*\).*/\1/p'
}

# run <name> <marin args...>: plays, saves the frame on screen, and prints the box's PSNR.
run() {
  local name=$1; shift
  local log="$out/shell-filters-$name.log" saves="$work/out-$name"
  rm -rf "$saves"
  "$bin" --out "$saves" "$@" fixtures/logo.ts > "$log" 2>&1 & app_pid=$!
  wait_for "$log" "first shown" 15
  sleep 3
  shot "$work/$name.png"
  press "$app_pid" $K_C "$log" "capture: shown"
  wait_for "$log" "capture: session" 15
  sleep 0.5
  min_w=1130; max_w=1190
  shot "$out/shell-filters-$name-capture.png"
  min_w=1100; max_w=1130
  press "$app_pid" $K_RETURN "$log" "capture: saved"
  sleep 1
  kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; app_pid=
  local path
  path=$(sed -n 's/^capture: saved path=\(.*\) pts=[0-9]*$/\1/p' "$log" | tail -1)
  cp "$path" "$work/$name-saved.png"
  box_psnr "$path"
}

on=$(run on --filters fixtures/logo-filters.json)
off=$(run off)
ffmpeg -v error -y -i "$work/off.png" -i "$work/on.png" \
  -filter_complex "[0:v]scale=1120:-1,pad=1130:ih:0:0:white[a];[1:v]scale=1120:-1[b];[a][b]hstack" "$out/shell-filters-off-on.png"
ffmpeg -v error -y -i "$work/off-saved.png" -i "$work/on-saved.png" \
  -filter_complex "[0:v]$box,pad=290:ih:0:0:white[a];[1:v]$box[b];[a][b]hstack" "$out/shell-filters-saved-box-off-on.png"

meter=$(awk '/^filters: frames=/ {
    for (i = 2; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] }
    n++; frames += v["frames"]; mean += v["mean_ms"]; if (v["max_ms"] + 0 > max) max = v["max_ms"] + 0; skipped += v["skipped"]
  } END { printf "filter_lines=%d frames=%d mean_ms=%.3f max_ms=%.3f skipped=%d", n, frames, n ? mean / n : 0, max, skipped }' "$out/shell-filters-on.log")
verdict=PASS
awk -v on="$on" -v off="$off" 'BEGIN { exit !(on >= 28 && on >= off + 10) }' || verdict=FAIL
grep -q '^filters: set cli active=\[cli/delogo\] errors=\[\]' "$out/shell-filters-on.log" || verdict=FAIL
! grep -q '^filters:' "$out/shell-filters-off.log" || verdict=FAIL
summary="filters: $verdict saved_box_psnr_db on=$on off=$off $meter"
echo "# $summary" >> "$out/shell-filters-on.log"
echo "$summary"
[ "$verdict" = PASS ]
