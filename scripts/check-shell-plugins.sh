#!/usr/bin/env bash
# TSX plugins in marin-shell (Native Shell), driven through its UI. Each step is proven by a log
# line of the shell:
#   1. developer mode turned on with its switch on the プラグイン page,
#   2. plugins-next/hello installed from its built folder (--install-plugin) and enabled with its
#      switch; it starts and registers its command,
#   3. two settings changed in the schema-rendered form (あいさつ, 左上を反転する); the plugin
#      receives each (its `settings` listener sets its filters again),
#   4. the panel opened in the player's drawer (button in the bottom bar), with the overlay over
#      the playing video,
#   5. its command run by its shortcut (⌘⇧H): the notice carries the new greeting,
#   6. hello disabled with its switch: its engine stops and its overlay closes,
#   7. plugins-next/delogo installed and enabled, its .lgd set in the form: the delogo filter goes
#      on in the video path,
#   8. a self-signed package (hello.nshpkg) opens the trust prompt; accepting installs it, and it
#      verifies and loads again on the next start.
# Usage: scripts/check-shell-plugins.sh [out_dir]   (default target/shell-evidence/plugins)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence/plugins}"
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
[ -f fixtures/logo.ts ] || scripts/make-logo-fixture.sh fixtures/logo.ts
cargo build -q --release -p marin-shell
built=target/plugins-next
for p in hello delogo; do cargo run -q -p marin-plugins --bin marin-plugin-next -- build "plugins-next/$p" "$built/$p" > /dev/null; done
cargo run -q -p marin-plugins --example self_signed -- "$built/hello" "$built/hello.nshpkg" > /dev/null
. scripts/drive.sh
# A name of its own, so other marin-shell windows on the machine are never captured or clicked.
bin=target/tools/marin-shell-plugins
cp target/release/marin-shell "$bin"
name=$(basename "$bin")
window_of() { "$winid_bin" "$name" | awk -v w="$1" '$5==1 && $3==w {print $1; exit}'; }
capture() { screencapture -x -o -l "$(window_of "$1")" "$2"; }
pointer() { "$mouse_bin" "$name" "$@"; }
front() { osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $app_pid) to true" > /dev/null; sleep 0.3; }
keys() {
  local using=""; [ -n "${2:-}" ] && using=" using {$2}"
  osascript -e "tell application \"System Events\" to key code $1$using" > /dev/null
}
# The settings window is 880x620; the page scrolls, so every click starts from its top.
settings_click() { pointer 620 scroll 650 300 2000; sleep 0.3; pointer 620 click "$1" "$2"; }

app_pid=
cleanup() { kill $app_pid 2>/dev/null || true; }
trap cleanup EXIT
status=0
fail() { echo "FAIL: $*" >&2; status=1; }
step() { if wait_for "$1" "$2" "${3:-10}"; then echo "ok: $(grep -m1 "$2" "$1")"; else fail "$2"; fi; }
stop() { kill "$app_pid"; wait "$app_pid" 2>/dev/null || true; }

# 1. Developer mode.
log="$out/plugins-dev-mode.log"
"$bin" --settings plugins fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "settings: open Plugins" 10; sleep 2; front
settings_click 831 255
step "$log" "plugins: dev mode on"
stop

# 2-3. Install hello from its folder, enable it, change its settings.
log="$out/plugins-install.log"
"$bin" --install-plugin "$built/hello" --settings plugins fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
step "$log" "plugins: installed dev.marin.hello from"
wait_for "$log" "settings: open Plugins" 10; sleep 2; front
settings_click 727 369
step "$log" "plugins: started dev.marin.hello"
step "$log" 'plugins: commands of dev.marin.hello: \["hello.greet"\]'
sleep 1
settings_click 702 527; sleep 0.3
type_text "やあ"; sleep 0.3; keys 36
step "$log" 'plugins: setting dev.marin.hello greeting="こんにちはやあ"'
settings_click 816 573
step "$log" "plugins: setting dev.marin.hello invert_logo=true"
step "$log" 'plugins: filters of dev.marin.hello: \["invert"\]'
sleep 1; capture 880 "$out/settings-plugins-form.png"
stop

# 4-5. The panel in the drawer, the overlay over the video, the command by its shortcut.
log="$out/plugins-player.log"
"$bin" fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "frame: first shown" 10
step "$log" "plugins: overlay dev.marin.hello title over the video"
sleep 1; capture 1120 "$out/player-overlay.png"
front
pointer 630 move 560 400; sleep 0.3; pointer 630 move 900 600; sleep 0.8
pointer 630 click 943 600
step "$log" "plugins: opened dev.marin.hello panel main"
sleep 1.5; capture 1120 "$out/player-drawer.png"
front; keys 4 "command down, shift down"
step "$log" "key: plugin dev.marin.hello/hello.greet"
step "$log" "plugins: notify dev.marin.hello Info: こんにちはやあ"
stop

# 6. Disable hello.
log="$out/plugins-disable.log"
"$bin" --settings plugins fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "plugins: overlay dev.marin.hello" 10; sleep 2; front
settings_click 727 369
step "$log" "plugins: disabled dev.marin.hello"
step "$log" "plugins: closed dev.marin.hello Overlay"
stop

# 7. The delogo sample turns its filter on in the video path.
log="$out/plugins-delogo.log"
"$bin" --install-plugin "$built/delogo" --settings plugins fixtures/logo.ts > "$log" 2>&1 & app_pid=$!
step "$log" "plugins: installed dev.marin.delogo-sample"
wait_for "$log" "settings: open Plugins" 10; sleep 2; front
# hello sorts after the sample, so the sample's card is the first.
settings_click 727 369
step "$log" "plugins: started dev.marin.delogo-sample"
sleep 1
settings_click 654 504; sleep 0.3
type_text "plugins-next/delogo/test-logo.lgd"; sleep 0.3; keys 36
step "$log" 'plugins: filters of dev.marin.delogo-sample: \["delogo"\]'
step "$log" "filters: set dev.marin.delogo-sample active=\[dev.marin.delogo-sample/delogo\] errors=\[\]"
sleep 1; capture 880 "$out/settings-plugins-filter.png"
stop

# 8. A self-signed package: the trust prompt, accepted; loaded again after a restart.
MARIN_STATE_DIR=$(mktemp -d -t marin-state); export MARIN_STATE_DIR
log="$out/plugins-trust.log"
"$bin" --install-plugin "$built/hello.nshpkg" fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
step "$log" "settings: plugin trust prompt dev.marin.hello"
sleep 2; capture 880 "$out/settings-plugins-trust.png"
front
pointer 620 click 357 401
step "$log" "plugins: installed dev.marin.hello from"
stop
"$bin" fixtures/sample.ts >> "$log" 2>&1 & app_pid=$!
step "$log" "plugins: loaded dev.marin.hello 0.2.0 dev=false"
stop

# Logs are committed as evidence: no local paths.
for f in "$out"/*.log; do sed -i '' -e "s|$PWD/||g" -e "s|${TMPDIR%/}|\$TMPDIR|g" -e "s|$HOME|~|g" "$f"; done
echo "screenshots: $out/*.png"
exit $status
