#!/usr/bin/env bash
# Drives marin's programme guide window against a fake Mirakurun with 40 terrestrial
# services (the bundled three first, so the fake's schedule and ids stay as check-guide.sh knows
# them) and checks:
#   1. G opens the guide on GR beside the player,
#   2. keys scroll it (Down 30 min, Right one column, Home back to now), a wheel burst and a
#      drag pan it, and Tab switches the band,
#   3. A turns the anime filter on and off,
#   4. / opens the search, typed Japanese reaches it, and Enter steps through the matches in
#      start order, then service order,
#   5. clicking a future cell shows its details, and 録画予約 there reserves it on a fake
#      EPGStation (and 予約を取り消す cancels it); clicking a cell on air on the second column
#      tunes マリンテレビ2 in the player,
#   6. the per-frame cost while scrolling (`guide: frames` lines) is reported, with a warning
#      over the 2 ms/frame target.
# Screenshots and logs go to the out dir. Mouse and keys go through CGEvent and System Events
# (see scripts/drive.sh), so the terminal needs Accessibility access. macOS only.
# Usage: scripts/check-guide.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
addr=127.0.0.1:40798
recorder=127.0.0.1:40796
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
cargo build -q --release -p marin-shell && cargo build -q --release -p fake-mirakurun
bin=target/release/marin
. scripts/drive.sh
wheel_bin=target/tools/wheel
if [ ! -x "$wheel_bin" ] || [ scripts/tools/wheel.swift -nt "$wheel_bin" ]; then
  mkdir -p target/tools && swiftc -O scripts/tools/wheel.swift -o "$wheel_bin"
fi
# The guide window is 1200 points wide; the player 1120.
window_id() { "$winid_bin" marin | awk '$5==1 && $3>=1200 {print $1; exit}'; }

config="$out/guide-fake.toml"
{
  cat crates/fake-mirakurun/src/Default.toml
  for i in $(seq 1 37); do
    printf '\n[[services]]\nnetwork_id = %d\nservice_id = %d\nname = "テスト局%d"\nchannel_type = "GR"\nchannel = "%d"\n' \
      $((32800 + i)) $((2000 + i)) "$i" $((12 + i))
  done
} > "$config"

# A fake EPGStation that keeps reservations in memory: list, add (by programId), show, cancel.
cat > "$out/guide-recorder.py" <<'PY'
import json, re, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
reserves, next_id = {}, [1]
class H(BaseHTTPRequestHandler):
    def reply(self, body, code=200):
        data = json.dumps(body).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(data))); self.end_headers(); self.wfile.write(data)
    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/api/reserves": self.reply({"reserves": list(reserves.values()), "total": len(reserves)})
        elif path == "/api/channels": self.reply([])
        elif m := re.fullmatch(r"/api/reserves/(\d+)", path): self.reply(reserves[int(m[1])]) if int(m[1]) in reserves else self.reply({}, 404)
        else: self.reply({}, 404)
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        rid = next_id[0]; next_id[0] += 1
        reserves[rid] = {"id": rid, "programId": body["programId"], "name": "", "startAt": 0, "endAt": 0}
        print(f"recorder: add {rid} program {body['programId']}", flush=True); self.reply({"reserveId": rid}, 201)
    def do_DELETE(self):
        rid = int(self.path.rsplit("/", 1)[1]); reserves.pop(rid, None)
        print(f"recorder: delete {rid}", flush=True); self.reply({})
    def log_message(self, *a): pass
HTTPServer(("127.0.0.1", int(sys.argv[1])), H).serve_forever()
PY
printf '{"epgstation_url": "http://%s"}' "$recorder" > "$MARIN_STATE_DIR/settings.json"

app_pid=; fake_pid=; recorder_pid=
cleanup() { kill $app_pid $fake_pid $recorder_pid 2>/dev/null || true; }
trap cleanup EXIT
python3 -I "$out/guide-recorder.py" "${recorder##*:}" > "$out/guide-recorder.log" 2>&1 & recorder_pid=$!
target/release/fake-mirakurun --listen "$addr" --ts fixtures/sample.ts --config "$config" > "$out/guide-fake.log" 2>&1 &
fake_pid=$!
for _ in $(seq 50); do curl -sf "http://$addr/api/services" > /dev/null && break; sleep 0.1; done

log="$out/shell-guide.log"
fail() { echo "FAIL: $*" >&2; exit 1; }
# field <line pattern> <key>: the value of key=... on the last log line matching the pattern.
field() { grep "$1" "$log" | tail -1 | tr ' ' '\n' | sed -n "s/^$2=//p"; }

"$bin" --mirakurun "http://$addr" > "$log" 2>&1 & app_pid=$!
wait_for "$log" "opened in" 15
wait_for "$log" "guide: loaded" 15
sleep 1

