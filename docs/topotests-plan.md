# TopoTests: unattended plan to a clean quad resolve

Goal: every `G:\My Drive\NoiserLibrary\SDFs\TopoTests\TopoTest01-09.sdf` gives clean quad topology with Shape patches, checked
**visually** as well as by numbers, at edges 0.05, 0.08 and 0.1. Then the same for `TopoChallenge.sdf`.

## Handoff: start here on a new machine
State at hand-over (main `8db523e` and later): all steps up to 6 are merged. Nothing is in flight in any branch.

**How to measure**
- `tools/topotests/run_all.sh <repo dir> <tag>` runs the nine TopoTests and WaterBasin at edges 0.05, 0.08 and 0.1.
  It writes a table and one contact sheet per model (patches and quads, two views) to `~/topo-shots/<tag>`.
- Set `TOPO_SDFS` if the SDF library is not at `G:/My Drive/NoiserLibrary/SDFs`.
- Set `CARGO_TARGET_DIR` so the measuring build does not lock the app's exe.
- Compare against `tools/topotests/baseline.txt`, the numbers at hand-over.
- TopoChallenge on its own (several minutes per edge):
  `GEODE_LAYOUT_TRIS=0 GEODE_SDF=<lib>/TopoChallenge.sdf GEODE_LAYOUT_EDGE=0.05 GEODE_QUAD_PNG=<prefix> GEODE_QUAD_DEFECTS=1 cargo test --release patch_layout_of_a_file -- --ignored --nocapture`
- Debug switches: see the log below and `src/quadfield/tests.rs`. The main ones are
  `GEODE_LAYOUT_DIAG`, `GEODE_DBG_PATCH`, `GEODE_TILE_DEBUG`, `GEODE_RINGS_DEBUG`, `GEODE_ATTR(_PATCH)`, `GEODE_CROP`, `GEODE_NEAR`, `GEODE_FOCUS`, `GEODE_PITCH`/`GEODE_YAW` and `GEODE_OFF=<stage,...>`.
- Unit tests: `cargo test --release quadfield` (51 pass).

**Where it stands** (numbers are in `tools/topotests/baseline.txt`)
- All ten models are closed meshes, all quads.
- Clean by the numbers (0 flipped, crossing and folded): 01, 02, 03, 05, 06, 08 and WaterBasin.
- 07 has 0-2 flipped. 09 meets its closed-only bar.
- 04 has 171/106/85 flipped and 0 crossing, all on the post's rounded chisel-top strips.
- TopoChallenge:
  - edge 0.05: flipped 5, crossing 23, folded 10, bad 2.07%;
  - edge 0.1: 1, 9 and 2, bad 6.32%.

**Remaining work, in order**
1. **TopoChallenge emboss pad.** Shape 20 is a box embossed 0.035 on the body's -x face, and every remaining TopoChallenge flip, crossing and fold is on it.
   - Two spots: its bottom wall strip (y about -0.345) and its upper -z corner.
   - Its walls are strips as tall as the emboss depth: the raised twin of the groove's short walls (see the groove/deboss entry in the log).
   - It gets no ring because it sits 0.035 from the face edge.
2. **TopoChallenge leftovers:**
   - the 5-corner wall cells beside the left slots, where their mirror images are filled whole;
   - round slot ends at edge 0.1;
   - the groove floor's junction corner on a 3D bend.
     This breaks "junctions are never corners"; both fixes considered so far change rounded-edge patches globally.
3. **05:** needle quads along the blend borders of its smooth shapes.
4. **04:** the post's chisel-top strips fold from their shape. Equal counts did not help, so this needs a layout idea.
5. **Visual pass on every sheet.** "Done means" is visual: look at all ten contact sheets and TopoChallenge from several angles before calling it done.

**Working rules that still apply:** user rules above, never special-case a file, keep the Composer preview's patch colours equal to the builder's labels (GPU parity tests in `composer_gpu.rs`), commit per step.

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

## After steps 2 and 5 merged (main f0d5b36, harness m1_off / m1_on)
- Pass or near-pass, filler on: 01, 02 (0.00 bad), 03, 05 (crossing 2-12 at 0.08 and 0.1), 07 (bad about 1%, 0-6 crossings), 08 (0.05 and 0.08 clean; 25 crossings at 0.1), WaterBasin.
- Fail: 04, 06 and 09 (bad 5 to 17%, hundreds of crossings). The filler helps 04 and 06 and hurts 09.
- Seen on the sheets:
  - **09:** the plate's top face holds 13 nut recesses and is cut into a fan of random diagonal triangles between them; the nut bottoms fold.
    The fix is a layout rule for faces with holes or bosses: a ring of patches around each, then the rest divided by axis-aligned lines through the centres (a grid). The same rule covers 02's hole.
  - **07:** red slivers where the slot meets the box, and the scalloped cap border on the hard crease.
- Next: merge step 3 (counts, exp-counts2), then step 4 starting with the hole/boss ring rule on 09, 02, 04 and 06.

## User decisions (2026-12-06)
- `tile_fill` ("fill 5+ sided patches whole") becomes the default: it looks better everywhere. WaterBasin's small regression is accepted.
- TopoTest09 is a torture test. It only has to give a closed mesh (open 0, multi 0); it does not need to pass the visual check.
- **TopoTest04's biggest gap: repeat copies.** Its cuts are made with a repeat modifier. The Composer shader colours each repeat copy by its own axes, but the patch builder does not: it picks the nearest copy and skips the per-copy axis division. This probably affects every SDF with repeats or mirrors (04, 06, 09).
  Next agent after the current two: make the builder's labels for repeat and mirror copies match the shader exactly (fold sign / cell, per-copy axis sides).
- The usage window is tight. Agents commit WIP often. At about 90% of the 5-hour window: pause, commit everything, and resume after the reset.

## Resume here (stopped 2026-12-06 about 09:30: weekly limit at 88%)
Nothing is in flight. main = bd9c8a0 (groove and pocket fixes merged), exe built, quadfield tests 51 passed. Not pushed (about 60 commits ahead of origin).
- TopoTests: unchanged since the 04 fix. All ten are closed.
  - Clean by the numbers: 01, 02, 03, 05, 06, 08 and WaterBasin.
  - 07: 0-2 flipped. 09: closed (its bar). 04: 171/106/85 flipped, 0 crossing (its chisel-top strips).
- TopoChallenge (C:\Dev\shot\plan\p_final_tc): closed, all quads.
  - Edge 0.05: flipped 5, crossing 23, folded 10, bad 2.07%. Edge 0.1: 1 / 9 / 2, bad 6.32%.
  - The groove and the slot field are orderly.
