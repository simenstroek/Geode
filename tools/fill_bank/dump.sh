#!/bin/sh
# usage: dump.sh [bank dir] -- writes the patch bank (see src/quadfield/bank.rs) for the nine TopoTests and WaterBasin at
# edges 0.05 and 0.08 and TopoChallenge at 0.1. TOPO_SDFS: the SDF library (read only). Stops each run right after the fill.
out=${1:-E:/_Noiser/target/bank}; lib=${TOPO_SDFS:-H:/My Drive/NoiserLibrary/SDFs}
cd "$(dirname "$0")/../.." || exit 1
mkdir -p "$out"
# DUMP_EXE: a copy of the test executable (so that rebuilding does not collide with a running dump); else cargo test.
if [ -n "$DUMP_EXE" ]; then runner="$DUMP_EXE"; else runner="cargo test --release"; [ -z "$DUMP_EXE" ] && sep="--"; fi
run() { # model edge
  echo "$(date +%T) dump $1 $2"
  GEODE_LAYOUT_TRIS=0 GEODE_BANK="$out" GEODE_BANK_STOP=1 GEODE_SDF="$lib/$1.sdf" GEODE_LAYOUT_EDGE=$2 \
    $runner patch_layout_of_a_file $sep --ignored --nocapture > "$out/log_$(basename $1)_$2.txt" 2>&1
}
for m in TopoTests/TopoTest01 TopoTests/TopoTest02 TopoTests/TopoTest03 TopoTests/TopoTest04 TopoTests/TopoTest05 TopoTests/TopoTest06 TopoTests/TopoTest07 TopoTests/TopoTest08 TopoTests/TopoTest09 WaterBasin; do
  for e in 0.05 0.08; do run $m $e; done
done
run TopoChallenge 0.1
echo "$(date +%T) done"; ls -la "$out"/*.bank
