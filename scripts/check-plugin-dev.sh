#!/usr/bin/env bash
# `marin-plugin dev` against a running marin. Each step is proven by a log line:
#   1. with developer mode on, `marin-plugin dev` builds a copy of plugins/hello into the
#      developer folders and marin loads it: its engine starts and its overlay shows,
#   2. its panel opened in the player's drawer,
#   3. a saved change to main.ts: the CLI rebuilds, marin loads the plugin again, its engine runs
#      the new code, and its overlay and the open panel open again,
#   4. a change that does not build: the CLI reports it and marin keeps the last good build.
# Usage: scripts/check-plugin-dev.sh [out_dir]   (default target/shell-evidence/plugin-dev)
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-target/shell-evidence/plugin-dev}"
mkdir -p "$out"
[ -f fixtures/sample.ts ] || scripts/make-fixture.sh fixtures/sample.ts
cargo build -q --release -p marin-shell
cargo build -q -p marin-plugins --bin marin-plugin
. scripts/drive.sh
bin=target/tools/marin-plugin-dev
cp target/release/marin "$bin"
name=$(basename "$bin")
pointer() { "$mouse_bin" "$name" "$@"; }

src="$MARIN_STATE_DIR/src/hello"
mkdir -p "$(dirname "$src")" "$MARIN_STATE_DIR/plugins"
cp -R plugins/hello "$src"
echo '{ "enabled": ["dev.marin.hello"], "devMode": true }' > "$MARIN_STATE_DIR/plugins/host.json"

app_pid=
dev_pid=
cleanup() { kill $app_pid $dev_pid 2>/dev/null || true; }
trap cleanup EXIT
status=0
fail() { echo "FAIL: $*" >&2; status=1; }
count() { grep -c "$2" "$1" 2>/dev/null || true; }
# step_n <log> <pattern> <n>: waits until the pattern shows n times.
step_n() {
  for _ in $(seq 150); do [ "$(count "$1" "$2")" -ge "$3" ] && { echo "ok ($3): $2"; return; }; sleep 0.1; done
  fail "$2 (x$3)"
}

log="$out/marin.log"
cli="$out/cli.log"
"$bin" fixtures/sample.ts > "$log" 2>&1 & app_pid=$!
wait_for "$log" "frame: first shown" 10
target/debug/marin-plugin dev "$src" > "$cli" 2>&1 & dev_pid=$!

# 1. Loaded from the first build.
step_n "$cli" "built dev.marin.hello" 1
step_n "$log" "plugins: dev.marin.hello changed on disk" 1
step_n "$log" "plugins: started dev.marin.hello" 1
step_n "$log" "plugins: overlay dev.marin.hello title over the video" 1

# 2. The panel in the drawer.
sleep 1
osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $app_pid) to true" > /dev/null; sleep 0.3
pointer 630 move 560 400; sleep 0.3; pointer 630 move 900 600; sleep 0.8
pointer 630 click 943 600
step_n "$log" "plugins: opened dev.marin.hello panel main" 1

# 3. A saved change reloads the engine, the overlay and the panel.
sleep 1
echo 'Marin.notify("rebuilt");' >> "$src/main.ts"
step_n "$cli" "built dev.marin.hello" 2
step_n "$log" "plugins: dev.marin.hello changed on disk" 2
step_n "$log" "plugins: started dev.marin.hello" 2
step_n "$log" "plugins: notify dev.marin.hello Info: rebuilt" 1
step_n "$log" "plugins: overlay dev.marin.hello title over the video" 2
step_n "$log" "plugins: opened dev.marin.hello panel main" 2

# 4. A broken change keeps the last good build.
sleep 1
echo 'const = ;' >> "$src/main.ts"
step_n "$cli" "build failed" 1
sleep 1.5
[ "$(count "$log" "changed on disk")" -eq 2 ] && echo "ok: marin kept the last good build" || fail "marin reloaded a failed build"

kill "$dev_pid" "$app_pid"; wait 2>/dev/null || true
exit $status
