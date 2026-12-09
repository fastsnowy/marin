# Helpers for driving the marin window from check scripts. Source it; do not run it.
# Keys go through System Events, so the terminal running the script needs Accessibility access.

# marin remembers the last service per server; every check starts from an empty memory, so the
# first service plays.
MARIN_STATE_DIR=$(mktemp -d -t marin-state); export MARIN_STATE_DIR

# Window owner name matches the running binary's basename (marin-shell now, marin after F2).
MARIN_BIN_NAME="${MARIN_BIN_NAME:-$(basename "${bin:-marin-shell}")}"

winid_bin=target/tools/winid
if [ ! -x "$winid_bin" ] || [ scripts/tools/winid.swift -nt "$winid_bin" ]; then
  mkdir -p target/tools && swiftc -O scripts/tools/winid.swift -o "$winid_bin"
fi

mouse_bin=target/tools/mouse
if [ ! -x "$mouse_bin" ] || [ scripts/tools/mouse.swift -nt "$mouse_bin" ]; then
  mkdir -p target/tools && swiftc -O scripts/tools/mouse.swift -o "$mouse_bin"
fi

# click <content_h> <x> <y>: clicks the marin window at a point of its content area. The app logs
# its content height (viewport=WxH), which tells the tool how tall the title bar is.
click() { "$mouse_bin" "$MARIN_BIN_NAME" "$1" click "$2" "$3"; }
# wheel <content_h> <x> <y> <dy> [dx]: scrolls there by pixels; negative dy scrolls down.
wheel() { "$mouse_bin" "$MARIN_BIN_NAME" "$1" scroll "$2" "$3" "$4" "${5:-0}"; }
# type_text <text>: types into the frontmost window as one Unicode key event, as an IME commit does.
type_text() { "$mouse_bin" type "$1"; }

# Starts a fake Mirakurun on $1 (host:port) serving $2, and waits until it answers.
start_fake() {
  target/release/fake-mirakurun --listen "$1" --ts "$2" > "${3:-/dev/null}" 2>&1 &
  fake_pid=$!
  for _ in $(seq 50); do curl -sf "http://$1/api/services" > /dev/null && return 0; sleep 0.1; done
  echo "fake-mirakurun did not start on $1" >&2; return 1
}

# The on-screen window id of the running marin.
window_id() {
  "$winid_bin" "$MARIN_BIN_NAME" | awk '$5==1 && $3>100 {print $1; exit}'
}

# shot <out.png>: captures the marin window only.
shot() {
  local id; id="$(window_id)"
  [ -n "$id" ] || { echo "no on-screen marin window" >&2; return 1; }
  screencapture -x -o -l "$id" "$1"
}

# key <pid> <System Events key code>: brings the process forward and presses the key.
key() {
  osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $1) to true" \
    -e "delay 0.2" -e "tell application \"System Events\" to key code $2" > /dev/null
}

# press <pid> <key code> <log> <pattern>: presses until one more log line matches the pattern,
# up to 3 tries. Another app taking focus can swallow a key, so every press is confirmed.
press() {
  local before; before=$(grep -c "$4" "$3" || true)
  for _ in 1 2 3; do
    key "$1" "$2"
    for _ in $(seq 30); do [ "$(grep -c "$4" "$3" || true)" -gt "$before" ] && return 0; sleep 0.1; done
  done
  echo "key code $2 got no '$4' in $3" >&2; return 1
}

# Key codes.
K_A=0; K_G=5; K_R=15; K_SLASH=44; K_TAB=48; K_HOME=115; K_C=8; K_SPACE=49; K_RETURN=36; K_ESCAPE=53; K_LEFT=123; K_RIGHT=124; K_DOWN=125; K_UP=126; K_PAGEUP=116; K_PAGEDOWN=121

# wait_for <file> <pattern> [secs]: waits until a line in file matches.
wait_for() {
  for _ in $(seq $((${3:-10} * 10))); do grep -q "$2" "$1" 2>/dev/null && return 0; sleep 0.1; done
  echo "timed out waiting for '$2' in $1" >&2; return 1
}

# wait_for_count <file> <pattern> <n> [secs]: waits until n lines in file match.
wait_for_count() {
  for _ in $(seq $((${4:-10} * 10))); do [ "$(grep -c "$2" "$1" 2>/dev/null || true)" -ge "$3" ] && return 0; sleep 0.1; done
  echo "timed out waiting for $3 x '$2' in $1" >&2; return 1
}
