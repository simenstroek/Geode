# Unattended run plan (written 2026-12-08, branch `night-1209` from `main` at 2819cf7)

The new idea first (short sides with a triangle), then what the last runs left open. Sources: `docs/night-1208-plan.md`
("State at the end of the night"), `docs/quad-filler-plan.md` (open items), the user's notes below.

## The user's notes (2026-12-08)
- **Short sides and triangles.** Every side between two corners gets an even segment count (the "midpoint rule", the count
  solver in `src/quadfield/fill.rs`). A side about one target edge long then gets 2 segments, so edges much shorter than the
  target. Idea: let a short side take 1 segment; a patch whose total turns odd then needs a triangle. The filler may use a
  triangle only where it raises quality a lot: **the threshold is high**.
- **Holes:** not needed for now.
- **The game's triangle (joker) levels are not great**; their solves are of limited use for calibration.
- **Edge flow** is the real goal and is hard to put in numbers: internal edges aligned with border directions, 3- and 5-edge
  points where they disturb least, rectangular quads. The user judges it at a glance in pictures.
- Solves were fetched on 2026-12-08: 1314 in `E:\_TileGarden\data\solves` (1212 before). 211 levels, 13 with holes
  (skipped), 41 allow jokers.

## Phases
| | Work | Model | Depends on |
|---|---|---|---|
| 0 | Baselines and tooling | Haiku | - |
| 1 | Short sides with a triangle | Opus | 0 |
| 2 | Edge flow: a measure and a picture sheet for the user | Sonnet | 0 |
| 3 | Boat01 closed mesh and its slowdown | Opus | 0 (runs beside 1; different files, see below) |
| 4 | Crescents: arc counts by length | Opus | 1 (same file) |
| 5 | Small leftovers | Sonnet | 1, 3, 4 |
| 6 | Composer and Shift-click leftovers | Sonnet | any time (no quad files) |
| G | Final check and write-up | Sonnet | all |

**At most two Opus agents at once** (three agents together reached 97% of the 5-hour window in two hours last time).

### 0. Baselines and tooling (Haiku, then manager review)
- Build the test exe from `main` once, copy it to `target/scratch/n0.exe`; run `tools/topotests/run_all.sh` with
  `TOPO_EXE` into `target/topo-shots/n0`, and the targets (TopoChallenge 0.1/0.05, Boat01 0.1/0.05, Outfit 0.02, the env in
  `target/topo-shots/night-base/.runall.sh`) into `n0-t`. Bank and game levels with `target/d/bank.sh` and `game.sh`.
- Re-export the game levels from the new solves (`tools/fill_bank/game_levels.py`, read its header) so the scorer sees all
  1314 solves; record how many solves and levels count, and that joker solves (with triangles) are still skipped.
- Fix `tools/topotests/sheet.py` so it takes any edge, not only `*_0.08*`.
- Correct the "Debug switches that remain" list at the end of `docs/night-1208-plan.md` against `src/` (it lists filler
  switches that were removed, e.g. `GEODE_CLEAN`, `GEODE_CANON`, `GEODE_PRERANK`).

### 1. Short sides with a triangle (Opus; owns `src/quadfield/fill.rs`, `fill/**`, `fill_tests.rs`)
1. **Measure the problem first:** a harness line with the shortest edge / target edge (p1, p5) and the count of sides that
   got 2 segments while shorter than 1.3 target edges, per model.
2. **Count solver:** behind `GEODE_SHORT_ODD=1` (off at first), a side shorter than about 1.3 target edges may take 1
   segment when that lowers the spacing cost. First let the solver pair odd sides inside a patch (two odd sides keep the
   total even: no triangle); only a patch left odd gets a triangle.
3. **The filler with one triangle:** the patch is filled with exactly one triangle, placed by the short side's corner (or
   wherever the search finds least disruptive); quads only elsewhere.
4. **The high bar:** per patch, keep the triangle fill only if it beats the even-count fill clearly: no new bad, flipped or
   crossing quads, and a large gain in shortest-edge ratio or irregular points (set the margin from the data, write it
   down). Otherwise the patch goes back to the even count (which may need the neighbour's count back too: handle it in the
   solver, not after).
5. **Gate for default-on:** TopoTests flipped/crossing/folded not worse, bad sum not worse; TopoChallenge, Boat01, Outfit
   not worse; triangle count per model reported (expected small); pictures of the changed patches (the user judges flow).
   If it does not pass after two honest attempts, leave it off and record why.
6. Triangles must survive the rest of the pipeline: the mesh output, Subdivide, Auto UVs patches, OBJ export (check that a
   quad-dominant mesh with a few triangles is written and read back right; the Quad Mesh node already writes bent quads
   as two triangles, so the paths exist).

### 2. Edge flow (Sonnet; tools and tests only, no filler change)
- Write a candidate measure in a tool (e.g. `tools/fill_bank/flow.py`): per fill, the angle between each internal edge and
  the direction of the nearest border side (or the nearest border-parallel family), plus where the 3/5 points sit (distance
  to corners and to the border, in rows). Compute it for the Geode and the best human fill of every game level, and report
  how it relates to the game score and to irregular counts.
