#!/usr/bin/env bash
# Generates a multi-track test stream for track switching and captions, in one program:
#   video 1 (PID 0x100, tag 0x00): testsrc 1440x1080 interlaced (TFF) MPEG-2, 16:9
#   video 2 (PID 0x101, tag 0x01): smptebars 720x480 interlaced (TFF) MPEG-2, 4:3
#   audio 1 (PID 0x102, tag 0x10): AAC stereo 440 Hz
#   audio 2 (PID 0x103, tag 0x11): AAC stereo 880 Hz
#   captions (PID 0x130, tag 0x30): ARIB jpn and eng from the inject_captions example
# Also writes a variant, tracks_late.ts next to OUT, whose audio 2 joins the PMT after 4 s.
set -euo pipefail
out="${1:-fixtures/tracks.ts}"
secs="${2:-10}"
late="$(dirname "$out")/tracks_late.ts"
mkdir -p "$(dirname "$out")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
plain="$tmp/plain.ts"
ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc=size=1440x1080:rate=30000/1001,format=yuv420p" \
  -f lavfi -i "smptebars=size=720x480:rate=30000/1001,format=yuv420p" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000" \
  -f lavfi -i "sine=frequency=880:sample_rate=48000" \
  -t "$secs" \
  -map 0:v -map 1:v -map 2:a -map 3:a \
  -filter:v "setfield=tff" \
  -c:v mpeg2video -flags +ilme+ildct -g 15 \
  -b:v:0 15M -maxrate:v:0 17M -bufsize:v:0 8M -aspect:v:0 16:9 \
  -b:v:1 4M -maxrate:v:1 6M -bufsize:v:1 2M -aspect:v:1 4:3 \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv \
  -c:a aac -b:a 192k -ac 2 \
  -f mpegts -mpegts_start_pid 0x100 \
  -mpegts_service_id 23608 -mpegts_original_network_id 32391 -mpegts_transport_stream_id 32391 \
  -metadata service_provider="TEST" -metadata service_name="TEST MX1" \
  "$plain"
cargo run -q -p marin-caption --example inject_captions -- "$plain" "$out"
cargo run -q -p marin-caption --example inject_captions -- "$plain" "$late" --late-pid 0x103:4
echo "$out"
echo "$late"
