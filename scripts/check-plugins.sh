#!/usr/bin/env bash
# TSX plugins in marin, driven through its UI. Each step is proven by a log
# line of the shell:
#   1. developer mode turned on with its switch on the プラグイン page,
#   2. plugins/hello installed from its built folder (--install-plugin) and enabled with its
#      switch; it starts and registers its command,
#   3. two settings changed in the schema-rendered form (あいさつ, 左上を反転する); the plugin
#      receives each (its `settings` listener sets its filters again),
#   4. the panel opened in the player's drawer (button in the bottom bar), with the overlay over
#      the playing video,
#   5. its command run by its shortcut (⌘⇧H): the notice carries the new greeting,
#   6. hello disabled with its switch: its engine stops and its overlay closes,
#   7. plugins/delogo installed and enabled, its .lgd set in the form: the delogo filter goes
#      on in the video path,
#   8. hello published as a GitHub release (a stand-in for the API serves it): --install-plugin
#      o/hello opens its prompt and インストール installs it; a newer release shows 更新 on its
#      card, and pressing it installs the new version.
# Usage: scripts/check-plugins.sh [out_dir]   (default target/shell-evidence/plugins)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence/plugins}"
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
[ -f fixtures/logo.ts ] || scripts/make-logo-fixture.sh fixtures/logo.ts
cargo build -q --release -p marin-shell
built=target/plugins
for p in hello delogo; do cargo run -q -p marin-plugins --bin marin-plugin -- build "plugins/$p" "$built/$p" > /dev/null; done
. scripts/drive.sh
# A name of its own, so other marin windows on the machine are never captured or clicked.
bin=target/tools/marin-plugins
cp target/release/marin "$bin"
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
type_text "plugins/delogo/test-logo.lgd"; sleep 0.3; keys 36
step "$log" 'plugins: filters of dev.marin.delogo-sample: \["delogo"\]'
step "$log" "filters: set dev.marin.delogo-sample active=\[dev.marin.delogo-sample/delogo\] errors=\[\]"
sleep 1; capture 880 "$out/settings-plugins-filter.png"
stop

# 8. A GitHub release: installed from its prompt, then updated to a newer release.
MARIN_STATE_DIR=$(mktemp -d -t marin-state); export MARIN_STATE_DIR
srv=$(mktemp -d -t marin-github)
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$srv" > /dev/null 2>&1 & srv_pid=$!
trap 'cleanup; kill $srv_pid 2>/dev/null || true' EXIT
export MARIN_GITHUB_API="http://127.0.0.1:$port"
# release <tag> <version>: publishes hello at <version> as the latest release of o/hello.
release() {
  mkdir -p "$srv/repos/o/hello/releases" "$srv/dl/$1"
  cp "$built/hello/"*.js "$srv/dl/$1/"
  python3 - "$built/hello/plugin.json" "$srv" "$1" "$2" "$MARIN_GITHUB_API" <<'PY'
import json, os, sys
src, srv, tag, version, api = sys.argv[1:]
manifest = json.load(open(src)); manifest["version"] = version
json.dump(manifest, open(f"{srv}/dl/{tag}/plugin.json", "w"))
assets = [{"name": n, "browser_download_url": f"{api}/dl/{tag}/{n}"} for n in sorted(os.listdir(f"{srv}/dl/{tag}"))]
json.dump({"tag_name": tag, "assets": assets}, open(f"{srv}/repos/o/hello/releases/latest", "w"))
PY
}
release v0.2.0 0.2.0
log="$out/plugins-github.log"
"$bin" --install-plugin o/hello fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
step "$log" "plugins: preview dev.marin.hello 0.2.0 from o/hello"
wait_for "$log" "settings: open Plugins" 10; sleep 2; front
capture 880 "$out/settings-plugins-github.png"
settings_click 333 382
step "$log" "plugins: installed dev.marin.hello 0.2.0 from o/hello v0.2.0"
stop
release v0.3.0 0.3.0
"$bin" --settings plugins fixtures/sample.ts >> "$log" 2>&1 & app_pid=$!
step "$log" "plugins: update dev.marin.hello 0.2.0 -> 0.3.0"
wait_for "$log" "settings: open Plugins" 10; sleep 2; front
capture 880 "$out/settings-plugins-update.png"
settings_click 638 419
step "$log" "plugins: installed dev.marin.hello 0.3.0 from o/hello v0.3.0"
stop

# Logs are committed as evidence: no local paths.
for f in "$out"/*.log; do sed -i '' -e "s|$PWD/||g" -e "s|${TMPDIR%/}|\$TMPDIR|g" -e "s|$HOME|~|g" "$f"; done
echo "screenshots: $out/*.png"
exit $status
