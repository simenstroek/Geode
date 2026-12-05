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
| 3 | Counts: `solve` follows length. Opposite-side equality is only a nudge when the lengths are within about 15%. Only `solve` changes here. How the fill treats unequal opposite counts is measured, not rewritten (see "Fill work"). | Trapezoids get different counts. No new flips, or each new flip is traced to the fill and listed. |
| 4 | Per-model layout fixes, worst first (09, 04, 06, 08, 07), until each passes "Done means". Known items: crease scallops on hard creases (07); a ring of patches around a hole in a flat face (02); corner finding merges corners closer than 2 quad sides, so strips one tile wide lose their end corners (from FILL_PLAN). | All nine pass, visually checked. |
| 5 | The 5+ sided filler into Geode (FILL_PLAN step 5): a branch in `Quads::patch` behind a switch, compared with the cut rules on all TopoTests. Keep whichever is better per model, judged visually. | Bad-quad share and visual check no worse than the cut rules on any model. |
| 6 | TopoChallenge: run, look, fix what is new (general rules only). | Same done criteria at edge 0.05. |

## Fill work (parallel, from the user's handoff)
`C:\Dev\TileGarden\FILL_PLAN.md`: a filler that fills 5+ sided patches whole, learned from Tile Garden player solves.
- Steps 1 to 4 run as an agent in the TileGarden repo: a standalone `fill/` crate, scored against the best player layouts.
  Its Geode comparison uses its own worktree `C:\Dev\Geode-compare` (branch exp-compare), never `C:\Dev\Noiser`.
- Step 5 (into Geode) is mine, as step 5 above, after it reports.
- Until then: no new cutting rules for 5+ sided patches, and no rewrite of the fill templates in `fill.rs`.
  The 5- and 6-corner cuts and the aimed cuts stay as they are. They may go once the filler is in.

## Working rules
- An agent per step, in its own worktree off main. Steps that edit `patches.rs` run one at a time. I merge, re-run the harness and look at every sheet myself before going on.
- Two failed attempts at one idea: write down why here, and move on.
- Commit locally per step. No push unless asked.
- Never special-case a file.
- Before every commit or build in `C:\Dev\Noiser`, check that `git status` shows no stray edits to `simple.rs` or `fill.rs`.
  The Tile Garden comparison script edits those files in whatever Geode folder it is pointed at.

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
- Exe rebuilt at main 6efcfa5 for the user to look at TopoTest08.
- Step 2 (ablation) is running in exp-ablate.
- FILL_PLAN steps 1-4 started in TileGarden (agent); its Geode side is exp-compare.
  Plan changed to match: step 3 is limited to `solve`, the filler is step 5, and TopoChallenge moved to step 6.
- FILL_PLAN steps 1-4 done (TileGarden commits 7c06e8d..69901a7, local). The crate `C:\Dev\TileGarden\fill\` has a median gap of 0 to the best player on 51 levels with 5+ corners (Geode: 15-23).
  It matches the player on Corner, Hook and Fork; weak on Open Ring, Ledger and House. Thresholds were tuned on the same levels.

## Resume here (paused for the usage limit)
Two agent branches are in flight. Each was asked to commit its work (WIP commits allowed) and to write a status note into its own copy of this file:
- **Step 2, ablation:** `C:\Dev\Geode-ablate`, branch `exp-ablate`. Outputs are in `C:\Dev\shot\plan\abl_*\`.
  Read its status note (`git -C C:/Dev/Geode-ablate log -3`, and its copy of this file), finish the remaining runs, decide what to remove, then merge.
- **Step 5, filler into Geode:** `C:\Dev\Geode-tilefill`, branch `exp-tilefill`. Outputs are in `C:\Dev\shot\plan\tile_*\`.
  Same: read its note, finish the on/off measurement, look at the sheets, merge with the switch off unless it wins.
- Merge order: ablation first, then the filler (the filler touches `four_corners` only to skip it when the switch is on).
- After both: rebuild the exe, re-run `C:\Dev\shot\plan\run_all.sh C:/Dev/Noiser <tag>`, look at every sheet, then step 3 (counts in `solve`) and step 4.
- Other worktrees (`Geode-*` under C:\Dev) are old experiments and can be removed once these two are merged. `Geode-compare` belongs to the Tile Garden comparison: keep it.
- main is 10 commits ahead of origin, not pushed (push only when asked).
