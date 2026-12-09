#!/usr/bin/env bash
# The library window of marin-shell (Native Shell), on a temp library of generated fixtures:
#   1. the L key (OpenLibrary) opens it and Escape closes it,
#   2. the player's ライブラリ button opens it on local recordings (series folders, 300 files in
#      one series) and a fake EPGStation's; thumbnails decode only for rows on screen, also after
#      scrolling the long list,
#   3. typing in the search field filters it; 再生 on a local recording opens it in the player,
#      whose meter lines then show frames,
#   4. the EPGStation filter lists the remote recordings only; 再生 plays one over HTTP,
#   5. the キャプチャ tab shows the captures; a card opens the preview, Escape closes it.
# Screenshots of each step.
# Usage: scripts/check-shell-library.sh [out_dir]   (default target/shell-evidence)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence}"
epg=127.0.0.1:40790
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
cargo build -q --release -p marin-shell
. scripts/drive.sh
K_L=37
# A name of its own, so other marin-shell windows on the machine are never captured or clicked.
bin=target/tools/marin-shell-library
cp target/release/marin-shell "$bin"
name=$(basename "$bin")
# The library window (1120x700) by its size; the player is as wide.
capture() { screencapture -x -o -l "$("$winid_bin" "$name" | awk '$5==1 && $3==1120 && $4==700 {print $1; exit}')" "$1"; }
pointer() { "$mouse_bin" "$name" "$@"; }
# The library window is 1120x700, the player 1120x630.
lib() { pointer 700 "$@"; }
# shown_after <log> <line>: meter lines with frames after the first log line matching <line>.
shown_after() { awk -v p="$2" 'index($0, p) {on=1} on && /^t=/ {for (i=1;i<=NF;i++) if ($i ~ /^shown=/) {split($i,kv,"="); if (kv[2]>0) n++}} END {print n+0}' "$1"; }

app_pid=
cleanup() { kill $app_pid ${epg_pid:-} 2>/dev/null || true; rm -rf "${library:-}"; }
trap cleanup EXIT
status=0
fail() { echo "FAIL: $*" >&2; status=1; }

# The temp library: recordings in series folders (clones of the fixture, no extra disk), one
# series of 300, a recording without a series folder, and captures (frames of the fixture).
library=$(mktemp -d -t marin-library)
rec="$library/rec"; cap="$library/cap"
mkdir -p "$rec/アニメA" "$rec/ドラマB" "$rec/大量シリーズ" "$cap/アニメA" "$cap/未分類"
for i in 1 2 3; do cp -c fixtures/sample.ts "$rec/アニメA/2025-12-0${i} 2300 アニメA #${i}.ts"; done
for i in 1 2; do cp -c fixtures/sample.ts "$rec/ドラマB/2025-11-1${i} 2100 ドラマB 第${i}話.ts"; done
for i in $(seq -w 1 300); do cp -c fixtures/sample.ts "$rec/大量シリーズ/2025-10-01 0000 大量シリーズ #${i}.ts"; done
cp -c fixtures/sample.ts "$rec/2025-12-05 1900 ニュース7.ts"
ffmpeg -hide_banner -loglevel error -i fixtures/sample.ts -vf "fps=1,scale=960:540" -frames:v 6 "$cap/アニメA/アニメA_%02d.png"
ffmpeg -hide_banner -loglevel error -i fixtures/sample.ts -ss 4 -vf "scale=640:480" -frames:v 2 "$cap/未分類/frame_%02d.png"
ffmpeg -hide_banner -loglevel error -i fixtures/sample.ts -ss 2 -vf "scale=320:180" -frames:v 1 "$library/thumb.jpg"
python3 scripts/tools/fake-epgstation.py "$epg" fixtures/sample.ts "$library/thumb.jpg" 4 > "$out/library-epgstation.log" 2>&1 & epg_pid=$!
for _ in $(seq 50); do curl -sf "http://$epg/api/recorded" > /dev/null && break; sleep 0.1; done
printf '{"record_dir":"%s","capture_dir":"%s","epgstation_url":"http://%s"}' "$rec" "$cap" "$epg" > "$MARIN_STATE_DIR/settings.json"

# 1. The L key opens the library, Escape closes it.
log="$out/library-keys.log"
"$bin" fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "first shown" 10; sleep 0.5
pointer 630 move 560 300
press "$app_pid" $K_L "$log" "library: open" && echo "keys: L opened the library" || fail "L opened nothing"
sleep 1
press "$app_pid" $K_ESCAPE "$log" "library: closed" && echo "keys: Escape closed it" || fail "Escape did not close the library"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

