#!/usr/bin/env bash
# The settings and setup windows of marin-shell (Native Shell):
#   1. the player's 設定 button opens the settings window,
#   2. a setting changed through the UI (自動 CM スキップ, 再生・タイムシフト page) is in
#      settings.json, and still on after the shell restarts,
#   3. with no Mirakurun saved, the setup window takes a fake Mirakurun's URL, connects and the
#      player plays it; the URL is saved,
#   4. screenshots of every settings page and of the setup window (empty, and with the error of a
#      saved Mirakurun that does not answer).
# Usage: scripts/check-shell-settings.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
addr=127.0.0.1:40712
dead=http://127.0.0.1:40711
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
cargo build -q --release -p marin-shell && cargo build -q --release -p fake-mirakurun
. scripts/drive.sh
# A name of its own, so other marin-shell windows on the machine are never captured or clicked.
bin=target/tools/marin-shell-settings
cp target/release/marin-shell "$bin"
name=$(basename "$bin")
window_of() { "$winid_bin" "$name" | awk -v w="$1" '$5==1 && $3==w {print $1; exit}'; }
capture() { screencapture -x -o -l "$(window_of "$1")" "$2"; }
pointer() { "$mouse_bin" "$name" "$@"; }
settings_json() { cat "$MARIN_STATE_DIR/settings.json" 2>/dev/null || true; }

app_pid=
cleanup() { kill $app_pid ${fake_pid:-} 2>/dev/null || true; }
trap cleanup EXIT
status=0
fail() { echo "FAIL: $*" >&2; status=1; }

# 1. The 設定 button (player window 1120x630; the bottom bar shows while the pointer moves).
log="$out/settings-open.log"
"$bin" fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "first shown" 10
pointer 630 move 560 400; sleep 0.3; pointer 630 move 560 600; sleep 0.8
pointer 630 click 1015 600
wait_for "$log" "settings: open Appearance" 5 && echo "open: the 設定 button opened the settings window" || fail "the 設定 button opened nothing"
sleep 1; capture 880 "$out/settings-from-button.png" || fail "no settings window"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

# 2. A setting changed in the UI persists across a restart (settings window 880x620).
log="$out/settings-persist.log"
"$bin" --settings playback fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "settings: open Playback" 10; sleep 2
before=$(settings_json | grep -c '"auto_skip_cm": true' || true)
pointer 620 click 831 480
for _ in $(seq 30); do settings_json | grep -q '"auto_skip_cm": true' && break; sleep 0.1; done
after=$(settings_json | grep -c '"auto_skip_cm": true' || true)
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true
"$bin" --settings playback fixtures/sample.ts >> "$log" 2>&1 & app_pid=$!
wait_for "$log" "first shown" 10; sleep 2
capture 880 "$out/settings-persisted.png"
kept=$(settings_json | grep -c '"auto_skip_cm": true' || true)
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true
echo "persist: auto_skip_cm true before=$before after_click=$after after_restart=$kept ($MARIN_STATE_DIR/settings.json)"
[ "$before" = 0 ] && [ "$after" = 1 ] && [ "$kept" = 1 ] || fail "自動 CM スキップ did not persist"

# 3. The setup window connects to a fake Mirakurun and opens the player (setup window 540x420).
MARIN_STATE_DIR=$(mktemp -d -t marin-state); export MARIN_STATE_DIR
start_fake "$addr" fixtures/sample.ts
log="$out/setup-connect.log"
"$bin" > "$log" 2>&1 & app_pid=$!
wait_for "$log" "setup: open" 10; sleep 1
capture 540 "$out/setup.png"
pointer 420 click 270 182; sleep 0.3
type_text "http://$addr"; sleep 0.5
capture 540 "$out/setup-typed.png"
pointer 420 click 453 389
if wait_for "$log" "frame: first shown" 15; then
  sleep 1; capture 1120 "$out/setup-player.png"
  echo "setup: $(grep -E '^setup: connected' "$log") then $(grep -E '^frame: first shown' "$log"); saved $(settings_json | grep '"mirakurun"' | tr -d ' ')"
  settings_json | grep -q "\"mirakurun\": \"http://$addr\"" || fail "the setup window did not save the URL"
else
  fail "the setup window did not open the player"
fi
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

# 4a. A saved Mirakurun that does not answer opens the setup window with the error.
MARIN_STATE_DIR=$(mktemp -d -t marin-state); export MARIN_STATE_DIR
printf '{"mirakurun":"%s"}' "$dead" > "$MARIN_STATE_DIR/settings.json"
log="$out/setup-error.log"
"$bin" > "$log" 2>&1 & app_pid=$!
wait_for "$log" "setup: open" 15; sleep 1
capture 540 "$out/setup-error.png"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

# 4b. Every settings page.
MARIN_STATE_DIR=$(mktemp -d -t marin-state); export MARIN_STATE_DIR
for page in appearance connection playback capture filename keyboard plugins; do
  log="$out/settings-$page.log"
  "$bin" --settings "$page" fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
  wait_for "$log" "settings: open" 10; sleep 2
  capture 880 "$out/settings-$page.png"
  kill "$app_pid"; wait "$app_pid" 2>/dev/null || true
done
echo "screenshots: $out/settings-*.png $out/setup*.png"
exit $status