- Make a **blind picture sheet for the user**: 16 levels, each with two fills (Geode and best human) in random left/right
  order, drawn the same way (same orientation for both! the last sheet drew the human fill rotated, with corners in the wrong
  place), corners marked, irregular points marked; a key file with which side is which. Save as
  `docs/flow-rating/sheet_*.png` + `key.json`, and a one-line instruction for the user in the final report. Pick the levels
  so half are ones where the score says Geode is better and half human.

### 3. Boat01 (Opus; owns `src/quadfield/patches.rs`, `patches/**`, `src/sdf_mesh.rs`, `src/sdf_quads.rs`)
- **Closed mesh:** 4 twisted patches (Moebius strips where tilted slit boxes graze the 0.02 sail; open 18). Both builder
  fixes failed (cutting: open 22 -> 64; dissolving: a neighbour turns non-disk). New angle: fix it before the builder, in the
  proxy (a finer local sampling where a cut grazes a sheet, or treating the grazed sliver as part of the sail by snapping),
  or a two-patch dissolve that keeps both neighbours disks. Two honest attempts.
- **Slowdown:** Boat01 0.1 went 53 -> 79 s (proxy resolution 888 for the Shell walls, and patches filled that used to be open).
  Split the time by stage (`--timings`-style output of the test or `GEODE_PHASES`) and take the cheap wins (e.g. the
  resolution only near Shell parts, not the whole box).
- Gate as before (TopoTests, TopoChallenge, Outfit not worse).

### 4. Crescents (Opus, after 1, same files as 1)
The outfit's glove shoulder pads (bank ids 213794 / twin 162319): the outer arc's segments are about twice the inner arc's
(0.16x to 2.1x the mean). Let `fill::fill` count the facing arcs of a 3-sided crescent together, aiming at equal segment
length rather than equal counts. Gate on the outfit bank and the TopoTests. Two honest attempts.

### 5. Small leftovers (Sonnet; after 1, 3 and 4)
- TopoChallenge 0.05: 14 crossing pairs (unchanged for two runs): find where, report the cause, fix if small.
- Curved fill cap: 40 border points (bank keeps half its gain) vs 60 (more gain, TopoTest08 1.7x thread time): measure both
  on a quiet machine and pick by the rule "fill stage at most 1.5x of no curved fill".
- Round levels of the game (gap>5 53%): look at 6 of them with the picture tool and write down why.
- TopoTest04 0.05 flipped 169 on the thin groove strips: pictures, cause, fix if small.

### 6. Composer and Shift-click leftovers (Sonnet; any time)
- Composer: the register stack is not used by `surface_color` and `owner_shape`; measure whether it matters (patch view,
  colours on). A coarse prepass to cut march steps near silhouettes was not tried: measure one quick version with
  `bench_composer_view`; keep only a clear gain with the same picture.
- Shift-click (`src/fieldclip.rs`): kittest for the text-field paste path, and that Shift+click still multi-selects in the
  node graph and the composer outliner (it must only act over a value field).

### G. Final (Sonnet)
One exe from the last commit; TopoTests vs `n0`, the targets vs `n0-t`, bank, game levels; `cargo build --release`;
"State at the end" section in this file; update `docs/shape-quads-plan.md` "Current state" if numbers changed.

## Manager rules (survive compaction; follow them all run)
- The manager runs agents, checks each report against this plan, sends unfinished work back (SendMessage), starts the next
  phase. **Never ask the user anything, never stop early, never set a timer that waits for a clock time** (usage pauses
  excepted). The run ends when every phase is done or recorded as failed after two honest attempts.
- Usage: check `get_usage` about every 30-45 minutes while agents run. At about 85% of the 5-hour window, tell every agent
  to commit what passed and pause, then sleep (background) until `resetsAt` and resume them. Same at the weekly limit.
- Every background run: an estimate and a timed check at most 2x it; progress output. Overruns: investigate, kill **by PID**
  only processes you started; never kill geode.exe by name.
- One build folder (`E:\_Noiser\target`), no `CARGO_TARGET_DIR`, no worktrees. **File ownership is strict:** phase 1/4 own
  `fill*`; phase 3 owns `patches*`, `sdf_mesh.rs`, `sdf_quads.rs`; no one else edits those while an owner runs. Each agent
  commits only its own files (`git add <paths>`, for a shared file only its own hunks). Measure with copied exes
  (`target/scratch/<phase>_<n>.exe`) and compare only runs of the same exe or exes built back to back.
