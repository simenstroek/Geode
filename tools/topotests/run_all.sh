#!/bin/sh
# usage: run_all.sh <repo dir> <tag> [edges]
# Runs Shape patches on the nine TopoTests and WaterBasin at each edge and writes
# $TOPO_OUT/<tag>/{table.txt, <model>_<edge>.txt, <model>_<edge>{0,1,q0,q1}.png, sheet_<model>.png}.
# TOPO_OUT defaults to ~/topo-shots; TOPO_SDFS is the SDF library folder (default G:/My Drive/NoiserLibrary/SDFs).
# Set TOPO_EXE to a copied test executable (target/scratch/x.exe) to measure it instead of building.
# Set CARGO_TARGET_DIR to build somewhere other than <repo dir>/target.
repo=$1; tag=$2; edges=${3:-"0.05 0.08 0.1"}
here=$(cd "$(dirname "$0")" && pwd)
out=${TOPO_OUT:-$HOME/topo-shots}/$tag; mkdir -p $out; : > $out/table.txt
cd $repo || exit 1
models="TopoTests/TopoTest01 TopoTests/TopoTest02 TopoTests/TopoTest03 TopoTests/TopoTest04 TopoTests/TopoTest05 TopoTests/TopoTest06 TopoTests/TopoTest07 TopoTests/TopoTest08 TopoTests/TopoTest09 WaterBasin"
for m in $models; do
  name=$(basename $m)
  for e in $edges; do
    GEODE_LAYOUT_TRIS=0 GEODE_SDF="${TOPO_SDFS:-G:/My Drive/NoiserLibrary/SDFs}/$m.sdf" GEODE_LAYOUT_EDGE=$e GEODE_QUAD_PNG=$out/${name}_$e GEODE_QUAD_DEFECTS=1 \
      ${TOPO_EXE:-cargo test --release --} patch_layout_of_a_file --ignored --nocapture > $out/${name}_$e.txt 2>&1
    s=$(grep -E '^SCORE' $out/${name}_$e.txt | sed -E 's/.*filled=([0-9]+) patches=([0-9]+) quads=([0-9]+) open=([0-9]+) multi=([0-9]+) flipped=([0-9]+).*bad=([0-9.]+).*/patches=\2 filled=\1 quads=\3 open=\4 multi=\5 flipped=\6 bad=\7/')
    o=$(grep -E '^OVERLAP' $out/${name}_$e.txt | sed -E 's/OVERLAP crossing_pairs=([0-9]+) folded_edges=([0-9]+).*/crossing=\1 folded=\2/')
    y=$(grep -E '^SYM axis' $out/${name}_$e.txt | sed -E 's/SYM axis=([xyz]) plane=([-0-9.]+) twin=([0-9.]+) patches=([0-9\/]+) quads=([0-9\/]+)/\1@\2:\3%:p\4:q\5/' | paste -sd, -)
    o="$o sym=${y:-none}"
    [ -z "$s" ] && s="FAILED $(grep -m1 -E 'panicked|^error' $out/${name}_$e.txt | cut -c1-120)"
    echo "$name $e $s $o" >> $out/table.txt
  done
done
python "$here/sheet.py" $out
cat $out/table.txt