- **Next hotspot: the emboss pad** (shape 20, a box embossed 0.035 on the body's -x face). All remaining TopoChallenge crossings, folds and flips are there:
  - its bottom wall strip (y about -0.345);
  - its upper -z corner.
  Its walls are strips as tall as the emboss depth, the raised twin of the groove's short walls. It gets no ring because it sits 0.035 from the face edge.
- Smaller leftovers: the 5-corner wall cells beside the left slots; round slot ends at edge 0.1; 05's blend-border needles; 04's chisel strips; the groove floor's 3D-bend junction corner.

## Resume here (third pause, 2026-12-06 about 05:10; window resets 08:40 local)
Nothing is in flight; every branch is merged. main = 0294648, exe built, quadfield tests 48 passed.
- TopoTests at main (harness m3 plus the exp-t04 merge):
  - Clean by the numbers: 01, 02, 03, 05, 06, 08 and WaterBasin. 05 still has needle quads along its blend borders.
  - 07: 0-2 flipped. 09: closed, which is its bar.
  - 04: 171/106/85 flipped and 0 crossing. The rest are on the post's rounded chisel-top strips, which fold from their geometry.
- **Step 6, TopoChallenge, first run** (C:\Dev\shot\plan\tc1): closed, all quads.
  - Edge 0.05: flipped 18, crossing 34, bad 3.7%. Edge 0.1: flipped 5, crossing 16, bad 8.1%.
  - The layout is orderly. Hotspots: (1) the groove across the big disc (long red slivers on its walls); (2) the field of small slot pockets at the bottom left (a tangle of tiny patches); (3) rounded box faces with small notches.
- Next on resume:
  1. One agent on TopoChallenge hotspot (1), the disc groove: a slot cut into a curved face.
  2. Then (2), the pocket field. Use general rules only, and check all TopoTests + WaterBasin stay as they are.
  3. Optional: 05's blend-border needles, and 04's chisel strips.
- The weekly limit was at 81% with 3 days left, so prefer one agent at a time.

## Resume here (second pause, 2026-12-06 about 01:15; the window resets 03:40)
In flight, each told to commit WIP with a status note in its own copy of this file, then stop:
- **Uneven 4-sided filler + tile_fill default ON:** `C:\Dev\Geode-uneven`, branch `exp-uneven`. Outputs are in `C:\Dev\shot\plan\u_*`.
- **Step 4 ring patches around holes and bosses:** `C:\Dev\Geode-rings`, branch `exp-rings`. Outputs are in `C:\Dev\shot\plan\r_*`.
On resume:
1. Resume both agents with SendMessage (or read their notes and finish yourself if they are gone).
2. Merge exp-uneven first, then exp-rings. Before merging, check C:\Dev\Noiser for stray simple.rs/fill.rs edits.
3. Run `C:\Dev\shot\plan\run_all.sh C:/Dev/Noiser m2` (the default is now tile_fill on) and look at the sheets.
4. Start the repeat-copies label agent (see User decisions).
main is at bf58172 (includes origin/main as of 2026-12-06).

## Resume here (first pause, older)
Two agent branches are in flight. Each was asked to commit its work (WIP commits allowed) and to write a status note into its own copy of this file:
- **Step 2, ablation:** `C:\Dev\Geode-ablate`, branch `exp-ablate`. Outputs are in `C:\Dev\shot\plan\abl_*\`.
  Read its status note (`git -C C:/Dev/Geode-ablate log -3`, and its copy of this file), finish the remaining runs, decide what to remove, then merge.
- **Step 5, filler into Geode:** `C:\Dev\Geode-tilefill`, branch `exp-tilefill`. Outputs are in `C:\Dev\shot\plan\tile_*\`.
  Same: read its note, finish the on/off measurement, look at the sheets, merge with the switch off unless it wins.
- Merge order: ablation first, then the filler (the filler touches `four_corners` only to skip it when the switch is on).
- After both: rebuild the exe, re-run `C:\Dev\shot\plan\run_all.sh C:/Dev/Noiser <tag>`, look at every sheet, then step 3 (counts in `solve`) and step 4.
- Other worktrees (`Geode-*` under C:\Dev) are old experiments and can be removed once these two are merged. `Geode-compare` belongs to the Tile Garden comparison: keep it.
- main is 10 commits ahead of origin, not pushed (push only when asked).
- Step 2 done (exp-ablate): see "Cleanup stages" below. Default changed: dissolve keeps cornerless patches (blend fins)
  off other faces, fold joins only within one face and stretch tile (specks anywhere), the sphere/cylinder hole grid is
  deleted. TopoTest07 flipped 13/19/17 -> 1/0/0, TopoTest08 5/2/2 -> 0/0/0 with crossing 0; every other model identical.

## Cleanup stages (step 2)
`GEODE_OFF=despeckle,dissolve,split,strips,fold,absorb,aimed,junctions,even` turns stages off (a comma list, read once;
kept for measuring). Baseline `abl_base` (main 6efcfa5, identical to `labels_after`). Outputs: `C:\Dev\shot\plan\abl_<stage>`;
`abl_cmp.py abl_base <tags>` diffs the tables; `abl_t08\` has TopoTest08 close-ups (`GEODE_PNG_SIZE=4000`) and Composer
renders (`picture_of_the_patch_view`, `GEODE_YAW`).

One stage off at a time, edge 0.08 (fold, dissolve and despeckle also at 0.05 and 0.1). Only models that change are listed,
base -> off (patches, flipped, crossing pairs, folded edges, bad %; open and multi 0 unless said).

| stage off | changes | verdict |
|---|---|---|
| despeckle | 01 28->27 (its rounded-edge sliver goes), 02 bad .19->.07, 04 crossing 302->121, 06 flipped 30->22, 08 crossing 22->6; but 07 crossing 97->175 (0.05: 38->165) and its cylinder cap fills faceted (rim arcs get 4.5x the target spacing), 04 at 0.05 crossing 854->1751, 05 and 09 bad up a little | mixed: **kept** |
| dissolve | 04 155 patches, flipped 123->132, crossing 302->353; 09 a little worse; 07 a little better; 08 116 patches, flipped 2->0, crossing 22->0, bad 2.50->3.31 | **narrowed** (below) |
| split (+ straighten) | 04, 06, 09 leave unfillable patches: open 408 / 236 / 340 | **kept** |
| strips | 09 flipped 112->147, crossing 1049->1404; 04, 06, 07 worse; 01 bad .14->.46; 08 mixed | **kept** |
| fold | 07 flipped 19->0, crossing 97->4, bad 6.98->1.16 (as good at 0.05 and 0.1); 09 crossing 1049->714; 02 66 patches, bad .19->.57 (0.1: .35->1.05); 05, 08 mixed | **narrowed** (below) |
| absorb | 09 322 patches, flipped 112->129, crossing 1049->1184; 06 worse | **kept** |
| aimed cuts (plain shortest cut instead) | 04 flipped 123->202, crossing 302->1411; 06 and 09 much worse; 07 better (19->11) | **kept** |
| merge_close_junctions | every model worse: WaterBasin bad 0->4.65, 06 flipped 30->81, 09 112->225 | **kept** |
| even_totals | 05, 07, 08, 09 leave patches unfilled (open 36 to 92) | **kept** |
| sphere/cylinder hole grid | never fires on the nine, WaterBasin or TopoChallenge | **deleted** |
| relax 60 -> 0 (reference; 0 turns the 100-round straighten on, so this is relax against straighten) | every model worse: 05 bad 3.95->6.52, 09 flipped 112->123 | kept |

**The TopoTest08 green-circle line** (where the sphere's blend fin meets the top of the small right box) is removed by
**dissolve**. The fin is the sphere's (blend 1.0); the sphere's axis plane cuts it into two halves of two corners; dissolve
joins them (same face), and the joined fin, with no corners left, was joined in the next round across shapes into the box
top. Rule now: a patch with no corners is a whole part of a shape, not a seam, and joins only a neighbour on its own face
(or goes when it is a speck, under 30 squared triangle sides); the plane split then cuts it. Two-corner joins are unchanged:
04, 07 and 09 need them (restricting every cross-shape join made 07 worse, crossing 97->128).
**fold** joined thin bands across tile and cap borders (07's rounded-edge bands beside stretch tiles), which wrecked those
fills. Rule now: a thin patch joins only a neighbour with the same layer, shape, face and stretch tile (it drops an axis cut
that runs beside another border, like 02's blend bands); a speck (narrower than 1.5 triangle sides) joins any neighbour as
before (without that, TopoTest05 got a flip at 0.08).

Final default (`abl_final2`) against the baseline at 0.05 / 0.08 / 0.1. All other models (01-06, 09, WaterBasin) identical.

| model | patches | flipped | crossing | folded | bad % |
|---|---|---|---|---|---|
| TopoTest07 | 136 -> 140 | 13/19/17 -> 1/0/0 | 38/97/178 -> 0/4/6 | 22/31/17 -> 0/0/0 | 3.48/6.98/9.44 -> 1.12/1.16/2.24 |
| TopoTest08 | 103 -> 116 | 5/2/2 -> 0/0/0 | 62/22/2 -> 0/0/0 | 12/4/8 -> 0/0/0 | 1.34/2.50/2.58 -> 1.70/2.90/2.10 |

**Not met literally: "no worse than baseline on any model".** Trade-off: TopoTest08's bad share is up at 0.05 and 0.08 (more, smaller patches round the fins). Without the speck rule in
fold it was 1.23/2.30/1.84, but TopoTest05 gained a flip, and flips weigh more. 08 also shows a few more bad (red) quads on the cylinder beside the right box fin. Visually: the 07 and 08 sheets have no
crossing faces left, and 08's fin is its own patch with its border on the box top, as in the Composer preview. Left: a thin
cream sliver on 07's left box rounded edge (fold no longer takes it: it lies across a tile border); despeckle, worth
dropping once step 3 makes counts follow length (that is what faceted 07's cap without it); 04, 06, 09 untouched here.
- Step 5 (exp-tilefill), status (WIP, usage limit): the searched filler is in Geode as `src/quadfield/fill/tile.rs`
  (search, `polar`, entry) and `fill/tile/judge.rs` (Tile Garden's squareness, fold test, settle); it reuses `Quads`'
  grid/four/row/line/moved_corners and the spoke split (moved into `Quads::from_middle`). Switch: `Options.tile_fill`,
  env `GEODE_TILE_FILL=1` in `patch_layout_of_a_file`, and the Quad Mesh node's `tile_fill` ("fill 5+ sided patches
  whole", default off, serde default). With it: `four_corners` leaves 5/6-cornered patches whole when they are flat
  (`patch_bend`: the angle all but 2% of the patch's area keeps from its mean plane, at most 35 degrees), curved ones are
  still cut; `Quads::patch` fills flagged 5+ patches with the search first (way 4), refusing borders that cross
  themselves in the plane or turn against the surface, and falls back to the old fill when every candidate folds;
  `solve` drops the middle-split penalty for flagged 5/6 patches (odd sides still cost). Border points never move
  (the settle pins them). Quad-size tie-breaker: scores within 1 point of the best go to the count nearest par.
  The search ranks unprojected (plane normal) and projects only the settled few: TopoTest02 at 0.05 went from 55 s to
  8 s of filling (12 patches, slowest 1.7 s). Unit tests: L, hook, slanted L and house give exactly the crate's layout;
  a reversed or self-crossing border is refused; a half cylinder is not flat.
  First measurement, TopoTest02 at 0.05 on: 51 patches (63 off), 12 taken whole, 3 curved cut, bad 0.00 (0.63 off),
  flipped/crossing/folded 0, irregular 64.
  Harness runs: `C:\Dev\shot\plan\tile_off\` (TopoTest01-03 done when this was written: bad 0.06-0.63, no flips) and
  `tile_on\` (started after off). Per-model counts in each run's `.txt`: `TILEFILL_BEND`, `TILEFILL_CUT`, `TILEFILL`.
  Left: finish both runs, compare tables and sheets (02, 09, 04, 06), decide the default per model, timing.
- Step 5 measured (harness on this branch, same build; `C:\Dev\shot\plan\tile_off\` and `tile_on\`, GEODE_TILE_FILL=1;
  each run took about 19.5 min for all 30). Bad % / flipped / crossing pairs / folded edges / irregular, off -> on:

  | Model | edge | patches | bad | flipped | crossing | folded | irregular | 5+ whole (refused) | curved cut |
  |---|---|---|---|---|---|---|---|---|---|
  | 01, 03, 05 | all | same | same | same | same | same | same | 0 (no flat 5+) | 1 / 4 / 8 |
  | 02 | 0.05 | 63->51 | 0.63->0.00 | 0 | 0 | 0 | 158->64 | 12 | 3 |
  | 02 | 0.08 | 63->51 | 0.19->0.00 | 0 | 0 | 0 | 72->44 | 12 | 3 |
  | 02 | 0.1 | 63->51 | 0.35->0.00 | 0 | 0 | 0 | 72->60 | 12 | 3 |
  | 04 | 0.05 | 143->138 | 7.96->7.09 | 275->248 | 854->495 | 116->83 | 1503->1508 | 3 (1) | 25 |
  | 04 | 0.08 | | 7.52->5.97 | 123->111 | 302->194 | 40->27 | 830->778 | 4 | 25 |
  | 04 | 0.1 | | 8.60->7.47 | 104->93 | 195->151 | 50->34 | 697->600 | 4 | 25 |
  | 06 | 0.05 | 162->145 | 5.41->4.28 | 68->63 | 488->314 | 91->71 | 695->762 | 8 | 11 |
  | 06 | 0.08 | | 7.50->5.76 | 30->35 | 140->107 | 58->50 | 433->440 | 8 | 11 |
  | 06 | 0.1 | | 9.00->6.33 | 32->34 | 194->137 | 38->46 | 357->344 | 8 | 11 |
  | 07 | 0.05 | 136->132 | 3.48->3.22 | 13->14 | 38->38 | 22->25 | 366->319 | 4 (2 curved 7+) | 15 |
  | 07 | 0.08 | | 6.98->6.53 | 19->18 | 97->90 | 31->28 | 250->202 | 4 | 15 |
  | 07 | 0.1 | | 9.44->8.49 | 17->17 | 178->174 | 17->17 | 190->185 | 4 | 15 |
  | 08 | 0.05 | 103->95 | 1.34->1.09 | 5->7 | 62->45 | 12->22 | 464->419 | 8 | 8 |
  | 08 | 0.08 | | 2.50->1.85 | 2->3 | 22->12 | 4->12 | 357->334 | 8 | 8 |
  | 08 | 0.1 | | 2.58->2.54 | 2->7 | 2->42 | 8->19 | 274->237 | 6 (2) | 8 |
  | 09 | 0.05 | 275->239 | 11.79->13.73 | 153->260 | 1235->3289 | 169->245 | 817->607 | 21 (9) | 20 |
  | 09 | 0.08 | | 14.81->15.10 | 112->156 | 1049->1581 | 125->148 | 578->575 | 25 (5) | 20 |
  | 09 | 0.1 | | 16.59->17.73 | 127->158 | 963->1397 | 119->148 | 579->543 | 23 (7) | 20 |
  | WaterBasin | 0.05/0.08/0.1 | 64->60 | 0 | 0 | 0 | 0 | 8->28/24/24 | 4 | 0 |

  "Refused": flagged flat but the search's own guard said no (border crossing itself in the plane, or every candidate
  folded), so the old fill ran. "Curved cut": `four_corners` saw a 5/6 patch bending over 35 degrees and cut it as
  before (counted over its repeated calls). Filling time on: under 1 s per model at 0.1, 2-18 s at 0.05 (TopoTest08 the
  slowest, 18 s, one patch 4 s); the search ranks unprojected and only the settled candidates touch the field.
  Sheets looked at:
  - 02: the hexagon face round the hole is no longer cut into diagonal wedges; both sides are even grids with no needle
    quads (off had two red needles). Clearly better.
  - 04: the triangular end faces of the prism stay whole and fill evenly; the red/magenta defects round the slots and
    the cylinder are the same layout problems as before (step 4). Somewhat better by numbers at every edge.
  - 06: fewer cuts on the base top; defects stay on the arches (curved, not the filler's). Better by bad and crossing.
  - 07: small gain. 08: better at 0.05/0.08, worse at 0.1 (crossing 2 -> 42, folded 8 -> 19).
  - 09: the plate's top patches round the bosses are filled whole, but the defects round the bosses (layout, step 4)
    get worse: crossings up 1.5 to 2.7 times. Keep it off there until the boss rings are fixed.
  - WaterBasin: the base plate's four corner patches (5 corners) fill as plain grids instead of wedge cuts; still 0 bad,
    0 flips, but 12-20 more irregular points (around the stem's foot), and 60 patches instead of 64.
  Verdict per model: on for 02, 04, 06, 07; neutral 01, 03, 05; mixed 08; off for 09; WaterBasin clean either way but
  more irregular points with it. So the node default stays off; the switch is ready for step 4's per-model work.
  Open: the 09 regression (find which whole patches the crossings sit in: `KIND sides=.. way=Some(4)` lines in the run
  `.txt`); WaterBasin's extra irregular points; 7+ curved patches still go to the n > 6 cut.
- Step 3 (exp-counts2), counts follow length. `solve` in `fill.rs`: no more union of opposite single-arc sides (one
  variable per arc, steps of 2 for whole sides as before). Four sides are broken (CONSTRAINT 30) only for odd sides or
  when no grid with transition rows fills them (`fills_four`: `takes_triangles || transitions`); opposite sides within
  `NEAR_EQUAL` = 15% in length get a soft `NUDGE` of 1.0 per two segments of difference (counted as "broken" so repair
  and the kicks act on it, but not in the BROKEN/COUNTS debug flags). 3/5/6 spokes, the `whole` switch rule,
  `even_totals`, ASPECT and the search are unchanged. Of 2505 opposite pairs within 15% (c3_off, all edges), 110 still differ.
  New always-on line `SPACING long_arcs short_arcs log_sd four_sided unequal_opposite` in `patches.rs` (measurement
  only; arcs under 2 edges left out). Runs (prebuilt test exe, GEODE_DBG_PATCH=1, so the debug flag was checked not to
  change results: c0_off == m1_off): `C:\Dev\shot\plan\c0_off`, `c0_on` (main) and `c3_off`, `c3_on` (this).
  Patch counts identical before/after on every model and edge; TILEFILL asked/taken the same.
  Before -> after, edge 0.08 (0.05 / 0.1 in brackets where the sign differs), switch off:

  | model | flipped | crossing | bad % | irregular | seg/target max | long arcs | log sd | unequal 4-sided |
  |---|---|---|---|---|---|---|---|---|
  | 01 | 0 | 0 | .14->.82 | 33->88 | 1.85->1.53 | 12->2 | .31->.16 | 2->10 of 21 |
  | 02 | 0 | 0 | .19->.76 (.63->.58; .35->3.49) | 72->302 | 2.31->1.57 | 35->12 | .30->.16 | 0->45 of 63 |
  | 03 | 0 | 0 | .33->.68 (.48->.42) | 74->274 | 2.18->1.20 | 8->0 | .19->.09 | 0->24 of 24 |
  | 04 | 123->118 | 302->133 | 7.52->5.76 | 830->1452 | 7.20->1.66 | 73->9 | .38->.15 | 3->88 of 97 |
  | 05 | 0 (0.05: 0->1) | 2->0 (0.05: 0->13) | 3.95->4.77 | 95->316 | 4.20->1.37 | 42->0 | .46->.14 | 4->31 of 45 |
  | 06 | 30 (0.05: 68->47) | 140->178 (0.05: 488->250) | 7.50->6.49 | 433->985 | 4.58->2.12 | 90->8 | .47->.13 | 22->84 of 133 |
  | 07 | 0->2 (0.05: 1->0) | 4->10 | 1.16->1.84 (0.05, 0.1 better) | 173->362 | 2.89->2.37 | 48->9 | .28->.15 | 3->40 of 99 |
  | 08 | 0 | 0 | 2.90->0.61 | 382->811 | 3.65->1.60 | 67->7 | .39->.13 | 5->56 of 86 |
  | 09 | 112->83 | 1049->507 | 14.81->14.42 | 578->900 | 3.27->2.25 | 34->9 | .37->.23 | 34->103 of 225 |
  | WaterBasin | 0 | 0 | 0->1.62 (0.35, 1.94) | 8->220 | 2.03->1.83 | 18->2 | .34->.10 | 0->16 of 60 |

  Switch on (GEODE_TILE_FILL=1), 0.08: 01-05 as off; 06 flipped 35->23, crossing 107->118, bad 5.76->4.86; 07 0->2,
  0->10, 1.09->1.71; 08 0/0, bad 1.30->0.31 (0.1: flipped 3->0, crossing 25->0); 09 flipped 156->82, crossing
  1581->769, bad 15.10->13.75; **WaterBasin 0/0, bad 0.00 (0.05: 0.14), irregular 24->112**: the tile filler fills the
  base plate's corner patches as plain grids, so the kites below do not occur there.
  Seen in the sheets: spacing is even everywhere; 07's cylinder cap is round again (was a coarse polygon); 04's big
  stretched/flipped regions are gone, defects are smaller and scattered; 09's rings round the bosses are a little
  better. New: transition-row notches on every rounded rim (03 caps, WaterBasin lip), red quads on 02's hole wall and
  01's thin rounded-edge strip, and (switch off) WaterBasin's plate top is a mess of transition rows.
  **Conflict, not solved in `solve`:** with the current templates the length rule makes WaterBasin (switch off) bad
  0 -> 0.35/1.62/1.94. Its plate patches are genuine 2:1 trapezoids in both directions (lengths 3.5/8.1 and 3.75/7.0),
  so no rule-following count avoids it. Main should not take this default with the switch off until the fill handles it.
  **For the fill track** (unequal 4-sided patches at 0.08 over all ten models, switch off; max corner deviation from 90):
  - both pairs unequal ("kites", long sides adjacent): 202 patches, 137 over 60 degrees. Transition rows cascade in two
    directions. E.g. WaterBasin 603183 [2,4,8,8], 04 532428 [2,2,4,4], 06 435626 [8,14,14,4], 09 452173 [6,4,2,10].
  - plain trapezoids: 214 patches, 67 over 60. Worst where the short side is tiny against its opposite: 05 113908
    [10,2,12,16] holds 05's flip at 0.05 (16 narrowing to 2 in 10 rows); 06 435718 [8,2,8,4]; 09 452345 [6,8,6,14].
  - strips 2 high with a transition: 81 patches, 35 over 60. A row inside a two-row strip (WaterBasin lip 343791
    [2,14,2,10], 04 152612 [2,18,2,20], 01 10740 [2,2,2,4], 07 518614 [4,2,2,2], 06 435575 [2,4,2,12]).
  - 07's 2 new flips (0.08, 0.1) are in the tiny patches 518603/518614/518615 at the left saddle, which went from
    [2,2,2,2]/[4,2,4,2] to [4,2,2,2]/[2,4,4,6]: transitions in 2x2 patches.
  - 04: total flips down, but 95-166 of them now sit in transition-row patches on curved faces.
  - 06 at 0.08: crossings 140->178 sit in 3-sided wedges (way 3, flipped 3->9) and transition rows (1->6).
  Odd sides from `even_totals` still exist (07 390811 [1,9,2,8]), as before.
  Equal pairs got cleaner (max shear mean 33 -> 18). Total test time per model about the same (overlapping runs).
- Repeat and mirror copies (exp-repeats, harness `rep_on` vs `c3_on`, GEODE_TILE_FILL=1). **What was wrong:** a linear
  repeat was one primitive at the array's centre (`complicated`), so `face_and_axis_sides` measured every copy from the
  middle of the array: TopoTest04's six slots (cube 2x1x3, steps 1.5/0.95) got faces by `|q|-h` from the origin and
  one constant side per copy, and each slot wall became one big patch. Radial copies were picked by `rough_distance`
  (nearest centre), mirrors inside groups were reflected about the assembly's origin. **Now:**
  `LayerField::shape_copy` / `Shape::local` port the shader's `shape_local` line for line (fold sign with smooth_abs,
  clamped linear cell with odd cells reflected, the nearer of the two radial candidates by brush distance), and
  `primitives_with_polygons` lists every copy with its own frame and `copy` number (linear copies too; mirrors reflect
  in the parent's frame). `shape_label` (patches.rs) takes the owner's copy by that number and cuts in that copy's
  frame (`face_and_axis_sides(s, q * scale)`); no nearest-copy search, nothing scaled by the edge. `complicated` is
  unchanged, so the other quad methods still skip linear repeats. Shader: `patch_color` split into `patch_label` (shape,
  copy, face, sides) and a hash of the four in turn; the old packed key (`copy*64 + face*8 + sides + tile*65536`)
  overlapped once a polygon face reached 8 or a copy number 1024 (04's copies go to 15384), so two patches could share a
  colour. Every preview colour changes with the new hash. `cs_eval` mode 4 returns the label.
  Tests: `every_copy_has_the_frame_its_points_are_measured_in` (CPU: each listed copy's frame gives `shape_copy`'s
  coordinates; linear, radial, mirrored, in a turned scaled group), `the_patch_view_labels_are_the_patch_builders`
  (GPU vs CPU label partition at 8000 surface points of a scene with a linear repeat cut through a prism, a radial
  repeat, a mirror with blend 0.3 and a mirrored repeat in a turned, scaled group: 0 differ; with the copy choice
  removed 3180 differ) and `the_patch_view_labels_of_a_file_are_the_patch_builders` (ignored, GEODE_SDF): 0 differ on
  TopoTest04, 06, 09, TopoChallenge, ToriiGate, ZenBridge. Left: copy ids collide at 32+ copies per axis (as before, CPU
  and GPU alike); inside a mirror's blend band the copy frame (used by the plane split) is the plain reflection.

  | model | patches | flipped 0.05/0.08/0.1 | crossing | bad % |
  |---|---|---|---|---|
  | 01, 02, 03, 05, 07, 08, WaterBasin | same | same | same | same (identical tables) |
  | 04 | 138 -> 213 | 244/118/92 -> 1018/590/465 | 338/135/67 -> 15555/8764/6359 | 6.19/5.53/7.21 -> 10.18/13.81/14.81 |
  | 06 | 145 -> 142 | 27/23/20 -> 44/34/36 | 112/118/118 -> 273/229/225 | 2.49/4.86/5.73 -> 2.89/5.80/7.70 |
  | 09 | 239 -> 240 | 113/82/69 -> 109/85/74 | 1088/769/525 -> 1022/800/547 | 10.33/13.75/15.30 -> 9.24/13.91/15.10 |

  Open 0 and multi 0 everywhere; patch counts equal at all three edges. Sheets: 04's slot walls are now cut in
  quarters by each slot's own axis planes, as the Composer shows them; 06's arch faces are clean quadrants (were
  diagonal wedges from the wrong copy); 09 barely changes (its radial copies were mostly right already).
  **Not avoidable here, new flips on 04 and 06:** the layout is now the faithful one, and it is harder to fill. On 04
  most flips (about 470 of 590 at 0.08) sit in 5- and 6-sided flat patches of the prism's bottom bars around the six
  through-holes, which now border per-copy wall quarters; the tile filler refused 11 of 15 such patches and the old
  fill (way 2) took them. The fill charts orient themselves (`chart` flips a clockwise uv), so the reflected frames of odd
  cells are not the cause. This is the hole/boss ring rule (step 4, exp-rings), not a label problem.
- Step 4, first item (exp-rings, WIP, paused for the usage limit): **rings and grids on flat faces with footprints**
  (`src/quadfield/patches/rings.rs`, wired into `run` as a refinement of the label; `GEODE_OFF=rings` turns it off).
  Rule: a flat face (80% of its area within 10 degrees of its mean normal; any primitive but sphere and tube) whose
  label region has inner border loops (holes, recesses, boss footprints; half width at least 4 proxy triangles) gets
  - a ring per footprint: points within `width` of the (smoothed) rim, in the face plane; width = min(0.5 x half width,
    0.3 x gap to the nearest other footprint, 0.3 x gap to the face's outer border); no ring under 2 proxy triangles or
    under 0.15 x half width (a ring squeezed by a near edge: TopoTest07's box faces). Geometry only, never the edge.
  - ring pieces = the cutter's own wall patches continued outward (its `face_and_axis_sides` at the point, with its axis
    nearest the face normal set to 0): a round hole gets 4 pieces cut by its own axis lines, a hexagon or a box one per
    wall patch, each 4-sided. (Differs from "cut by the hole's axis lines" for non-round cutters on purpose: axis
    quarters of a hexagon ring would have 5-6 corners.)
  - the rest: cells between lines along the face's own axes (the axis the face normal is least along, and its cross):
    the host's middle planes and stretch tiles where they cross the face straight, plus a line per footprint centre;
    footprint lines whose ring reaches overlap merge (to the host's own line if one is in the run, else the mean).
    Rings are above the grid. Bits: ring `1<<31 | index<<24 | cutter face<<16 | cutter sides`, cell `1<<30 | row<<20 |
    column<<9 | own sides`; `fold`'s place key then keeps rings and cells apart.
  - Not detected: footprints that break through the face's outer border (notches; 02's hole, 04's slots on the prism
    walls), so 02 and 04 are unchanged. The Composer preview does not show rings or grid (it has no rims); documented in
    rings.rs.
  Measured (harness `r_on` / `r_off` vs `c3_on` / `c3_off`, all three edges, before the 0.15 thin-ring cutoff):
  01, 02, 03, 04, 05, 08 identical. On: 06 145->152 patches, flipped 27/23/20 -> 1/0/1, crossing 112/118/118 -> 3/0/26,
  bad 2.49/4.86/5.73 -> 0.77/1.68/2.44; 09 239->343, flipped 113/82/69 -> 3/2/8, crossing 1088/769/525 -> 1/1/1,
  bad 10.3/13.8/15.3 -> 2.2/5.3/6.7 (closed: open 0, multi 0); WaterBasin 60->68, 0 flips, bad 0.14/0/0 -> 0/0/0 (stem
  ring in 4 pieces, the 4 corner cuts to the circle kept); 07 136->157, bad .92/1.71/1.73 -> 1.40/1.67/3.44, flipped
  2/2/2 -> 2/4/2. Off: 06 and 09 as much better, WaterBasin bad 0.35/1.62/1.94 -> 0.59/0.83/1.26, 07 a little worse.
  With the 0.15 cutoff (07 only, on): 145 patches, bad 0.80/1.68/1.90, flipped 2/2/2, crossing 6/10/9: back to c3.
  Left: re-run the full harness with the cutoff (r2_on, r2_off), look at the 06/09/WaterBasin sheets again, notches
  (02, 04), unit test `a_box_with_two_holes_gets_ring_patches_and_a_grid` passes, `cargo test --release quadfield` passed
  before the cutoff.
- Step 4 rings, final measurement (harness `r2_on` with GEODE_TILE_FILL=1 and `r2_off`, 0.15 cutoff in): 01, 02, 03, 04,
  05, 08 identical to c3; 06, 09, WaterBasin as in `r_on`/`r_off` above (the cutoff only touches 07). 07 on: 136->145
  patches, flipped 2/2/2, crossing 6/10/9 (same as c3), bad 0.92/1.71/1.73 -> 0.80/1.68/1.90; off: 140->149, 0.05
  flipped 0->2 and crossing 2->6, bad 0.93/1.84/1.76 -> 0.85/1.80/2.01. Patch counts equal across edges everywhere.
  `cargo test --release quadfield` passes (45).
  Sheets (on): 09's top is a grid of cells with a ring round every nut (no fan of diagonal triangles); red is left at the
  four recesses next to the plate's rounded rim and a few boss foot corners. 06's base top is clean round the arch feet;
  its defects are now all on the arches. WaterBasin keeps the stem ring in 4 pieces and fills the plate quadrants whole,
  bad 0, flipped 0.
  **Not done: footprints through a face's outer border (notches; 02's hole, 04's slots).** Approach: also take the rim
  chains on the face's outer loop that border another shape (not the host), with that shape's centre inside the face's
  extent; ring = points within the width of that open rim chain, clipped by the face (no edge term in the width, as the
  edge clearance is 0); ring pieces from the cutter's walls as for holes; the same cutter's width shared by every face
  it notches, so rings on the two faces meet at the edge. For 04 the slots lie on slanted prism walls: the face frame
  already handles that (u = the prism's Z, v = across the wall). 02's hole is in a polygon side face and is already
  clean with the tile filler, so check it does not get worse.
- Fill work for unequal 4-sided patches (exp-uneven), **status: WIP, paused for the usage limit**.
  Done (fill.rs, tile.rs; patches.rs only computes `patch_bend` for 3+ sides and keeps the TILEFILL_BEND counts 5+):
  - `plan(s, style, turn)`: the transition plan of `transitions` with rows `Stacked` (as before) or `Spread` (each row's
    count on a straight line from the long side to the short, `spread_rows`), and any first pair. `transitions` stays the
    feasibility test, so `solve` and all counts are unchanged (SIDES lines identical to c3).
  - `Quads::four_best`: four sides with unequal opposite counts are built every way `plan` has (and moved corners,
    which pays `moved_penalty` 1.0 in mean squareness, so it only wins when every transition plan folds), the squarest
    before smoothing kept. Off with `GEODE_OLD_TEMPLATES=1`. Moved corners without the penalty made 01 bad .13->.63.
  - The searched filler also takes flat 4-sided patches with unequal opposite counts (after the wedge test, not with
    triangles); the templates of `plan` and moved corners are candidates too and win unless a search fill beats them by
    `TEMPLATE_MARGIN` 3 points. Off with `GEODE_TILE_FOUR=0`. New line `TILEFILL4 flat_unequal taken template_won`.
  - 3-sided patches through the filler (`GEODE_TILE_THREE=1`): measured at 0.08, no gain (bad equal within .05, irregular
    +2 to +33): left off.
  - tile_fill is ON by default (user decision): Options, Quad Mesh node default; `GEODE_TILE_FILL=0` turns it off.
  - Unit test `a_kite_fills_without_folds_and_a_two_row_strip_spreads_its_rows` (kites, 2-row strip, trapezoid, and plan
    feasible exactly when transitions is).
  Measured (prebuilt exe C:/Dev/target-uneven/h_final.exe, script `C:\Dev\shot\plan\u_tools\run_exe.sh`, runs `u_on`,
  `u_off`; compare with `u_tools/cmp.py c3_on u_on`). On vs c3_on: bad down on every model and edge, crossings and folds
  down or equal, irregular points down (07 321->253, 08 591->402 at 0.08); flips: 05 1->0, 06 27/23/20->14/20/14,
  07 0.1 2->0, 09 about equal, WaterBasin clean (bad 0.13/0/0, irregular 164/120/107). **Exception: 04 flipped 244->307
  at 0.05 (92->96 at 0.1).** Traced: the extra flips are in thin curved strips with transitions, e.g. 152612 [4,30,2,32]
  44->74 flipped of 66->96 quads, 269541 [4,32,2,26] 46->64, 532405/532410 (+7, +8): `Spread` puts rows across the whole
  length of a strip whose layout already folds; the pre-smoothing squareness does not see it.
  Left: fix the 04 regression (candidate: score variants after a short settle with the surface normal, or no `Spread`
  for strips under 4 rows on curved patches), curved 4-sided parametrisation (not tried), sheets look (02, 07, 08,
  WaterBasin checked at 0.08: cleaner than c3_on; 01 strip still red, rim lip notches on WaterBasin still there), final log.
- Unequal 4-sided fill, final (exp-uneven, harness run `C:\Dev\shot\plan\u_final`, exe `C:/Dev/target-uneven/h_final3.exe`,
  switch on as the default; `u_tools/cmp.py c3_on u_final`).
  The 04 regression at 0.05 (244 -> 307 flips) came from `Rows::Spread` in long thin curved strips that fold anyway
  (152612 [4,30,2,32], 269541 [4,32,2,26], 532405 [12,4,18,2], 532410 [18,4,10,2]: nearly every quad flipped with any
  template, and spread rows add quads). Tried, in order:
  1. no spread in curved strips under 4 rows (across the rows only): 269. Not enough: the spread ran along the other pair.
  2. judge each template after 20 settle rounds on the surface (`GEODE_SETTLE_ROUNDS`): 297-307. Failed: the patches
     fold whatever the settle, so the ranking does not change; the global smoothing and repair decide.
  3. count folded quads by number too (`GEODE_FOLDED_WEIGHT`): 285. Failed for the same reason, and it hurt 01.
  4. no spread on any curved patch: 241, but 01, 03, 05 lost most of their gain (03 0.1 bad 1.90 -> 1.96).
  5. kept: no spread in long thin curved strips (one pair under `THIN_STRIP` 4 segments, the other `LONG_STRIP` 10 or
     more; `GEODE_THIN_RULE`, default 4). Settle 0 and folded weight 0 by default (both kept as measuring switches).
  c3_on -> u_final (0.05 / 0.08 / 0.1): flipped 04 244/118/92 -> 241/121/95, 05 1/0/0 -> 0/0/0, 06 27/23/20 -> 14/20/14,
  07 2/2/2 -> 2/2/0, 09 113/82/69 -> 111/79/69, all others 0. Bad %: 01 .48/.82/1.58 -> 0/.25/1.79, 02 .12/.29/1.28 -> 0/0/0,
  03 .42/.68/1.90 -> .17/.28/.93, 04 6.19/5.53/7.21 -> 5.53/4.72/5.93, 05 3.52/4.77/6.06 -> 2.56/3.21/5.75,
  06 2.49/4.86/5.73 -> 1.84/3.49/4.73, 07 .92/1.71/1.73 -> .93/1.29/1.47, 08 .17/.31/.63 -> .12/.12/.27,
  09 10.3/13.8/15.3 -> 8.9/12.7/14.4, WaterBasin .14/0/0 -> .13/0/0 (flipped 0, irregular 164/120/107). Crossings down or
  equal everywhere except 09 0.08/0.1 (+5, +3); irregular points down on every model but WaterBasin 0.08 (112 -> 120).
  Every run closed (open 0, multi 0).
  **Not met: 04 gains 3 flips at 0.08 and 0.1** (all its flips sit in strips whose layout folds; step 4), and 01's bad at
  0.1 is 1.58 -> 1.79 (two quads on the thin rounded-edge strip). 07 0.05 bad .92 -> .93.
  Sheets (0.08): 02 has no red quad left, 07 clearly fewer red quads, 06 fewer reds on the arches, 08 clean,
  WaterBasin clean (its lip still has transition notches), 03's transition units moved off the cap rims into the side
  faces, 04 about the same amount of red (moved: more on the left slot's sloped face, less on the post and right
  side), 01's thin strip still red. 09 is closed; its defects are the layout's.

## State at main cf3a707 (harness m3; tile_fill on by default; rings, repeat copies and uneven fills merged)
- **Clean by the numbers (0 flipped, crossing and folded at every edge):** 01, 02, 03, 05, 06, 08 and WaterBasin.
- **Nearly clean:**
  - 07: 0-2 flipped, 6-10 crossing pairs.
  - 09: closed, 2-8 flipped, which meets its "closed only" bar.
- **Bad:** 04, with 465-987 flipped. The repeat-copies fix gives its slots the true layout, but the slots run through face edges. Agent on exp-t04.
- Visual:
  - 06 looks good. Only a few red quads remain where the ring corners meet at the arch feet.
  - 05 is closed and clean by the numbers, but has needle quads along the blend borders of the smooth shapes (bad 2.6-5.8%).
  - 02, 08 and WaterBasin are clean.
- Step 4, footprints through a face's edge and bars between footprints (exp-t04, harness `C:\Dev\shot\plan\t04_d`, exe-based
  `u_tools/run_exe.sh` with a copied test exe; baseline `m3` = main cf3a707, tile_fill on). Code: `src/quadfield/patches/rings.rs`.
  **Why rings never fired on 04:** its prism walls and bottom failed the flatness test (72% and 79% flat against 80%): the 0.1
  rounding in the 44-degree wedges eats a quarter of each face. And even when detected, the slots get ring width 0 (bars of
  0.115 to the edge, 0.4 between slots), so extending rings could not help.
  **Why the tile filler refused 11 of 15:** all refusals (now logged with `GEODE_TILE_DEBUG=1`, one line per reason) were
  "every candidate folds", on thin bars two quads wide with an extra corner, e.g. [2,20,18,2,36], [2,12,2,24,28]: a
  5/6-sided bar two rows high has no fill without folds. 470 of the 591 flips (0.08) were in them (way 2, 5/6 sides).
  Rules added:
  1. Planar faces by construction (box, prism, polygon faces, cylinder caps) are flat at 50% (others still 80%).
  2. A ring continues one cutter's walls: a footprint whose rim is under 90% one shape copy's gets no ring (04's bottom
     middle footprint is two slot copies plus the post).
  3. **Bars:** a footprint without a ring gets no centre line; instead each border of the neighbours' own patches that
     reaches its rim (read from the triangle labels just outside the rim; label runs under 3 proxy triangles are noise) is
     continued straight across the face: along both face axes where the rim turns (a box corner, at its 45-degree point),
     across the rim where it runs straight. Lines within 0.25 x the smallest footprint half width are one (a real border
     point, never a mean; a host line wins), and a footprint's own middle line gives way to a host line that crosses that
     footprint (as a ring's middle does: without this TopoTest07's hole face got a sliver band 0.09 beside its tile line).
  4. **Notches** (outline stretches along other shapes, bounded by the host's own faces at both ends, under half the outline,
     not specks): their borders are continued the same way, on faces that also have footprints inside (04's post notch
     on the walls).
  Tried and dropped: (a) notch-only faces qualifying too: TopoTest01's corner scoop then cut its faces into thin bands along
  the rounded edges (28 -> 35 patches, bad 0 -> .05); 04 does not need it. (b) For 04's remaining flips, a strong `solve`
  nudge to equal long sides in strips under 4 rows: counts became equal ([2,18,2,18], plain grids) and the same strips still
  flipped (27 of 36 quads), 106 -> 102. Those strips are the post's chisel top rounded edges (round 0.05, blend 0.162
  groove): their folds come from the strip's geometry, not from transitions, so the counts rule was left alone. The
  strips cut (c) was not needed for 04's slots: the bars now come out 4-sided by construction.
  Tests: `a_notch_through_a_faces_edge_continues_its_walls_across_the_bars` (slab with a slot too near an edge for a ring
  and a notch through its end: the bars are 4-sided and end where the walls do), `rim_lines_snap_to_real_points_and_short_label_runs_are_noise`.
  `cargo test --release quadfield` 48 passed.
  m3 -> t04_d (0.05 / 0.08 / 0.1):

  | model | patches | flipped | crossing | folded | bad % |
  |---|---|---|---|---|---|
  | 04 | 213 -> 254 | 987/591/465 -> 171/106/85 | 15425/8777/6410 -> 0/0/0 | 601/426/372 -> 1/1/0 | 8.93/12.40/13.54 -> 1.42/1.34/1.14 |
  | 06 | 158 -> 152 | 0 | 0 | 0 | .30/.32/.73 -> .01/.00/.03 |
  | 01, 02, 03, 05, 07, 08, 09, WaterBasin | identical tables | | | | |

  04 is under the pre-repeats level (244/118/92), closed (open 0, multi 0), patch count equal at every edge.
  Sheets: 04's bottom (seen from below, GEODE_PITCH=-0.9) is an orderly grid: every bar between the six through-holes and
  along the edges is a 4-sided strip cut where the slot walls are; the walls' bars along the ridge and the bottom edge are
  cut likewise. Red left on 04: the post (its foot where the cylinder meets the walls, and the chisel top's thin rounded
  edges, where all remaining flips are: 4 strips at 0.08). 06's red slivers round the arch feet are gone.
  Checked on the final build (b3461d1, `t04_dev\fin05*`): the from-below view at 0.05 is the same orderly bottom grid; the
  top flip patches at 0.05 (167684 [4,30,2,32] 44, 279567 [4,32,2,26] 44, 542436/542443 32/30) are all the post's chisel
  strips, as at 0.08. Some red (bad, not flipped) quads remain on the prism's rounded end edge by the cap. **Open:** (c),
  the thin curved strips on the post's chisel top (they fold even as plain grids); a ring clipped by the face for notches
  (not built: notches get continued lines instead, only on faces that also have footprints inside).
  Measured with `u_tools/run_exe.sh` on a copied test exe (not run_all.sh, so the code could change during runs); eight
  models came out byte-identical to m3, so the two harnesses agree. `t04_d` is the run of record (`t04_a` older build,
  `t04_c` corrupted by two runs writing at once).
- Step 6, TopoChallenge hotspot (1), the groove across the big disc (exp-groove, harness `C:\Dev\shot\plan\g_depth` and
  `g_depth_tc`, exe-based `u_tools/run_exe.sh` on the copied test exe `C:/Dev/target-groove/g_depth.exe`; close-ups in
  `C:\Dev\shot\plan\g_dev`: `base05crop*` before, `a05crop*` after, `zoom_*`).
  **What the layout did there.** The groove is a `deboss` box (shape 5, two linear copies at z = +-0.91, one per disc face):
  the floor is the disc's own surface moved in by the mode's depth (0.055), and the walls are only that tall. The owner rule
  gives the floor to the disc. The disc's cap plane lies half its round width (0.0445) under the cap, so the floor (0.055
  under it) was labelled the **side** face (0, 0) across the whole cap, and one floor patch ran from the groove's end over
  the rounded rim and down the side: an L-shaped strip of four corners, one at the bend ([10, 10, 2, 16], angles 89/124/97/87),
  filled with transition rows that fold: patches 481573 / 515205 at 0.05 held 28 bad and 5 flipped quads, and the same on the
  back face. The walls (fold already joins the strip the groove box's own middle plane cuts off them) were fine.
  **Rule:** a surface inside its owner's own (its brush distance negative there, as on a deboss floor) is cut as on the owner
  shrunk by that depth: the cap plane moves in by the depth and the round width narrows by it
  (`Primitive::is_on_cap_at`, `cap_offset_at`, `polygon_face_at`, `face_and_axis_sides_at`; `shape_label` takes the
  depth from `LayerField::shape_copy_and_distance`). The Composer's `patch_label` does the same (`brush_distance` at the
  copy's coordinates), so the patch view still matches: 0 of 8000 points differ in the GPU test, whose scene now has a slot
  debossed across a cylinder's cap and through its side (16 + 16 differ with the shader rule taken out); TopoChallenge's
  file check passes. Geometry only; the edge plays no part. Points outside their owner (an emboss top) are left as they were.
  Now the floor under the cap is cap, split by the disc's own axis planes; down the side it is side; each 3- or 4-sided.
  Test `a_deboss_floor_is_cut_where_its_hosts_cap_and_side_are` (fails without the rule). `cargo test --release quadfield` 49 passed.
  TopoChallenge, tc1 -> g_depth_tc (edge 0.05 / 0.1): patches 345 -> 352 (equal at both edges), flipped 18 / 5 -> 6 / 1,
  crossing 34 / 16 -> 31 / 16, folded 20 / 8 -> 14 / 2, bad 3.72 / 8.09 -> 3.02 / 7.07; closed, all quads.
  TopoTests and WaterBasin (g_depth vs m3 + the 04 fix): identical tables except 04: flipped 171/106/85 and crossing 0 as
  before, bad 1.42/1.34/1.14 -> 1.43/1.34/1.16 (one or two quads), irregular 1050/654/509 -> 1063/655/511, patches 254.
  **Not met literally ("no worse"): 04's bad share is up by 0.01 and 0.02 at 0.05 and 0.1.** A few of its rim lines moved by
  about 0.005; 04 has a deboss (strength 0.095), whose floor the rule relabels, but the moved quads were not traced.
  TopoChallenge crossings at 0.1 stay 16: none are in the grooves (no magenta there), they are elsewhere on the model.
  Seen: both grooves are orderly at 0.05: no flips in any groove patch, one or two bad (red) quads per groove where the wall
  meets the rim end; at 0.1 a few red quads on the bottom wall, a strip 0.055 tall (half an edge), at its two ends.
  Left, not done:
  - **Against "junctions are never corners":** the lower floor half of each groove is cut once more, diagonally (bad 0): it
    has five corners, because the groove box's stretch tile line (x = 0.775) meets the wall 0.015 from the floor's own
    cap/side corner, and that T-junction counts as a corner where the border bends over the rounded rim. Not changed: corner finding by the turn in the surface's tangent plane
    would drop it, but many patches that wrap a rounded edge get their corners from that 3D bend; widening the merge of
    nearby turns would strip the end corners of strips narrower than the window (not tried, both global).
  - A 3-quad speck on one wall where the groove's middle plane (z = 0.91, 0.018 under the cap) meets the tile line.
  - The disc's side quadrant beside each groove exit (542986, angles 23 and 34 degrees, 5 bad) is pinched between the groove
    and the polygon on top; it was like that before. The rings/bars rule does not run on curved faces.
- Step 6, TopoChallenge hotspot (2), the slot field (exp-pockets; harness `C:\Dev\shot\plan\p_final` and `p_final_tc`,
  exe-based `u_tools/run_exe.sh` on the copied test exe `C:/Dev/target-pockets/p_d.exe`; close-ups in `C:\Dev\shot\plan\p_dev`:
  `base_*`/`basef_*` before, `c_*`, `d_*` after, `focus_*`, `slot_*`, `emboss_*`; new picture switch below).
  **What the field is:** the box sub at `path [7]` (primitive copies 11 to 14), a box sub with round 0.98 and a 2 x 2 linear repeat, cut 0.05 into the wall
  of the notch (shape 7, face +x): four slots 0.3 long and 0.05 wide whose round edges fill their width (round 0.0245 against
  a half width of 0.025), so the slot is a trough with a half-round floor and round ends.
  **What the layout did there**, two causes:
  1. The box face rule (furthest out of |q| - h) cut each trough lengthwise into a floor band (+-45 degrees of the half
     round) and two wall bands, the floor quartered by the slot's middle planes. With the ends round too, each floor
     quarter is a needle (three corners, its tip at the slot's end): 4 per slot, 3 to 5 bad quads each, the red fans
     inside every slot. The bands have no flat part at all: they are only the rounding between the slot's two long walls.
  2. The wall's rings rule treated the two rows of the same slots differently: the lower row measured a half width of
     0.033 on the triangles, the upper 0.031, against the speck limit of 4 proxy triangles (0.0328). The lower row got rings
     0.017 wide (they pass `LEAST_RING` by 0.0001), slivers along the slots; the upper row was no footprint at all, so its
     quadrants had holes and the plane split cut them into thin vertical strips (the tangle in the picture).
  **Rules:**
  1. A box whose round edges fill an axis (edge round at least `FULL_ROUND` = 0.9 of its half extent there, measured on the box
     shrunk by a deboss depth; the cap axis of a stretched box left out) has only the faces across that axis: the others have
     no flat part and are the rounding between them (`Primitive::fully_rounded_at`, `edge_round` is the box's own edge round,
     not the vertical bevel). A slot's inside is then 4 patches: each long wall continued round the half-round floor to its
     middle line and round half of each end, split by the slot's middle plane along its length. The Composer's `patch_label`
     does the same (`FULL_ROUND` in composer_view.wgsl); the GPU test scene has a pill (95 of 8000 points differ with the
     shader rule taken out, 0 with it); the file check passes on TopoChallenge, 04, 06, 09 and WaterBasin.
  2. The copies of one cutter on a face are alike: a footprint is a speck only when every copy of its cutter on the face is
     one, and every copy gets a ring or none does (rings.rs). Here: four footprints, no rings, so the bars rule continues the
     slots' own borders (their middle planes) across the wall: a grid of lines through the slot rows and columns.
  3. Lines continued from rims closer than 2 proxy triangles are one (`LEAST_LINE_GAP`; was only 0.25 of the smallest
     footprint's half width, 0.0077 here): the two ends of a slot's middle plane came out 0.008 apart and made a sliver band
     across the wall. Tried first: `LINE_SNAP` 0.25 -> 0.5. It merged two real lines on TopoTest04's walls 0.136 apart (254 ->
     245 patches, bad 0.08 1.34 -> 1.35): dropped.
  Geometry only; the edge plays no part. Tests: `a_box_rounded_right_across_an_axis_has_only_the_faces_across_it`,
  `a_field_of_rounded_slots_is_cut_alike_and_each_slot_in_four` (fails with the face rule off: 12 patches in a slot),
  the GPU scene. `cargo test --release quadfield` 51 passed.
  Picture switches (tests.rs): `GEODE_FOCUS=x,y,z,r` draws only the faces near the point, filling the picture, seen from
  `GEODE_FOCUS_YAW` (radians; 1.5708 looks along +x); the ATTR lines now give each quad's position (`at [x, y, z]`). Rings
  debug: `GEODE_RINGS_DEBUG=1` (faces, loops, continued lines).
  **Measured.** TopoChallenge, g_depth_tc -> p_final_tc (edge 0.05 / 0.1): patches 352 -> 302 (equal at both edges), flipped
  6 / 1 -> 5 / 1, crossing 31 / 16 -> 23 / 9, folded 14 / 2 -> 10 / 2, bad 3.02 / 7.07 -> 2.07 / 6.32 %, irregular 932 / 756 ->
  824 / 620; closed, all quads. In the slot field itself (quads within 0.4 of (-0.2, -0.9, 0)): bad 75 -> 1, flipped 1 -> 0,
  crossings 8 -> 0 at 0.05; bad 67 -> 13 at 0.1. TopoTests and WaterBasin (p_final vs g_depth, all three edges): identical
  tables, irregular counts included.
  Seen (`p_dev\c_0.05q0.png`, `c_0.050.png`, `d_0.1q0.png`, `p_final_tc\*`): the wall is an even grid with lines through the
  slot rows and columns, each slot inside four quarter troughs filled as rows; one red quad left at 0.05 (the inner end of
  the upper +z slot). At 0.1 the slots (0.05 wide, half an edge) still get a red kite at each round end.
  **Where the rest are (all at 0.05: 23 crossings, 10 folds, 5 flips; at 0.1: 9, 2, 1): none in the slot field.** All sit on
  the emboss pad (shape 20, the box embossed 0.035 on the -x face of the body, face (0, 2, 7); its footprint gets no ring,
  0.035 from the edge): its bottom wall strip at y = -0.345, z = -0.07 to 0.09 (patches 197208 / 334572 at 0.1) and its
  upper -z corner at y = -0.1 to -0.15, z = -0.2 to -0.27. The pad's walls are strips 0.035 tall (the emboss depth), the
  outside case of the groove's short walls (`p_dev\emboss_0.1*.png`).
  Left: the two wall cells beside the left slots' inner ends are cut diagonally (5 corners, curved enough for the aimed
  cut), their mirror images on the right are not.

## 2026-12-18: edge-based fold and join, iso cuts, symmetry caps (unattended session)

Asked: collapse borders shorter than the edge; make the thin-strip fold depend on the edge; symmetry discards work; the
thin bridge in TopoChallenge; the diagonal cuts on TopoChallenge's disc. Harness: every TopoTest at 0.05 / 0.08 / 0.1, plus
TopoChallenge at 0.05 / 0.1 and TopoChallenge02 at 0.02 / 0.03 / 0.05. Canaries for quick rounds: TopoTest09 0.08 / 0.1,
TopoChallenge 0.1, TopoChallenge02 0.02 / 0.05.

**Landed (d545f02), on by default.** Symmetry: the mirror caps' patches are no longer filled and relaxed, only to be dropped
by the mirroring. Each is left as one face of its border. TopoChallenge (z) at 0.05: the mirrored half takes 12 s instead of
21 s (the whole model 19 s), with the same mesh. A fix with it: `fill` gave an unfilled patch no span, so every span after
it belonged to the wrong patch.

**Measured, left off (env switches, default 0).** With all of them off, the output is the same as main on every harness
row.
- `GEODE_ISO=1`, 5/6-corner and second cuts along the owner shape's axis planes (prov `cut-iso`). Changes TopoChallenge
  only: 282 -> 280 patches at 0.05, bad 4.14 -> 4.23 % at 0.1. In the pictures only the bore changes; the disc's diagonals
  stay. Most refusals are "0 crossings": the axis plane through the corner never reaches the opposite side.
- `GEODE_JOIN_EDGE=0.5`, merge junctions closer than half an edge. TopoChallenge 0.1 bad 4.23 -> 3.77; TopoChallenge02
  0.02 / 0.03 bad 4.00 / 3.41 -> 3.79 / 3.07. But TopoTest01 0.1 bad 0.45 -> 0.91, and TopoChallenge02 0.05 gets 5 flips and
  26 crossings (from 0 / 0).
- `GEODE_FOLD_EDGE=0.5`, fold patches narrower than half an edge, again after the corner cuts (the bend cut leaves the
  fig 1 sliver after the first fold). Neighbour rule: across any border (`GEODE_FOLD_STRICT=0`) it fixes fig 1
  (TopoChallenge02 0.02 bad 4.00 -> 1.24, crossings 36 -> 22). It wrecks TopoTest09 0.1: 332 -> 210 patches, 74 flips,
  1170 crossings. With the refold only (`GEODE_OFF=prefold`) it is still 48 flips and 500 crossings. Ranking same-face
  neighbours first (`GEODE_FOLD_RANK=1`) changes nothing there. Strict (same face and tile only) is safe on TopoTest09
  at 0.3 / 0.4 / 0.5 / 0.75 but does not help fig 1 (36 crossings stay). At 0.5 TopoChallenge02 0.05 gets 4 flips and
  24 crossings.
- Edge-based rules would also end "the patch count is the same at every edge".

Not done: the thin bridge (3); a rule for the disc's diagonals (4, 5).

## 2026-12-19: do the Quad Mesh settings still matter? (harness, exe after the 0.41.1 merge)

Each setting changed alone against the defaults (out/o_*), every TopoTest at 0.05/0.08/0.1, TopoChallenge, TopoChallenge02.

- merge narrower (`fold_narrow`) 0: worse nearly everywhere (TopoTest04 0.1 bad 0.06 -> 1.06, TopoTest09 0.1 3.85 -> 4.96).
  20: worse too (TopoTest01 0.05 bad 0.11 -> 2.42, 7 flips, 37 crossings; more patches on TopoTest04/09/TopoChallenge). 2.5 stays.
- cut long strips (`cut_strips`) off: mixed. Better on TopoTest09 (0.1 bad 3.85 -> 2.94) and TopoTest04 (fewer flips),
  worse on TopoTest07 (0.1 0.88 -> 1.75) and TopoChallenge. Stays a setting.
- fill 5+ sides whole (`tile_fill`) off: worse everywhere that changes (TopoTest09 0.1 bad 3.85 -> 6.44 and 9 flips,
  TopoChallenge02 0.03 3.41 -> 7.06). Never better: a candidate to drop as a setting.
- relax rounds 0: worse everywhere (TopoTest05 0.1 4.24 -> 6.08, TopoChallenge 0.1 4.14 -> 6.08). Never better.
- TopoTest04 has 88-169 flipped quads in the baseline itself.

## 2026-12-19: Scifi Panel Shapes 02 (Shell walls), unattended weekend session

The Shell minimum wall went from 2 cm to 1 mm. Its shelled body is a group Shell under a 13.6 group scale: a 1.4 cm wall
on a model about 30 units across, far under the proxy's cell (0.13 at resolution 420).

- Before: group Shells were not seen by the proxy resolution; at 1 mm the body vanished (0.3: 43 of 79 patches, the layer
  lost). With the old 2 cm walls: 266 patches, flipped 181, crossing 555.
- Now: a Shell wall thinner than 3 samples of the finest proxy (resolution 1000) is meshed that thick (0.178 here), and
  group Shells count for the resolution. The layout test measures against the same thickened surface.
  0.5: p 383, open 0, flip 104, bad 13.07, cross 445. 0.3: p 394, open 0, flip 121, bad 8.81, cross 538 (138 s).
  0.2: p 396, open 0, flip 200, bad 6.32, cross 939 (365 s). 0.1: p 399, open 0, flip 379, bad 3.75, cross 1757 (736 s).
- 0.1 ran out of memory before: the searched filler took flat patches of 200-275 border points. It now takes at most 160
  border segments (no harness change). The 0.1 fill still spends minutes on some 4-sided patches (transition rows and
  wedges): a speed follow-up.
- GEODE_SHELL_EDGE=1 (walls at least one edge): crossings 538 -> 290 and bad 8.8 -> 4.0 at 0.3, but 18 open. Off.
- TopoChallenge.sdf changed in the library at 02:43 (not by this session): its harness rows moved (0.1 p 279 -> 349),
  the same with the morning's exe.
