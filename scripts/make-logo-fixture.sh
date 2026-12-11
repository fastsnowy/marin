#!/usr/bin/env bash
# Generates fixtures/logo.ts: scripts/make-fixture.sh's stream with a synthetic broadcaster logo
# burned in at 55 % opacity, fixtures/logo.lgd describing that logo, and
# fixtures/logo-filters.json, which turns delogo on with it (`marin --filters`).
# Usage: scripts/make-logo-fixture.sh [out.ts] [secs]
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:-fixtures/logo.ts}"
secs="${2:-10}"
lgd="$(dirname "$out")/logo.lgd"
png="$(dirname "$out")/logo.png"
mkdir -p "$(dirname "$out")"
python3 scripts/tools/make-test-logo.py "$lgd" --x 820 --y 60 --width 200 --height 80 --png "$png"
ffmpeg -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc=size=1440x1080:rate=30000/1001,format=yuv420p" \
  -i "$png" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000" \
  -t "$secs" \
  -filter_complex "[0:v][1:v]overlay=x=820:y=60:format=yuv420,setfield=tff[v]" -map "[v]" -map 2:a \
  -c:v mpeg2video -flags +ilme+ildct -b:v 15M -maxrate 17M -bufsize 8M -g 15 -aspect 16:9 \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv \
  -c:a aac -b:a 192k -ac 2 \
  -f mpegts -mpegts_service_id 23608 -mpegts_original_network_id 32391 -mpegts_transport_stream_id 32391 \
  -metadata service_provider="TEST" -metadata service_name="TEST MX1" \
  "$out"
printf '[{ "name": "delogo", "params": { "lgd": "%s" } }]\n' "$(cd "$(dirname "$lgd")" && pwd)/$(basename "$lgd")" > "$(dirname "$out")/logo-filters.json"
echo "$out"
