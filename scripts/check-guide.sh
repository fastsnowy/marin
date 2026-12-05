#!/usr/bin/env bash
# Drives the programme guide in the release marin binary against a fake Mirakurun and checks:
#   1. the first service tunes, the guide loads beside it, and G opens the guide on the GR band,
#   2. Down scrolls 30 minutes, a wheel scroll moves the grid further, Home returns to now,
#   3. A turns on アニメのみ強調,
#   4. / opens the search field, typed Japanese reaches it, and Enter steps through the matches
#      in start order, then service order (the subchannel's shared copy right after its main),
#   5. clicking a future cell selects it and shows its details,
#   6. clicking a cell airing now on the second column tunes that service (マリンテレビ2) and
#      returns to the player, which shows frames from the new stream.
# Screenshots and the log go to the out dir. Mouse and keys go through CGEvent and System Events
# (see scripts/drive.sh), so the terminal needs Accessibility access.
# Usage: scripts/check-guide.sh [out_dir]   (default docs/evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-docs/evidence}"
addr=127.0.0.1:40797
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
cargo build -q --release -p marin-app -p fake-mirakurun
bin=target/release/marin
. scripts/drive.sh

app_pid=; fake_pid=
cleanup() { kill $app_pid $fake_pid 2>/dev/null || true; }
trap cleanup EXIT
start_fake "$addr" fixtures/sample.ts

log="$out/guide.log"
fail() { echo "FAIL: $*" >&2; exit 1; }
# field <line pattern> <key>: the value of key=... on the last log line matching the pattern.
field() { grep "$1" "$log" | tail -1 | tr ' ' '\n' | sed -n "s/^$2=//p"; }

"$bin" --mirakurun "http://$addr" > "$log" 2>&1 & app_pid=$!
wait_for "$log" "frame: first" 15
wait_for "$log" "guide: loaded" 15
grep -q "tune: start .*/services/3273601024/stream" "$log" || fail "first service did not tune"
sleep 1

press "$app_pid" $K_G "$log" "guide: open"
[ "$(field 'guide: open' band)" = GR ] || fail "guide did not open on GR"
content_h=$(field 'guide: open' viewport | cut -dx -f2)
top0=$(field 'guide: open' top)
body_y=$(field 'guide: open' body_y); gutter=$(field 'guide: open' gutter)
col_w=$(field 'guide: open' col_w); ppm=$(field 'guide: open' px_per_min)
sleep 1.5
shot "$out/guide-open.png"

press "$app_pid" $K_DOWN "$log" "guide: scroll"
[ "$(field 'guide: scroll' top)" -eq $((top0 + 1800000)) ] || fail "Down did not scroll 30 minutes"
wheel "$content_h" 400 300 -600
sleep 1.5
top_wheel=$(field 'guide: frames' top)
[ "$top_wheel" -gt $((top0 + 1800000)) ] || fail "wheel did not scroll (top=$top_wheel)"
press "$app_pid" $K_HOME "$log" "guide: scroll"
[ "$(field 'guide: scroll' top)" -eq "$top0" ] || fail "Home did not return to now"

press "$app_pid" $K_A "$log" "guide: anime emphasis on"
sleep 1.5
shot "$out/guide-anime.png"

# / opens the search field; Japanese text arrives as an IME commit would. Enter finds the next
# 灯台守 episode on マリンテレビ, then the same slot on マリンテレビ2 (its shared copy), then on
# うみねこ放送: every fake service airs the same schedule.
press "$app_pid" $K_SLASH "$log" "guide: search open"
type_text "灯台"
sleep 0.3
for want in 3273601024 3273601025 3273701032; do
  press "$app_pid" $K_RETURN "$log" "guide: search \"灯台\" -> program"
  grep "guide: search " "$log" | tail -1 | grep -q "service $want " || fail "search hit $(grep 'guide: search ' "$log" | tail -1), want service $want"
done
hits=$(grep 'guide: search "灯台" -> program' "$log" | awk '{ for (i = 1; i <= NF; i++) if ($i == "start") print $(i + 1) }' | paste -sd ' ' -)
set -- $hits
[ "$1" -eq "$2" ] && [ "$2" -eq "$3" ] || fail "search order: starts $hits"
sleep 1.5
shot "$out/guide-search.png"
press "$app_pid" $K_ESCAPE "$log" "guide: search close"

# Column 2 is マリンテレビ2. y of a time t in window coordinates: body_y + (t - top) * px_per_min.
x=$(awk -v g="$gutter" -v w="$col_w" 'BEGIN { printf "%d", g + w * 1.5 }')
y_at() { awk -v by="$body_y" -v t="$1" -v top="$top0" -v ppm="$ppm" 'BEGIN { printf "%d", by + (t - top) / 60000 * ppm }'; }
now() { python3 -I -c 'import time; print(int(time.time() * 1000))'; }

# A cell two hours ahead is in the future: it selects and shows details. The grid is 2.5 h tall
# at 540 px, so scroll an hour down first and aim 1 h 45 min ahead of the top.
press "$app_pid" $K_DOWN "$log" "guide: scroll"
press "$app_pid" $K_DOWN "$log" "guide: scroll"
top1=$(field 'guide: scroll' top)
future_y=$(awk -v by="$body_y" -v ppm="$ppm" 'BEGIN { printf "%d", by + 105 * ppm }')
selects=$(grep -c "guide: select program" "$log" || true)
click "$content_h" "$x" "$future_y"
wait_for "$log" "guide: select program" 5
[ "$(grep -c 'guide: select program' "$log")" -gt "$selects" ] || fail "future cell did not select"
sleep 1.5
shot "$out/guide-details.png"
echo "future cell: $(grep 'guide: select program' "$log" | tail -1) (top=$top1)"

press "$app_pid" $K_HOME "$log" "guide: scroll"
# Aim 40 s before now, inside the programme on air, unless it began less than a minute ago.
t=$(now)
if [ $(( t % 1800000 )) -lt 60000 ]; then t=$((t + 20000)); else t=$((t - 40000)); fi
click "$content_h" "$x" "$(y_at "$t")"
wait_for "$log" "guide: tune 3273601025" 5 || fail "clicking the airing cell did not tune マリンテレビ2"
wait_for "$log" "tune: start .*/services/3273601025/stream" 5
wait_for "$log" "opened in" 15
for _ in $(seq 100); do [ "$(grep -c 'opened in' "$log")" -ge 2 ] && break; sleep 0.1; done
[ "$(grep -c 'opened in' "$log")" -ge 2 ] || fail "the second stream did not open"
sleep 3
shot "$out/guide-tuned.png"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

shown_after=$(awk '/opened in/ { n++ } n == 2 && /^t=/ { split($0, a, "shown="); split(a[2], b, " "); s += b[1] } END { print s + 0 }' "$log")
[ "$shown_after" -gt 100 ] || fail "only $shown_after frames after tuning from the guide"
frames=$(awk '/^guide: frames=/ { for (i = 1; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] }
  n++; s += v["avg"]; if (v["max"] > m) m = v["max"] }
  END { printf "seconds=%d frame_ms_avg=%.2f frame_ms_max=%.2f", n, s / n, m }' "$log")
echo "guide: $frames"
echo "tuned: $(grep 'guide: tune' "$log" | sed 's/^guide: //') frames_after=$shown_after"
echo "PASS"
