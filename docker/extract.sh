#!/bin/bash
# Extracts the game data from the WoW Forever client mounted read-only at /wow into /data (design §11.1).
#   EXTRACT_MMAPS=1 (default) also builds the navigation mesh (mmaps) that bots and pathfinding need.
#   MMAPS_ONLY=1 rebuilds only the mmaps from the maps and vmaps already in /data (no client needed).
set -euo pipefail
# Game data is not secret, and worldserver (99:100) must read it wherever it is copied: world-readable files and
# folders (the entrypoint's umask 027 would make them 0640/0750)
umask 022
WOW=${WOW_DIR:-/wow}
OUT=${EXTRACT_OUT:-/data}
BIN=/opt/trinitycore/bin
# Since client 1.60.1.70790 the Forever client is its own CASC product, wowf (_forever_).
PRODUCT=${CASC_PRODUCT:-wowf}

generate_mmaps() {
  if [ ! -d "$OUT/dbc" ] || [ ! -d "$OUT/maps" ] || [ ! -f "$OUT/vmaps/GameObjectModels.dtree" ]; then
    echo "[extract] ERROR: mmaps need dbc, maps and vmaps in $OUT; run the full extraction first." >&2
    exit 1
  fi
  echo "[extract] === mmaps_generator (navigation mesh; takes a while)"
  mkdir -p "$OUT/mmaps"
  "$BIN/mmaps_generator" --input "$OUT" --output "$OUT" --threads "$(nproc)" --silent
  ls "$OUT/mmaps/"*.mmap >/dev/null 2>&1 || { echo "[extract] ERROR: mmaps_generator produced no .mmap files" >&2; exit 1; }
}

if [ "${MMAPS_ONLY:-0}" = 1 ]; then
  cd "$OUT"
  generate_mmaps
  echo "[extract] done: $(find "$OUT/mmaps" -type f | wc -l) mmaps files"
  exit 0
fi

if [ ! -f "$WOW/.build.info" ] || [ ! -d "$WOW/Data" ]; then
  echo "[extract] ERROR: $WOW must be the 'World of Warcraft' folder (with .build.info and Data)." >&2
  exit 1
fi
mkdir -p "$OUT"
cd "$OUT"
echo "[extract] === 1/3 mapextractor (dbc, gt, cameras, maps), product $PRODUCT"
"$BIN/mapextractor" -i "$WOW" -o "$OUT" -p "$PRODUCT"
# mapextractor exits 0 even when it cannot open the CASC storage
if [ ! -d "$OUT/dbc" ] || [ ! -d "$OUT/maps" ]; then
  echo "[extract] ERROR: mapextractor produced no dbc/maps, see the messages above." >&2
  exit 1
fi
echo "[extract] === 2/3 vmap4extractor"
rm -rf "$OUT/.work" && mkdir -p "$OUT/.work" && cd "$OUT/.work"
"$BIN/vmap4extractor" -d "$WOW" -p "$PRODUCT"
echo "[extract] === 3/3 vmap4assembler"
rm -rf "$OUT/vmaps" && mkdir -p "$OUT/vmaps"
"$BIN/vmap4assembler" Buildings "$OUT/vmaps"
[ -f "$OUT/vmaps/GameObjectModels.dtree" ] || { echo "[extract] ERROR: vmaps incomplete (no GameObjectModels.dtree)" >&2; exit 1; }
cd "$OUT" && rm -rf "$OUT/.work"
if [ "${EXTRACT_MMAPS:-1}" = 1 ]; then generate_mmaps; fi
echo "[extract] done:"
du -sh "$OUT"/* 2>/dev/null
