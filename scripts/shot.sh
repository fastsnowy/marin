#!/usr/bin/env bash
# Launches a marin binary, waits, captures only its on-screen window, then quits it.
# Usage: scripts/shot.sh <out.png> [wait_secs] -- <command...>
set -euo pipefail
out="$1"; wait="${2:-4}"; shift 2; [ "${1:-}" = "--" ] && shift
bin="target/tools/winid"
if [ ! -x "$bin" ] || [ scripts/tools/winid.swift -nt "$bin" ]; then
  mkdir -p target/tools && swiftc -O scripts/tools/winid.swift -o "$bin"
fi
"$@" & pid=$!
sleep "$wait"
name="$(basename "$1")"
id="$("$bin" "$name" | awk '$5==1 && $3>100 {print $1; exit}')"
if [ -z "$id" ]; then kill "$pid" 2>/dev/null; echo "no on-screen window for $name" >&2; exit 1; fi
screencapture -x -o -l "$id" "$out"
kill "$pid" 2>/dev/null || true
echo "$out"