press "$app_pid" $K_G "$log" "guide: open"
[ "$(field 'guide: open' band)" = GR ] || fail "guide did not open on GR"
[ "$(field 'guide: open' columns)" -eq 40 ] || fail "guide did not list 40 GR columns"
content_h=$(field 'guide: open' viewport | cut -dx -f2)
top0=$(field 'guide: open' top)
body_y=$(field 'guide: open' body_y); gutter=$(field 'guide: open' gutter)
col_w=$(field 'guide: open' col_w); ppm=$(field 'guide: open' px_per_min)
pointer() { "$mouse_bin" marin "$content_h" "$@"; }
sleep 1.5
shot "$out/shell-guide-open.png"

press "$app_pid" $K_DOWN "$log" "guide: scroll"
[ "$(field 'guide: scroll' top)" -eq $((top0 + 1800000)) ] || fail "Down did not scroll 30 minutes"
press "$app_pid" $K_RIGHT "$log" "guide: scroll"
[ "$(field 'guide: scroll' left)" -eq "$col_w" ] || fail "Right did not scroll one column"
press "$app_pid" $K_HOME "$log" "guide: scroll"
[ "$(field 'guide: scroll' top)" -eq "$top0" ] || fail "Home did not return to now"
press "$app_pid" $K_LEFT "$log" "guide: scroll"
sleep 1.2

# A trackpad-like burst: 90 events 16 ms apart down, then 60 to the right, then back up. The
# mid-scroll screenshot is taken while the first burst runs.
"$wheel_bin" marin "$content_h" 600 450 -12 0 90 16 & burst=$!
sleep 0.8
shot "$out/shell-guide-scrolling.png"
wait $burst
"$wheel_bin" marin "$content_h" 600 450 0 -12 60 16
"$wheel_bin" marin "$content_h" 600 450 12 0 90 16
sleep 1.2
grep -q "guide: frames .*by=wheel" "$log" || fail "the wheel did not scroll"
wheel_top=$(field 'guide: frames .*by=wheel' top); wheel_left=$(field 'guide: frames .*by=wheel' left)
[ "$wheel_left" -gt 0 ] || fail "the horizontal wheel did not scroll (left=$wheel_left)"
pointer drag 700 600 500 300
sleep 1.2
grep -q "guide: frames .*by=drag" "$log" || fail "dragging did not pan"
drag_top=$(field 'guide: frames .*by=drag' top)
[ "$drag_top" -gt "$wheel_top" ] || fail "dragging up did not move to later times ($wheel_top -> $drag_top)"

press "$app_pid" $K_TAB "$log" "guide: band BS"
sleep 1
shot "$out/shell-guide-bs.png"
press "$app_pid" $K_TAB "$log" "guide: band CS"
press "$app_pid" $K_TAB "$log" "guide: band GR"

press "$app_pid" $K_A "$log" "guide: anime on"
sleep 1
shot "$out/shell-guide-anime.png"
press "$app_pid" $K_A "$log" "guide: anime off"

# / opens the search field; Japanese text arrives as an IME commit would. Enter finds the next
# 灯台守 episode on マリンテレビ, then the same slot on マリンテレビ2 (its shared copy), then on
# うみねこ放送: every fake service airs the same schedule.
press "$app_pid" $K_SLASH "$log" "guide: search open"
sleep 0.5
type_text "灯台"
sleep 0.5
for want in 3273601024 3273601025 3273701032; do
  press "$app_pid" $K_RETURN "$log" "guide: search \"灯台\" -> program"
  grep "guide: search " "$log" | tail -1 | grep -q "service $want " || fail "search hit $(grep 'guide: search ' "$log" | tail -1), want service $want"
done
hits=$(grep 'guide: search "灯台" -> program' "$log" | awk '{ for (i = 1; i <= NF; i++) if ($i == "start") print $(i + 1) }' | paste -sd ' ' -)
set -- $hits
[ "$1" -eq "$2" ] && [ "$2" -eq "$3" ] || fail "search order: starts $hits"
sleep 1.5
shot "$out/shell-guide-search.png"
press "$app_pid" $K_ESCAPE "$log" "guide: search close"
press "$app_pid" $K_ESCAPE "$log" "guide: details close"

# Column 2 is マリンテレビ2. y of a time t in window coordinates: body_y + (t - top) * px_per_min.
x=$(awk -v g="$gutter" -v w="$col_w" 'BEGIN { printf "%d", g + w * 1.5 }')
y_at() { awk -v by="$body_y" -v t="$1" -v top="$top_now" -v ppm="$ppm" 'BEGIN { printf "%d", by + (t - top) / 60000 * ppm }'; }
now() { python3 -I -c 'import time; print(int(time.time() * 1000))'; }

