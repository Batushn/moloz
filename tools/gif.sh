#!/usr/bin/env bash
# Records a GIF of a Moloz program headless: draws every frame (--live), saves every
# STEP-th frame from START to END, and encodes them with ffmpeg (palette per GIF).
#
#   tools/gif.sh OUT.gif START END STEP WIDTH -- PROGRAM [ARGS...]
#
# PROGRAM gets --shot, --live, --frames and the snap commands added; give it any --do
# commands of your own (camera paths, weather, blasts). STEP 2 at the engine's 60 Hz = 30 fps.
# Example (the forest example's island from above, a slow pan):
#   tools/gif.sh docs/media/x.gif 60 240 3 640 -- ./target/release/examples/forest \
#     --size 1280x720 --do "0: overview"
set -euo pipefail
out=$1 start=$2 end=$3 step=$4 width=$5
shift 5
[ "$1" = "--" ] && shift
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
snaps=()
for ((f = start; f <= end; f += step)); do
  snaps+=(--do "$f: snap $tmp/f_$(printf %05d "$f").png")
done
"$@" --shot "$tmp/last.png" --live --frames $((end + 1)) "${snaps[@]}" > "$tmp/log.txt" 2>&1 || { cat "$tmp/log.txt"; exit 1; }
fps=$((60 / step))
ffmpeg -loglevel error -y -framerate "$fps" -pattern_type glob -i "$tmp/f_*.png" \
  -vf "scale=$width:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=${COLORS:-128}:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle" \
  -loop 0 "$out"
echo "$out: $(ls "$tmp"/f_*.png | wc -l) frames, $(du -h "$out" | cut -f1)"
