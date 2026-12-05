# TopoTests: unattended plan to a clean quad resolve

Goal: every `G:\My Drive\NoiserLibrary\SDFs\TopoTests\TopoTest01-09.sdf` gives clean quad topology with Shape patches, checked
**visually** as well as by numbers, at edges 0.05, 0.08 and 0.1. Then the same for `TopoChallenge.sdf`.

## Done means (per model, per edge)
- Numbers: open 0, multi 0, tris 0, flipped 0, crossing pairs 0, folded edges 0, bad quads under 1%.
- Patch count the same at every edge.
- Visual (I look at the patch picture and the quad picture, both views):
  - patch borders follow the primitives' own division, as the Composer preview shows it;
  - no jagged or ragged borders;
  - no slivers;
  - grids are even inside each patch;
  - irregular points only where a patch shape needs them.
- WaterBasin stays clean throughout (64 patches, bad 0, flipped 0).

## User rules (fixed)
- Patches come from each primitive's faces, axis planes, cap plane and stretch tiles. Edge length plays no part in the layout.
- Every border gets points with even spacing across the whole object, and an even total per patch.
- Opposite sides of a 4-sided patch do **not** have to match. Counts follow length. Close matches may be nudged equal. Trapezoids keep different counts.
- Border points are never moved once placed. Each patch is filled alone. Only patch interiors are relaxed.
- 5-sided patches are cut from the corner whose cut to the middle of the opposite side is shortest. Junctions are never corners.
- All cutting comes before any folding.

## Steps
| # | Step | Done when |
|---|---|---|
| 0 | Harness: one script runs all nine plus WaterBasin at three edges, writes a table and a contact sheet per model (patches and quads, two views). | Sheet and table exist for the current main. |
| 1 | Label precision: the CPU owner rule matches the Composer shader (`composer_view.wgsl`). Border points on triangle edges are found by bisecting the label. | TopoTest08's box/cylinder blend border is smooth in the patch picture, and labels match the Composer preview. |
| 2 | Ablation: one env switch per cleanup stage (despeckle, dissolve, plane split, strips, fold, absorb, four_corners aimed cuts, junction merge, even totals). Measure every stage off, one at a time. Remove or narrow the stages that do not help. Find what drops the line on TopoTest08 (green circle). | A table per stage, then a simpler default pipeline that is no worse on any model. |
| 3 | Counts: `solve` follows length. Opposite-side equality is only a nudge when the lengths are within about 15%. The fill handles unequal opposite counts with clean transition rows. | Trapezoids get different counts and fill cleanly. No new flips. |
| 4 | Per-model fixes, worst first (09, 04, 06, 08, 07), until each passes "Done means". | All nine pass, visually checked. |
| 5 | TopoChallenge: run, look, fix what is new (general rules only). | Same done criteria at edge 0.05. |

## Working rules
- An agent per step, in its own worktree off main. Steps that edit `patches.rs` run one at a time. I merge, re-run the harness and look at every sheet myself before going on.
- Two failed attempts at one idea: write down why here, and move on.
- Commit locally per step. No push unless asked.
- Never special-case a file.

## Log
- Plan written.
- Step 0 done: harness `C:\Dev\shot\plan\run_all.sh <repo> <tag>`, baseline in `C:\Dev\shot\plan\base\`.
  By numbers, only WaterBasin passes at every edge. TopoTest01 passes at 0.05 and 0.08 but has 4.48% bad at 0.1.
  TopoTest02, 03 and 05 are near (bad 0.4 to 5%, a few crossings at one edge). 04, 06, 07, 08 and 09 have flips and crossings at every edge.
  Visual check:
  - TopoTest01 has a thin strip patch along a rounded edge (a sliver).
  - TopoTest02's flat face with the hole is cut into diagonal wedges, giving needle quads. A hole in a flat face needs a ring of patches around it (step 4).
- Step 1 merged (exp-labels): the CPU and shader owner rules are the same (a tie keeps the earlier shape), and edges are bisected between the ends' own labels. TopoTest08's borders are smooth; it went from 23 flipped and 252 crossing to 2 and 22 at 0.08.
  TopoTest07 got worse: rim borders now sit exactly on hard creases, where the marching-cubes mesh scallops them. Left for step 4.
  Despeckle now only pulls true borders onto the triangle grid, so it is a candidate to drop (step 2).
- Step 2 WIP status (exp-ablate): `GEODE_OFF=<stage,...>` switches (despeckle, dissolve, split, strips, fold, absorb, aimed,
  junctions, even, grid; default all on, baseline `abl_base` identical to `labels_after`). Outputs in `C:\Dev\shot\plan\abl_*`
  (`abl_cmp.py abl_base <tags>` diffs tables; `abl_t08\` holds TopoTest08 close-ups and Composer renders).
  Measured at 0.08, one stage off at a time: split, strips, absorb, aimed, junctions, even and relax clearly help (keep).
  grid never fires on any of the ten files nor on TopoChallenge (remove). fold off: TopoTest07 flipped 19->0, crossing 97->4,
  bad 6.98->1.16, 09 better; 02 bad 0.19->0.57 (candidate to remove). despeckle off: 04/06/08 better, 01's sliver gone, but
  TopoTest07's cylinder cap fills faceted (count problem) and 05/09 bad a little up (keep for now).
  **The TopoTest08 green-circle line is removed by `dissolve`**: the sphere's fin (blend 1.0) above the right box is cut by
  the sphere's axis plane into two 2-corner halves; dissolve joins them (same face), the result has no corners and is then
  joined across shapes into the box top. Narrowing dissolve to same-face joins plus specks brings the line back and makes
  08 flip/crossing-free at all edges, but hurts 07 (its cross-shape 2-corner joins help there). Next: refine (no cross-shape
  join for a patch without corners), 3-edge runs of fold off and the combination, delete grid/fold as decided, final run.