- Tests: only the area's (`cargo test --release quadfield`, `sdf_mesh`, `composer`, ...), never the full suite.
- Commits on `night-1209`, messages end `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. **No push, no merge, no
  release.** Never commit `E:\_NoiserML\opentopo.key`. The SDF library is read-only. Tile Garden (`E:\_TileGarden`) is read
  only: never commit or push there (a push deploys the live game); never read its `.env`. Back up and restore
  `%APPDATA%\Geode\data\app.ron` around any app launch.
- Quality gate for any quad change: TopoTests totals (bad, flipped, crossing, folded, sym=) not meaningfully worse than
  `n0`; TopoChallenge, Boat01, Outfit not worse than `n0-t`; pictures of changed patches looked at for flow, not only numbers.

## Log
- 2026-12-08 Plan written.
- 2026-12-08 Phase 6: composer bench (outfit, 1000x1000, colours on) 13.7 ms; surface_color stubbed out 11.9-13.5 (noise), owner_shape stubbed (patch view) 11.9-13.2 vs 13.7-14.0, march-only (shading cut after the hit) 11.5-11.8 ms: the march is ~85% of the frame, so the two array stacks are not worth moving and were left. Coarse prepass not tried (needs a new pass and texture; the changed step sequence cannot promise identical bytes). Added kittests: text-field shift-copy/paste, Shift+click off a field is left alone, Shift+click multi-selects nodes in the graph editor and in the composer outliner; all pass without a fieldclip change.
- 2026-12-08 Phase 6 prepass: quarter-resolution sphere-trace prepass (R32Float, each 4x4 block marched to where its cone is clear, full march seeded from it) tried twice (cone 20 px / step 0.85, then 8 px / 0.6): outfit 1000x1000 13.0-14.1 ms vs 12.2-13.5 without, no gain; picture differed on ~1% of bytes (up to 94/255). Reverted; the march cost sits in near-surface steps, not free flight.
- 2026-12-08 Phase 0 baseline (exe `target/scratch/n0.exe` from 2819cf7; tables in `target/topo-shots/n0/table.txt`, `n0-t/table.txt`). TopoTests 30 rows (10 models x 0.05/0.08/0.1): bad sum 20.24, flipped 372 (TopoTest04 169/112/88, TopoTest09 0.08 3), crossing 0, folded 12 (TopoTest09 0.08). Targets: TopoChallenge 0.1 crossing 4 (33 s), 0.05 crossing 14 (69 s); Boat01 0.1 open 18, flipped 30, crossing 96, folded 36 (111 s); Boat01 0.05 open 18, flipped 53, crossing 276 (130 s); Outfit 0.02 flipped 92, crossing 448, folded 78 (152 s). Bank: 2683 patches, bad 0.40%, flipped 284, crossing 3, wall 53 s. Game: 211 levels, 13 with holes, 198 exported; 1314 solve files = 1313 attempts, 1064 completed, 1023 quad-only used, 41 joker solves skipped (32 on the exported levels); 198/198 levels have a quad solve. Geode fills: gen_ribbon_01, _02, _06 come out with 0 quads (scored 0; `game_score` was crashing on them, now returns 0). By corner class (median gap / gap>5 / Geode score vs human, medians): 3: 0.9 / 13% / 61.1 vs 63.9; 4: 0.0 / 15% / 62.3 vs 62.0; 5: 0.2 / 20% / 61.9 vs 65.5; 6: 0.0 / 5% / 66.1 vs 62.2; 7+: -0.0 / 19% / 68.0 vs 68.4; round: 8.0 / 64% / 53.9 vs 67.6; all 198: 0.1 / 20% / 62.3 vs 65.0 (mean gap 2.7, gap>10 11%).
- 16:52 Manager: phase 0 done (03c7711), phase 6 done (a0a2744; no shader change, prepass failed twice). Phase 2 started (Sonnet). Phase 3 (Opus) waits for the 5-hour reset (61% now) so only one Opus runs.
- 2026-12-08 Phase 2: `tools/fill_bank/flow.py` (misalignment of internal edges to the nearest border side, folded 0-45 deg, area-weighted mean/p90; rows of 3/5 points to border and corner). 170 non-round levels: Geode misalign mean 12.2 vs human 11.9 deg; difference vs score gap r=0.17 (Spearman 0.12), vs irregular-count diff r=0.35; within a fill misalign vs score r=-0.8; sign agreement 53%. Blind sheets `docs/flow-rating/sheet_1.png`, `sheet_2.png`, `key.json` (8 Geode-clearly-better, 8 human-clearly-better by score; only 11 Geode-better levels with gap<=-5 exist).
- 2026-12-08 Phase 1 step 1 (a3c787e): `SHORTSIDES` (filler: patch sides, sides < 1.3 wanted edges, those given 2 segments; a shared side counts once per patch) and `EDGES` (harness: shortest edge / target, min p1 p5). Exe `p1_1`, tables equal to n0 (`target/topo-shots/p1m`, `p1m-t`). short2 / sides: TopoTest01 4-7/92, 02 4/200, 03 0, 04 4/9/66 of ~930, 05 10/22/26 of 214, 06 0, 07 34/51/74 of ~500, 08 0, 09 339/657/766 of ~1330, WaterBasin 0/50/56 of 268 (0.05/0.08/0.1); TopoChallenge 0.1 323/947, 0.05 141/952; Boat01 0.1 398/894, 0.05 235/905; Outfit 0.02 763/2344. EDGES p1 at 0.1: TT01 0.085, 05 0.195, 07 0.106, 09 0.055, WaterBasin 0.381 (p5 0.383: a ring of half edges), TopoChallenge 0.153, Boat01 0.035, Outfit 0.067.
- 2026-12-08 Phase 1 (5d717fd): gen_ribbon_01/02/06 had 0 quads because their fixed borders are odd (19, 17, 21 points); an odd border now gets one triangle cut off at the corner whose rest fills best (`Quads::with_triangle`), so they fill: 10/13/17 quads + 1 triangle, scores (quads only; the triangle goes to `t` lines of the .fill the scorer skips) 64.6 / 52.5 / 57.6 vs human 51.1 / 57.1 / 50.7; other ribbons unchanged. Same commit: `GEODE_SHORT_ODD=1` code (off; numbers follow).
- 17:27 5-hour window 83%: phase 1 told to pause; manager sleeps until the reset (18:00Z), then phase 1 resumes and phase 3 starts.
- 17:28 **User's flow ratings** (docs/flow-rating/ratings.json): user preferred Geode on 8/16. Agreement with the user: fewer interior 3/5 points 12/16 (2 ties; 12/14 decisive), game score 10/16, fewer quads 10/16, flow.py misalignment 6/16 (worse than chance: do not use it). Score missed rows 2, 8, 11 (user Geode, score human: fewer irregular points but more quads) and 6, 9, 10 (user human). Use irregular count, not misalignment, as the flow proxy; the score's quad-count term overweighs par.
- 2026-12-08 Phase 1 paused for usage. Committed: 3fe4efc (triangles keep their patch via `Quads::triangle_patch`, one line in patches.rs; test `a_fill_with_a_triangle_survives_the_mesh_nodes`: Subdivide, Auto UVs patches, OBJ pairing and read-back pass), 61a7f43 (`GEODE_SHORT_ODD`: triangle in one patch + chain from the other). Switch still off. Spot checks (exe p1_12/13, 0.1): WaterBasin p1 0.38 -> 0.55, half-edge rows on the plate sides become one clean row, irregular 56 = 56; TopoTest07 bad 1.05 -> 0.91, irregular equal; TopoTest09 4 triangles kept, bad 3.85 -> 3.66, irregular 377 -> 362. Triangle bar (`clear_win`): no more bad, no more irregular, smallest angle >= 30, value not lower, shortest edge 1.5x or 2 irregular fewer; on 328 trial triangles the irregular test refuses most (irregular alone 48, with others 190), angle 66. Pictures: `target/topo-shots/p1x/pairs_*.png`. Running: same-exe on/off full runs `p1c` / `p1c0` (compare with `python target/scratch/p1_cmp.py p1c0 p1c`). Uncommitted: the trial-fill dump for pictures (`GEODE_SHORT_DUMP`, fill.rs + short.rs). Next: gate table (step 5), decide default.
- 2026-12-08 Phase 1 step 5, attempt 1 (exe p1_12, same exe on/off: `p1c` / `p1c0`; off equals n0 in every table, so Boat01 open stays 18 and the always-on odd-border triangle changes nothing there). GEODE_SHORT_ODD=1 vs off: TopoTests bad 20.24 -> 19.36, flipped 372 = 372, crossing 0 = 0, folded 12 = 12, irregular 6577 -> 6521, quads 138349 -> 137715; short2 TopoTest07 0.1 74 -> 36, WaterBasin 0.1 56 -> 8 (EDGES p5 0.38 -> 0.75), TopoChallenge 0.05 141 -> 87; triangles: TopoTest09 2/6/4, TopoChallenge 0.1 16, Boat01 4/8, Outfit 18, others 0. Targets: Outfit flipped 92 -> 86, crossing 448 -> 432, folded 78 -> 72, bad 8.08 -> 8.01, irregular 1611 -> 1556; Boat01 0.1 all better (crossing 96 -> 87, bad 15.89 -> 14.99); Boat01 0.05 crossing 276 -> 281, folded 57 -> 59 (worse), bad 6.17 -> 6.12; TopoChallenge 0.1 bad 1.98 -> 2.05 (worse), irregular 356 -> 338; 0.05 bad 0.65 -> 0.66, irregular 437 -> 439. Fill stage TopoTest09 0.08 2.4 -> 13.5 s (trials placed every arc). Gate fails narrowly (Boat01 0.05, TopoChallenge). Bank (p1_14) identical to n0; game levels: only the ribbons change, all gap>5 20% -> 19%, mean gap 2.7 -> 1.8.
- 2026-12-08 Triangle pairs (user report) — e2c7115: the Quad Mesh node's own faces have no triangles (TopoChallenge 0.1: 2529 quads, 0 triangles, same in n0); they appear where triangles are paired back into quads (`PolyMesh::from_triangles`: OBJ export after any node but Quad Mesh, Auto UVs' `write_obj_quads`, the view). Best-first pairing took quads made of halves of two neighbours, leaving chains of turned diagonals ending in lone triangles (old behaviour, in n0 too). Fix (polymesh.rs, outside my files): lone triangles paired again along alternating chains (up to 12 pairs). Triangles after pairing, old -> new: TopoChallenge 0.1 316 -> 24, TopoTest09 0.1 440 -> 62, TopoTest05 0.1 92 -> 24 (what is left: halves of quads too bent or concave to pair, 16 such quads on TopoChallenge, written as two triangles on purpose); the user's outputQuad_Triangleissue.obj re-paired 358 -> 34. Tests: polymesh `a_jittered_grid_pairs_back_into_quads` (best first: 22 triangles, now <= 10), ignored `quad_mesh_triangle_pairs` / `obj_triangles_paired_back` in fill_tests.rs. None of tonight's triangle code was involved (GEODE_SHORT_ODD off; the odd-border triangle never fires on these models).
- 2026-12-08 Phase 1 step 5, attempt 2 (2d9668f, exe p1_14, `p1d`/`p1d0`): a triangle must also lower the irregular count; results equal to attempt 1 (every kept triangle already did). Gate not met twice: Boat01 0.05 crossing 276 -> 281, folded 57 -> 59; TopoChallenge 0.1 bad 1.98 -> 2.05, 0.05 bad 0.65 -> 0.66 and irregular 437 -> 439; fill stage TopoTest09 0.08 2.4 -> 20 s, 0.1 0.9 -> 7.4 s (trial fills). Gains: irregular TopoTests -56, Outfit -55, Boat01 -11/-33, TopoChallenge 0.1 -18; short sides at 2 segments roughly halved on TopoTest07/WaterBasin/TopoChallenge 0.05. Decision: stays off behind GEODE_SHORT_ODD=1 (gate and speed). Pictures: `target/topo-shots/p1x/pairs_{TopoTest09,TopoTest07,WaterBasin,TopoChallenge}_0.1.png` (TopoChallenge: small 2-2-2 three-sided patches become one quad + one triangle).
- 20:19 Manager: phase 1 closed (short sides off after two attempts: targets slightly worse and fill up to 8x slower; irregular count better almost everywhere, worth retrying with cheaper trials). Old triangle-pair bug in PolyMesh::from_triangles fixed (e2c7115: user's OBJ 358 -> 34 triangles). Phase 4 started (Opus).
- 2026-12-08 Phase 3 (fb8081e, 8e25ddf). **Boat01 closed.** The 4 open patches were not Moebius strips: each is a disk with two inner points made one (Euler 0, one border loop, one point with two closed fans and no border side), where the mesher's surface touches itself at a point as the 0.02 Shell sail is grazed by SailFront's tilted slit box (labels: SailFront shape 4, faces 2/3). They appear at the plane split. Fix: before `dissolve_twisted`, a point all of whose triangles lie in one patch that is no disk gets a copy per fan (`part_pinched_points`, `GEODE_OFF=points`; 5 points on Boat01, 0 on every other model). Exe p3_9 vs n0/n0-t: Boat01 0.1 open 18 -> 0, filled 246/246, flipped 30 -> 29, crossing 96 = 96, folded 36 -> 34, bad 15.89 -> 15.09, irregular 609 -> 596 (front sail's red tangle by the slit gone in q0); 0.05 open 18 -> 0, flipped 53 -> 56, crossing 276 -> 275, folded 57 -> 60, bad 6.17 -> 6.24, irregular 693 -> 707 (GEODE_NEAR at the slit: bad 30 -> 26 there, +3 flipped in the sail panel next to it; picture cleaner). TopoTests table = n0 (all 30 rows), TopoChallenge 0.1/0.05 and Outfit 0.02 = n0-t. Attempt 1 parted every pinched point of the proxy (in `unpinch`): Boat01 0.1 bad 13.87, irregular 546, 0.05 crossing 260, bad 6.12, but Outfit bad 8.08 -> 9.27, crossing 448 -> 525, folded 78 -> 93: dropped. Unfilled patches are now listed in the log (`UNFILLED` lines).
- 2026-12-08 Phase 3 slowdown. Boat01 0.1 stages (p3_0, under load): strips ("up to progress mark 650") 27-40 s, merge 7-19, five/six cuts 7-15, straighten 5-8, dissolve ("mark 450") 6-9, proxy 6-8, curved borders 4-6, split 4-6; all scale with the proxy's triangles (575k at res 888 vs ~130k at 420). Byte-identical cuts (fb8081e): strips built two layouts per round (20 rounds), now one; four_corners skips cut rounds with no plans, second_cuts returns early; curved_borders tests bends in parallel; straighten/topology ask a short list, not a SipHash map per triangle. Back to back (p3_0, p3_9, p3_0, p3_9): 102 / 81 / 88 / 70 s; strips 36.5/27.2 -> 16.7 s. Not done: a finer proxy only near Shell parts needs an adaptive mesher (two grids stitched) or per-layer meshes that may overlap: not a cheap win. The rest of the time is per-triangle work in every stage plus SipHash maps (`Fixed` hasher: a faster one changes iteration order and so the patch numbering).
- 20:35 **New phase 7 (from the user): exact quad pairing.** The user's point: re-pairing triangles is a best guess that need
  not agree with what the filler built, and it is extra code. Carry each quad's identity through the mesh nodes instead:
  Quad Mesh marks each triangle with its quad (a per-triangle quad id / partner, like the patch attribute `face_patch`),
  Displace keeps it, Subdivide maps it (a midpoint-split quad pair gives 4 quads), Remesh and other meshers have none;
  the view, OBJ export and Auto UVs `write_obj_quads` pair by the id exactly and fall back to the guess only where no id
  exists. Then answer the user's question on TopoChallenge's boss: left side clean, right side a mess - filler or pairing?
  (render the quads by id vs the guessed pairing). Files: polymesh.rs, mesh.rs, meshgraph.rs, mesh_gpu.rs, uvgen.rs,
  sdf_quads.rs, subdivide/displace code: starts after phase 3 is done (it owns sdf_quads.rs). Opus.
- 20:40 **Phase 8 (added): short sides again, with cheaper trials.** Phase 1's option (`GEODE_SHORT_ODD=1`) lowers irregular
  points almost everywhere (TopoTests 6577 -> 6521, Outfit 1611 -> 1556; the measure that matched the user's ratings best)
  but was left off: fill stage up to 8x slower (trial fills) and small regressions on TopoChallenge and Boat01 0.05. Make
  the trials cheap (grade on a flat settle, only patches with a short side, a budget per model), fix or refuse the cases
  that regressed, and gate again for default-on. Owns fill files: after phase 4. Opus.
- Order for the rest of the run: phase 3 fixes the outfit panic -> phase 7 (exact pairing) and phase 4 (crescents) -> phase 8
  -> phase 5 (leftovers) -> G. At most two Opus at once; pause at about 85% of the 5-hour window and resume after the reset.
- 20:37 5-hour window 81%: phases 3 and 4 told to pause; manager sleeps until the reset (23:00Z), then resumes 3 and 4 and starts 7 when 3 is done.
- 2026-12-08 Phase 4 paused for usage (nothing committed, nothing gated yet). Cause found: crescents 213794/162319 are 3-sided [stub 0.6, inner part 5.7, rest 13.9] with a builder corner at 175 deg and the real horn (~45 deg) a side point. The spoke rule forces counts [4,14,16], which crowds the inner side to 0.41 spacing (bank: bad 44/55 and 23/27). Re-cornering at the horn and respacing to [2,10,10] (bank experiment GEODE_BANK_HORN/GEODE_BANK_RECOUNT) gives 19 and 17 quads, 0 bad, with rows along the crescent (target/d/p4/h.png). WIP, uncommitted, builds, untested: `fill/horn.rs`, which splits the horn's arc before the count solve so the counts follow the new corners and rejoins the arcs after; `Quads::patch` re-corners a crescent border and keeps it only when it grades no worse; switch GEODE_OFF=horn. Copies are in target/scratch/p4/ (wip.diff, horn.rs). Blocked for model gates: Outfit 0.02 panics in patches/merge.rs:101 on the SDF the user re-saved at 20:18 (phase 3 is fixing it). Next: unit test, A/B with GEODE_OFF=horn on obank, TopoTests, TopoChallenge, Boat01, then the Outfit once the new baseline exists.
- 2026-12-08 Phase 3 paused for usage. Outfit panic (merge.rs:101, re-saved DemoCharacterOutfit01; n0.exe panics too, so the bug predates tonight) fixed in the commit after 2fb5101: merge_close_junctions dropped a whole-side arc whose ends were already joined, leaving an empty side. New file kept as `target/scratch/outfit_1218.sdf` (t.sh name `OutfitNew`). New baseline with exe `p3_fix` (`target/topo-shots/p3_fix`): Outfit 0.02 patches 719, filled 697, open 84, flipped 356, crossing 1206, folded 190, bad 10.45, irregular 2202 (n0-t2: panic). The new file itself is harder: 18-19 non-disk patches (rings, 2 border loops) before/after the split on layers 3/5 near y 0.36, 22 left unfilled. Gate still running at pause: Boat01 0.1 = p3_9, TopoTests 8/30 rows = n0; Boat01 0.05, TopoChallenge and the remaining TopoTests (`target/topo-shots/p3_fix_old`, `p3_fixtt`) not yet read.
- 20:40 Manager: after the reset, phase 3 also cuts ring patches (two border loops) into disks: the re-saved outfit has 18-19 of them on layers 3 and 5 near y 0.36, leaving 22 patches unfilled (open 84). Then phase 7.
- 21:10 PC restarted by the user; agents and timers restarted after the reset (5-hour window 90% until 23:00Z).

### 9. Stretch goal (from the user, only after every phase above is done): Spline Tree node in the Mesh Graph
The user's words, kept: a new Mesh Graph node **Spline Tree** that generates splines (like the SDF Composer's splines: tubes
through control points with their own thickness) from root to trunk to branches; no leaves, only the solid parts.
- **Presets:** Ash, Aspen, Oak, Pine, Willow, Bush, Cactus.
- **Controls per level** (roots, trunk, branch levels): lengths, thicknesses, random ranges, branching, gnarliness, etc.
  Inspiration: https://github.com/dgreenheck/ez-tree (read for ideas only; do not copy code; check its licence before
  borrowing any parameter scheme verbatim).
- **Blend ranges:** unlike polygon tree generators, the parts join seamlessly (smooth union) and 3D noise makes bark in the
  mesh, not in UV space.
- **Flow map output:** a 3D field per tree: 0 to 1 from base to tip along each branch; roots are also 0 at the base but go
  negative, scaling with their length; a branch starts at the value its parent has at the branch point, scaled by distance
  along the spline. In the graph it is multiplied by a small number and added to a Position node, giving the coordinate for
  a noise graph, so the noise warps and stretches along the branches. Needs experimenting.
- Reference: `H:/My Drive/NoiserLibrary/SDFs/Trees/Willow01.sdf` (read-only), the user's hand-made willow ("I would add
  more branches but don't have a fast way to do that right now").
- Smallest useful version first: one node producing the tree as a field (SDF of spline tubes with smooth blends, reusing
  the composer's spline SDF code and the Load SDF / field plumbing of the Mesh Graph), a seed, the presets, per-level
  controls, and the flow-map output; a picture of each preset (preview tool) and a test. Opus for design, then Sonnet.
- 2026-12-09 Phase 4 (exe p4_3, same-exe A/B with GEODE_OFF=wrapped). On the re-saved outfit the crescents changed. 213794/162319 are gone; their successors 218229/353056 have no flat corner and no horn (corners 104/143/124 and 134/117/37) but break the triangle inequality: sides [1.6, 5.5, 16.8] and [3.9, 0.8, 23.0] wanted edges. Split from the middle, the short side of 2 forces the two long sides to equal counts [2,14,14], so the inner side is 0.39 of the wanted spacing and the outer 1.2.
  - Attempt 1 (horn re-cornering: split the horn's arc before the solve, re-corner in `Quads::patch`; it fixed the old bank crescents, bad 44 -> 0 and 23 -> 0) fires on 0 patches of the new outfit. Dropped; copy in target/scratch/p4/horn_v2.rs.
  - Attempt 2, kept (`wrapped` in fill.rs): a 3-sided patch whose longest side is over 1.3x the other two together and at least 4 wanted edges keeps only the odd-side constraint in the count solver, so its counts follow its lengths ([2,4,22]); the fill then moves its corners or searches. `GEODE_OFF=wrapped` turns it off. Only the outfit has such patches (14 of 247 three-sided patches in its bank, 0 in the 21 TopoTest/TopoChallenge banks).
  - Outfit 0.02 off -> on: irregular 2327 -> 2245, bad 11.53 -> 11.39, flipped 503 -> 497, crossing 1708 -> 1627, folded 248 -> 244, quads 12472 -> 12088. Outfit bank (dumped by the same runs): interior irregular (3,5,6+) 1138/274/30 -> 1093/265/27, border irregular 691 -> 693, bad 11.53 -> 11.49%, crossing 578 -> 572, flipped 529 -> 522; 3-sided only: bad 11.98 -> 11.48%, crossing 135 -> 99.
  - TopoTests table identical to n0 (all 30 rows). TopoChallenge 0.1/0.05 and Boat01 0.1/0.05 identical on and off. quadfield tests pass.
  - Pictures (target/d/p4/w1.png, w2.png): 158122 (thin crescent) bad 18 -> 0 with rows along it; 218229 bad 12 -> 6 and crossing 22 -> 0, now a grid from moved corners; 277830 194 -> 47 quads, bad 25 -> 17. Two got worse through neighbours whose shared arc count changed: 4-sided 2847 (bad 12 -> 23, crossing 11 -> 49) and 352963 (a clean ladder, bad 0 -> 7: its 8.4 side went 14 -> 8 so its spokes no longer fit).
- 2026-12-09 Phase 3 resumed. Panic-fix gate done (exe p3_fix): TopoTests 30/30 rows = n0, Boat01 0.1/0.05 = p3_9, TopoChallenge 0.1/0.05 = n0-t. Ring patches (new outfit, `target/scratch/outfit_1218.sdf`): `cut_rings` (two cuts along shortest loop-to-loop mesh paths, a quarter of each loop apart; attempt 2 adds: a ring narrower than a quad round an island under 8 quads takes the island in). 12 rings qualify at that stage (widths 0.17-0.36 of a quad, inner loops 0.009-0.03 long, two layers interleaving at the waist, y 0.36); attempt 2 takes 4 islands, cuts 8. Same exe p3_r4 on/off: open 84 -> 0, unfilled 22 -> 8 (patches of 0-1 corners, unfilled either way), crossing 1125 -> 1491, flipped 350 -> 442, folded 186 -> 231, bad 10.27 -> 10.82, irregular 2120 -> 2148 (attempt 1 alone, p3_r1: crossing 1708, flipped 503). Gate fails on crossings: committed off (`GEODE_RING_CUT=1`). Note: the node still errors on this file either way (it refuses any unfilled patch); the 8 tiny 0-1-corner patches at x +-0.145..0.162 would need absorbing. Baseline numbers moved with the fill agent's uncommitted work between exes (p3_fix 12098 quads, p3_r4 off 11714): compare only same-exe pairs.
- 00:40 Manager: phase 4 done (d6c3e27, wrapped rule). Ring cut off by default (8cf694d). Phase 3 now absorbs the tiny unfilled patches so the Quad Mesh node runs on the re-saved outfit; then phase 7. Phase 8 running (phase 1's agent).
- 2026-12-09 Phase 3: Outfit node runs (re-saved file, 0.02). The leftover 0-1-cornered crumbs sit beside the rings, so with the ring cut off there is no disk neighbour to absorb them into; with GEODE_RING_CUT=1 an absorb pass after the cut joins 4 more but 8 stay (their grown neighbour would not be a disk). So the node (`shape_patches_file_mirrored`) now returns the mesh with a warning when unfilled patches are the only defect (not for mirrored halves): default "22 of 719 patches could not be filled; 84 open edges", 11714 faces; ring cut on "8 of 709 ... 0 open edges", 11881 faces. Default pipeline output unchanged (warning path and the ring-block absorb only). Test `the_node_on_a_file` (ignored, GEODE_SDF). patches.rs and sdf_quads.rs are free for phase 7.
- 01:10 5-hour window 80%: phases 7 and 8 told to pause; manager sleeps until the reset (04:00Z), then resumes both; then 5, G, stretch goal 9.
- 01:15 phase 8 PAUSED (usage). Short-side trials made cheap, uncommitted in fill/short.rs + fill.rs: changes touch only patches of <=5 sides and <=24 segments (6-sided ones went to the searched filler, 0.65 s per trial), flat settle in grade, all tries of an arc filled in parallel, budget 3 trial fills per patch. TT09 0.08 short pass 325 s -> 1.8 s (off fill 2.4 s + solve 1.5 s). New unit test short_sides_skip_big_patches_and_keep_to_the_budget built, not yet run. Same-exe A/B (target/scratch/p8_7.exe, tags p8a_off / p8a_on, outfit = target/scratch/outfit_1218.sdf) left running in the background. Next: read p8a_off vs p8a_on with p1_cmp.py, check TopoChallenge 0.1/0.05 and Boat01 0.05 regressions, pictures, decide default-on, commit.
- 2026-12-09 Phase 7 PAUSED (usage). Committed: per-triangle `RawMesh::quad_id` (and `UvMesh::quad_id`): set in `quadfield::triangulate` (Shape patches and Field-aligned; a fanned quad gets none), kept by Displace and `remove_small_parts`, mapped by Subdivide (midpoint/Loop: each quad -> 4 by (old quad, its corner); edge length: whole pairs kept, all-3-edges-split mapped, other cuts dropped), copied to Auto UVs / Transfer UVs. `PolyMesh::from_triangles` pairs marked triangles exactly (any shape, before the guess; the guess and its chains only see unmarked ones), so OutMesh, `write_obj_quads` and the view (preview_faces now set from the ids for any shown mesh, UV meshes too) all pair exactly. Tests pass: polymesh `marked_triangles_pair_exactly` (jittered grid: 144/144), subdivide `a_quad_split_at_its_midpoints_is_four_quads`, `edge_length_keeps_whole_quads_and_maps_or_drops_split_ones`. WIP: graph test `quad_mesh_quads_survive_displace_subdivide_and_auto_uvs_exactly` (ignored): box.sdf at 0.1 gives a different Quad Mesh on each run in one process (864, 752, 735 quads, nondeterminism or state across runs, not the ids), so it must compare the direct and chained outputs within one run. Next: fix that test (two OutMesh nodes in one graph), check that state across runs, then step 5 (TopoChallenge boss: exact vs guessed pairing pictures).
- 01:14 Manager: phase 7 paused; exact pairing committed (5843b51). **Found:** the Quad Mesh on tests/shape_quads/box.sdf at 0.1 differs between runs in one process (864, 752, 735 quads): nondeterminism or state carried between runs (suspect thread-local patch sets, caches, or phase 8's uncommitted fill code in that build). After the reset: phase 7 finds the cause first (check n0.exe and HEAD without the uncommitted fill edits), phase 8 told too.
- 05:02 Reset passed (5-hour 0%, weekly 63%). Phases 7 and 8 resumed; both check the box.sdf drift first.
- 2026-12-09 Phase 7 resumed. (1) The box.sdf drift (864, 752, 735 quads on successive runs in one process; same on a clean `git archive HEAD` build, so not phase 8's uncommitted code) was a stale `patch_now` on the calling thread: smoothing/relax/straighten of a run leave it set, and the next run's `fill::place` projected its border points with `to_patch` into that old patch (BORDERS segment/target min 0.00, max 12.2; 23 wedges). Fill inputs hashed equal across runs. Fix 4c10fba: `set_patch(usize::MAX)` before `fill::fill` in patches.rs; test `a_second_run_on_the_same_thread_makes_the_same_quads`; quadfield tests 63 pass. Same code on main (n0), so it predates tonight; the TopoTests harness runs one model per process and the app runs each preview on a new thread, so baselines are unaffected; a CLI `--runs N` / batch on one thread was. (Note: n0.exe is a test exe, so the check on it was by code, not a run. Building the clean copy into the shared target dir left cargo pointing at the copy's sources; `cargo clean -p geode --release` fixed it - don't build copies into target.) (2) 772c72c: graph test now one run with two OutMesh nodes; passes (864 quads -> 3456 after Displace, Subdivide, Auto UVs; 0 triangles). (3) 9ea0939 pictures (`exact_and_guessed_pairing_pictures`, `target/scratch/p7pics/{full,y2.0,y3.6,y5.2}_{exact,guess,first}.png`): TopoChallenge 0.1 exact 2529 quads 0 triangles (= the filler's faces), guess with chains 2517 + 24 triangles (93 faces not the filler's), best first only 2371 + 316 (538 not the filler's). The orange triangles and zig-zag rows round the bosses and slots are all pairing; the exact pictures have none. Answer: the mess was the guessed pairing, not the filler (if seen after any node but Quad Mesh, or in an OBJ export; the Quad Mesh node's own view already drew the filler's faces).
