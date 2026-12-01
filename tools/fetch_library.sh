#!/usr/bin/env bash
# Downloads free (CC0) sound packs into the user sound library and indexes them.
#
#   tools/fetch_library.sh [PACK ...]      default: the Kenney audio packs below
#
# Files go to ${MOLOZ_LIBRARY:-~/.local/share/moloz/library}/kenney/<pack>/ (with the pack's
# License.txt, CC0). They are never committed to the repository.
#
# Bigger libraries: the Sonniss "GDC Game Audio Bundle" (royalty-free, commercial use, no
# attribution; https://sonniss.com/gameaudiogdc) cannot be fetched by a script (Cloudflare).
# Download it in a browser, unzip into ~/.local/share/moloz/library/sonniss/, then run
#   cargo run --release --example sfx -- index ~/.local/share/moloz/library
set -euo pipefail
LIB="${MOLOZ_LIBRARY:-$HOME/.local/share/moloz/library}"
PACKS=("$@")
if [ ${#PACKS[@]} -eq 0 ]; then
  PACKS=(impact-sounds interface-sounds rpg-audio sci-fi-sounds ui-audio digital-audio)
fi
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
UA="Mozilla/5.0 (X11; Linux x86_64) moloz-fetch"
for pack in "${PACKS[@]}"; do
  dest="$LIB/kenney/$pack"
  if [ -d "$dest" ] && [ -n "$(ls -A "$dest" 2>/dev/null)" ]; then
    echo "have $pack"
    continue
  fi
  jar="$TMP/jar"
  curl -sfL -c "$jar" -b "$jar" -A "$UA" "https://kenney.nl/assets/$pack" -o "$TMP/page.html" || { echo "no page for $pack"; continue; }
  id=$(printf 'assets/%s' "$pack" | od -An -tx1 | tr -d ' \n')
  url=$(curl -sfL -c "$jar" -b "$jar" -A "$UA" -H "Referer: https://kenney.nl/assets/$pack" "https://kenney.nl/download-link/$id" | sed -n 's/.*"url":"\([^"]*\)".*/\1/p' | sed 's/\\//g')
  if [ -z "$url" ]; then echo "no download link for $pack"; continue; fi
  echo "fetching $pack"
  curl -sfL -b "$jar" -A "$UA" "$url" -o "$TMP/$pack.zip" || { echo "download failed: $pack"; continue; }
  mkdir -p "$dest"
  unzip -qo "$TMP/$pack.zip" -d "$dest"
  echo "  $(find "$dest" -type f \( -name '*.ogg' -o -name '*.wav' -o -name '*.mp3' -o -name '*.flac' \) | wc -l) sounds, $(du -sh "$dest" | cut -f1)"
done
here="$(cd "$(dirname "$0")/.." && pwd)"
if [ -x "$here/target/release/examples/sfx" ]; then
  "$here/target/release/examples/sfx" index "$LIB"
else
  (cd "$here" && cargo run --release --example sfx -- index "$LIB")
fi