# A cell 1 h 45 min below the top, an hour on from now, is in the future: it shows details.
press "$app_pid" $K_DOWN "$log" "guide: scroll"
press "$app_pid" $K_DOWN "$log" "guide: scroll"
top_now=$(field 'guide: scroll' top)
selects=$(grep -c "guide: select program" "$log" || true)
pointer click "$x" "$(y_at $((top_now + 105 * 60000)))"
wait_for_count "$log" "guide: select program" $((selects + 1)) 5 || fail "future cell did not select"
sleep 1.5
shot "$out/shell-guide-details.png"
echo "future cell: $(grep 'guide: select program' "$log" | tail -1)"

# 録画予約 sits under the title in the details pane; its y depends on the title's lines, so find
# it by scanning down the pane's button column until the fake recorder hears an add.
pane_x=$(field 'guide: open' viewport | cut -dx -f1); pane_x=$((pane_x - 165))
for y in $(seq 230 12 420); do
  pointer click "$pane_x" "$y"
  sleep 0.4
  grep -q "recorder: add" "$out/guide-recorder.log" && break
done
grep -q "recorder: add" "$out/guide-recorder.log" || fail "録画予約 did not reach the recorder"
wait_for "$log" "guide: reserved program" 5 || fail "the reservation did not come back"
wait_for_count "$log" "guide: 1 reservations" 1 5 || fail "the reservation list did not refresh"
sleep 1
shot "$out/shell-guide-reserved.png"
# Once reserved, the status badge pushes 予約を取り消す below 録画予約's original y.
for cancel_y in $(seq "$y" 12 $((y + 80))); do
  pointer click "$pane_x" "$cancel_y"
  sleep 0.4
  grep -q "recorder: delete" "$out/guide-recorder.log" && break
done
wait_for "$out/guide-recorder.log" "recorder: delete" 5 || fail "予約を取り消す did not reach the recorder"
wait_for "$log" "guide: cancelled reservation" 5 || fail "the cancel did not come back"
echo "reservation: $(grep 'guide: reserved\|guide: cancelled' "$log" | sed 's/^guide: //' | paste -sd ';' -)"
press "$app_pid" $K_ESCAPE "$log" "guide: details close"

press "$app_pid" $K_HOME "$log" "guide: scroll"
top_now=$(field 'guide: scroll' top)
# Aim 40 s before now, inside the programme on air, unless it began less than a minute ago.
t=$(now)
if [ $(( t % 1800000 )) -lt 60000 ]; then t=$((t + 20000)); else t=$((t - 40000)); fi
pointer click "$x" "$(y_at "$t")"
wait_for "$log" "guide: tune 3273601025 from program" 5 || fail "clicking the airing cell did not tune マリンテレビ2"
wait_for "$log" "tune: start .*/services/3273601025/stream" 5 || wait_for "$log" "services/3273601025/stream opened in" 10
sleep 2
shot "$out/shell-guide-tuned.png"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

frames=$(awk '/^guide: frames / && / by=(wheel|drag)/ {
    for (i = 1; i <= NF; i++) { split($i, kv, "="); if (kv[1] == "updates") u = kv[2]; if (kv[1] == "frame_ms") f = kv[2]; if (kv[1] == "fps") fps = kv[2] }
    if (u < 10) next
    n++; s += f; if (f > m) m = f; frames += u; fsum += fps
    # update_ms/core_ms/main_ms "mean" or "avg" follow their names.
    for (i = 1; i <= NF; i++) {
      if ($i == "update_ms") { split($(i + 1), a, "="); us += a[2] }
      if ($i == "core_ms") { split($(i + 1), a, "="); cs += a[2] }
      if ($i == "main_ms") { split($(i + 1), a, "="); ms += a[2] }
      if ($i == "build_ms") { split($(i + 1), a, "="); bs += a[2] }
    }
  }
  END { if (n == 0) { print "seconds=0"; exit 1 }
    printf "seconds=%d scroll_steps=%d fps_avg=%.0f frame_ms_avg=%.2f frame_ms_max=%.2f update_ms_avg=%.3f build_ms_avg=%.3f core_ms_avg=%.3f main_ms_avg=%.3f",
      n, frames, fsum / n, s / n, m, us / n, bs / n, cs / n, ms / n }' "$log")
echo "guide: $frames"
echo "# $frames" >> "$log"
avg=$(echo "$frames" | tr ' ' '\n' | sed -n 's/^frame_ms_avg=//p')
# The cost depends on what else the machine runs, so it is reported, not a failure.
awk -v a="$avg" 'BEGIN { exit !(a <= 2.0) }' || echo "WARN: scrolling cost $avg ms/frame (target <= 2); load: $(uptime | sed 's/.*load averages*: //')"
echo "tuned: $(grep 'guide: tune' "$log" | sed 's/^guide: //' | paste -sd ';' -)"
echo "PASS"