# 2. The ライブラリ button (bottom bar, shown while the pointer moves).
log="$out/library.log"
"$bin" fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "first shown" 10; sleep 1
pointer 630 move 560 400; sleep 0.3; pointer 630 move 560 600; sleep 0.8
pointer 630 click 871 600
wait_for "$log" "library: open" 5 && echo "open: the ライブラリ button opened the library" || fail "the ライブラリ button opened nothing"
wait_for "$log" "library: local recordings=306" 10 || fail "the local recordings were not all found"
wait_for "$log" "library: EPGStation recordings=4" 10 || fail "the EPGStation recordings were not listed"
wait_for_count "$log" "library: thumb ok=true" 5 15 || fail "no thumbnails"
sleep 2
capture "$out/library-recordings.png"
first=$(grep -c "library: thumb ok" "$log" || true)
lib move 690 400
for _ in $(seq 12); do lib scroll 690 400 -1500; sleep 0.15; done
sleep 3
capture "$out/library-scrolled.png"
after=$(grep -c "library: thumb ok" "$log" || true)
echo "thumbs: $first decoded for the rows on screen at open, $after after scrolling 18000 pt (about 190 rows) down a list of 310"
[ "$first" -le 24 ] && [ "$after" -lt 310 ] || fail "thumbnails decoded for rows never on screen ($first, $after)"

# 3. Search, then play a local recording.
lib click 828 22; sleep 0.3
type_text "ドラマ"; sleep 1
wait_for "$log" 'query="ドラマ" series=None groups=1 items=2' 5 && echo "filter: ドラマ lists 2 recordings in 1 series" || fail "the search did not filter"
sleep 1; capture "$out/library-filtered.png"
lib click 1020 140
wait_for "$log" "library: play Local ドラマB" 5 || fail "再生 did not play"
wait_for "$log" "open: file .*ドラマB" 5 || fail "the player did not open the file"
sleep 3
n=$(shown_after "$log" "open: file")
echo "play: $(grep -m1 'library: play' "$log"); $n meter lines with frames after $(grep -m1 'open: file .*ドラマB' "$log" | sed 's|/.*/||')"
[ "$n" -ge 1 ] || fail "the player showed no frames of the recording"

# 4. Remote recordings only, then play one. 再生 raised the player; L raises the library again.
press "$app_pid" $K_L "$log" "key: OpenLibrary"; sleep 0.5
lib click 828 22; sleep 0.2
for _ in 1 2 3 4; do osascript -e 'tell application "System Events" to key code 51' > /dev/null; done; sleep 0.5
lib click 909 76
wait_for "$log" "library: source filter EpgStation" 5 || fail "the EPGStation filter did not apply"
wait_for "$log" 'query="" series=None groups=1 items=4' 5 || fail "the EPGStation filter did not list 4 recordings"
sleep 2; capture "$out/library-remote.png"
lib click 1062 140
wait_for "$log" "library: play EpgStation" 5 || fail "再生 did not play the remote recording"
wait_for "$log" "open: recorded 4 http://$epg/api/videos/4" 5 || fail "the player did not open the remote recording"
sleep 4
n=$(shown_after "$log" "open: recorded")
echo "remote: $(grep -m1 'library: play EpgStation' "$log"); $n meter lines with frames after $(grep -m1 'open: recorded' "$log")"
[ "$n" -ge 1 ] || fail "the player showed no frames of the remote recording"

# 5. Captures and their preview.
press "$app_pid" $K_L "$log" "key: OpenLibrary"; sleep 0.5
lib click 215 22
wait_for "$log" "library: tab Captures" 5 || fail "the キャプチャ tab did not open"
sleep 2; capture "$out/library-captures.png"
lib click 390 180
wait_for "$log" "library: preview" 5 && echo "preview: $(grep -m1 'library: preview' "$log" | sed 's|/.*/||')" || fail "a card opened no preview"
sleep 1.5; capture "$out/library-preview.png"
before=$(grep -c "library: closed" "$log" || true)
key "$app_pid" $K_ESCAPE; sleep 0.5
[ "$(grep -c "library: closed" "$log" || true)" = "$before" ] && echo "preview: Escape closed the preview, not the window" || fail "Escape closed the window under the preview"
kill "$app_pid"; wait "$app_pid" 2>/dev/null || true

echo "screenshots: $out/library-*.png"
exit $status
