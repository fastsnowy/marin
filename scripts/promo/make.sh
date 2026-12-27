#!/usr/bin/env bash
# Makes the README's feature video: the fictional programmes marin plays, the recordings of marin
# playing them, and the edit. Each stage reuses what the one before left in the out dir.
#   scenes   programmes as 1080i TS, channel logos, a library of recordings and captures, the BGM
#   record   marin's windows, one take per feature (see record.sh: it moves the pointer for ~2 min)
#   compose  marin-intro-{ja,en}.mp4 (35 s, BGM) and demo{,.en}.webp (silent, for docs/assets/)
# macOS only. Needs Google Chrome (or CHROME=<path>), ffmpeg, node 22 and uv.
# Usage: scripts/promo/make.sh <scenes|record|compose> [out_dir]   (default target/promo)
set -euo pipefail
cd "$(dirname "$0")/../.."
here=scripts/promo
stage="${1:-}"
out="${2:-target/promo}"
bt709=(-colorspace bt709 -color_primaries bt709 -color_trc bt709)
mkdir -p "$out"

# Waits for every pid given and fails if one of them did.
join() { local pid status=0; for pid in "$@"; do wait "$pid" || status=1; done; return "$status"; }

# The 59.94 pictures per second become the fields of 29.97 interlaced frames, as in a broadcast.
programme() {
  node "$here/render.mjs" programmes "$out" "$1" |
    ffmpeg -v error -y -f image2pipe -c:v mjpeg -framerate 60000/1001 -i - -f lavfi -i anullsrc=r=48000:cl=stereo -shortest \
      -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv422p,tinterlace=interleave_top,scale=1440:1080:interl=1,format=yuv420p,setfield=tff" \
      -c:v mpeg2video -flags +ilme+ildct -b:v 15M -maxrate 17M -bufsize 8M -g 15 -aspect 16:9 "${bt709[@]}" -color_range tv \
      -c:a aac -b:a 128k -f mpegts -mpegts_service_id 1024 -mpegts_original_network_id 32736 -mpegts_transport_stream_id 32736 "$out/ts/$1.ts"
}

recording() { mkdir -p "$out/lib/rec/$1"; cp -c "$out/ts/$2.ts" "$out/lib/rec/$1/$3.ts"; }

# capture <series> <show> <frame> <yyyymmdd> <hhmmss>: a capture named and dated as marin saves it.
capture() {
  local file="$out/lib/cap/$1/$1_$4_$5_$3.jpg"
  mkdir -p "$(dirname "$file")"
  node "$here/render.mjs" still "$out" "$2" "$3" > "$file"
  touch -t "$4${5:0:4}.${5:4:2}" "$file"
}

scenes() {
  rm -rf "$out/lib"
  mkdir -p "$out/ts" "$out/logos"
  local show pids=()
  uv run -q "$here/logos.py" "$out/logos" & pids+=($!)
  uv run -q "$here/bgm.py" "$out/bgm.wav" "$out/chime.wav" & pids+=($!)
  for show in marin news harbor; do programme "$show" & pids+=($!); done
  join "${pids[@]}"; pids=()
  for show in kitchen train under; do programme "$show" & pids+=($!); done
  join "${pids[@]}"; pids=()

  recording 灯台守のマリン marin "2026-12-20 2130 灯台守のマリン #7「霧の夜に」"
  recording 灯台守のマリン marin "2026-12-13 2130 灯台守のマリン #6「古い航海日誌」"
  recording 空色ステーション train "2026-12-25 2300 空色ステーション #11"
  recording 空色ステーション train "2026-12-18 2300 空色ステーション #10"
  recording 港町ドキュメント harbor "2026-12-26 2000 港町ドキュメント「朝いちばんの漁船」"
  recording うみねこ食堂 kitchen "2026-12-24 1900 うみねこ食堂「潮風ラーメン」"
  recording 海中散歩 under "2026-12-23 2100 海中散歩「くらげの森」"
  recording 潮騒ニュース news "2026-12-27 1800 潮騒ニュース"

  capture 灯台守のマリン marin 400 20261227 220042 & pids+=($!)
  capture 灯台守のマリン marin 120 20261227 220035 & pids+=($!)
  capture 灯台守のマリン marin 1130 20261227 220028 & pids+=($!)
  capture 灯台守のマリン marin 995 20261227 220021 & pids+=($!)
  capture 灯台守のマリン marin 900 20261227 220014 & pids+=($!)
  capture 灯台守のマリン marin 640 20261227 220007 & pids+=($!)
  join "${pids[@]}"; pids=()
  capture 港町ドキュメント harbor 400 20261226 200035 & pids+=($!)
  capture 港町ドキュメント harbor 150 20261226 200028 & pids+=($!)
  capture 空色ステーション train 330 20261225 230031 & pids+=($!)
  capture 空色ステーション train 200 20261225 230024 & pids+=($!)
  capture うみねこ食堂 kitchen 300 20261224 190007 & pids+=($!)
  capture 海中散歩 under 360 20261223 210021 & pids+=($!)
  capture 海中散歩 under 120 20261223 210014 & pids+=($!)
  join "${pids[@]}"
}

