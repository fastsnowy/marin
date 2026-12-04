#!/usr/bin/env bash
# Generates a broadcast-like test stream: MPEG-2 1440x1080 interlaced (TFF) 29.97fps + AAC stereo in MPEG-TS.
# testsrc burns a frame counter into each picture, so a captured frame can be matched to its index.
set -euo pipefail
out="${1:-fixtures/sample.ts}"
secs="${2:-10}"
mkdir -p "$(dirname "$out")"
ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc=size=1440x1080:rate=30000/1001,format=yuv420p" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000" \
  -t "$secs" \
  -vf "setfield=tff" \
  -c:v mpeg2video -flags +ilme+ildct -b:v 15M -maxrate 17M -bufsize 8M -g 15 -aspect 16:9 \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv \
  -c:a aac -b:a 192k -ac 2 \
  -f mpegts -mpegts_service_id 23608 -mpegts_original_network_id 32391 -mpegts_transport_stream_id 32391 \
  -metadata service_provider="TEST" -metadata service_name="TEST MX1" \
  "$out"
echo "$out"