compose() {
  local frames="$out/fr" parts="$out/parts" clip lang from pids=()
  rm -rf "$frames" "$parts"; mkdir -p "$parts"
  for clip in live cap guide lib plugin; do
    mkdir -p "$frames/$clip"
    ffmpeg -v error -i "$out/rec-$clip.mov" -vf fps=60 -q:v 3 "$frames/$clip/%05d.jpg" & pids+=($!)
  done
  join "${pids[@]}"; pids=()
  python3 -I - "$out" <<'PY'
import json, pathlib, sys
out = pathlib.Path(sys.argv[1])
takes = {d.name: {"frames": len(list(d.iterdir()))} for d in (out / "fr").iterdir()}
for line in (out / "marks.txt").read_text().splitlines():
    clip, name, seconds = line.split()
    takes[clip][name] = float(seconds)
(out / "takes.json").write_text(json.dumps(takes, indent=2))
PY
  for lang in ja en; do
    for from in 0 700 1400; do
      node "$here/render.mjs" compose "$out" "full-$lang" "$from" $((from + 700)) > "$parts/full-$lang-$from.mjpeg" & pids+=($!)
    done
    node "$here/render.mjs" compose "$out" "short-$lang" 0 Infinity 3 > "$parts/short-$lang.mjpeg" & pids+=($!)
  done
  join "${pids[@]}"; pids=()
  # The chime peaks 0.42 s in, and the burst is on screen at 17.5 s.
  ffmpeg -v error -y -i "$out/bgm.wav" -i "$out/chime.wav" -filter_complex "[1:a]adelay=17080:all=1,volume=0.5[c];[0:a][c]amix=2:normalize=0:duration=first,loudnorm=I=-16:TP=-1.5,aresample=48000[a]" -map "[a]" "$out/full.wav"
  for lang in ja en; do
    cat "$parts/full-$lang-"{0,700,1400}.mjpeg |
      ffmpeg -v error -y -f mjpeg -framerate 60 -i - -i "$out/full.wav" -c:v libx264 -crf 20 -preset medium \
        -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p" "${bt709[@]}" -c:a aac -b:a 192k -movflags +faststart -t 35 "$out/marin-intro-$lang.mp4" & pids+=($!)
  done
  uv run -q "$here/webp.py" "$parts/short-ja.mjpeg" "$out/demo.webp" 80 & pids+=($!)
  uv run -q "$here/webp.py" "$parts/short-en.mjpeg" "$out/demo.en.webp" 80 & pids+=($!)
  join "${pids[@]}"
  rm -rf "$frames" "$parts"
  ls -l "$out"/marin-intro-*.mp4 "$out"/demo*.webp
}

case "$stage" in
  scenes | compose) "$stage" ;;
  record) "$here/record.sh" "$out" ;;
  *) sed -n '2,/^set /p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 2 ;;
esac
