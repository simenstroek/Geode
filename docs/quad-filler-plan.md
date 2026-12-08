# Quad filler: unattended plan (first priority before more patch-builder work)

Written 2026-12-06 from the user's review of TopoChallenge pictures. Related: `docs/topotests-plan.md` (harness, numbers,
older log), `docs/shape-quads-plan.md` (design), `src/quadfield/fill.rs`, `fill/tile.rs`, `fill/relax.rs`, `patches.rs`.

## What the user saw (the reasons for this plan)
1. **The patch builder still makes borders the filler does not need.** The ablation (step 2 of the TopoTests plan) was
   measured with the old filler. The filler has improved since (tile_fill, uneven fills, rings), so those verdicts may be
   stale. The builder should also try **merging** patches, not only splitting them.
2. **Some fills are far below a human solve.** Fig 7: a 5-6 sided patch filled with a dense knot of irregular points where
   a person would use one or two. The filler is the first priority because every layout decision depends on it.
3. **Identical, mirror-symmetric geometry gets different patches** (fig 8: the two wedges either side of a slot differ).
   Something is not symmetric or not deterministic: the marching-cubes proxy's triangle direction, tie-breaks by index,
   float summation order, or a stage that depends on iteration order.
4. Smaller items seen: a long diagonal sliver at a slot's end (fig 2), a seam running into a rounded corner and a bunch of
   tiny quads in a flat patch (fig 4, fig 7).

## Order of work
Phase 0 measuring tools, then 1 filler (the main part of the night), 2 symmetry, 3 patch builder re-ablation and merging,
4 final check. A phase is done when its exit test passes, or when two honest attempts at an idea failed (write down why,
move on). Phases 1 and 2 are independent: 2 may start while 1 waits on a long run, but only one agent edits
`fill*.rs`/`patches.rs` at a time.

## Manager rules (these survive compaction; follow them all night)
- You are the manager. Run agents, compare each report with this plan, send unfinished work back to the same agent
  (SendMessage), start the next step when one finishes. **Never ask the user anything, never stop early, never set a timer
  that waits for a clock time.** The run ends when this plan is done (all phases passed or recorded as failed twice).
  Watchdogs for hung processes are fine.
- Every background run: state an estimate, set a timed check (Monitor until-loop or ScheduleWakeup, at most 2x the
  estimate), make it print progress. If it overruns: investigate, kill it **by PID** (only processes you started),
  fix or move on.
- Usage: check `get_usage` between steps. Near 85-90% of the 5-hour window: commit, update the log below, then pause with a
  background `sleep` until `resetsAt` and carry on. At the weekly limit: same, record it in the log.
- One build folder: build only to `E:\_Noiser\target\release`; no `CARGO_TARGET_DIR`, no extra worktrees with their own
  target folders. Work on branch `quad-filler` in `E:\_Noiser`, agents one at a time for writing; read-only analysis
  agents may run in parallel. Measure with **test builds** (`cargo test --release <name>`), and build `geode.exe` only at
  the end (it fails while the user's Geode is open: then leave the exe and say so; never kill geode.exe by name).
- Tests: only those for the area (`cargo test --release quadfield`), never the whole suite.
- Commit per step on the branch, message ends `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`. **No push, no
  release.** Never commit `E:\_NoiserML\opentopo.key`. Do not touch the user's hand-made library
  (`H:/My Drive/NoiserLibrary/SDFs` is read-only; copy to a scratch folder to change anything).
- Rules from the TopoTests plan still apply: never special-case a file; patches come from each primitive's own division;
  border points are never moved once placed; each patch is filled alone; keep the Composer preview's patch colours equal to
  the builder's labels (`composer_gpu.rs` parity tests); all cutting before any folding.
- Update the **Log** at the bottom after every step (numbers, what was tried, what failed and why). Keep it accurate
  before any pause.
- Use the advisor (Opus) before committing to a direction in phases 1 and 3, and when stuck.
- Look at pictures, not only numbers: after every filler change render the patch sheets (`tools/topotests/run_all.sh`
  writes contact sheets) and the fig 7 patch close-up, and read them.

## Phase 0: measuring tools (about 1 to 1.5 hours)
Goal: iterate on the filler in seconds, not 20 minutes per harness run.
1. **Baseline.** Branch `quad-filler` from main. Run `tools/topotests/run_all.sh E:/_Noiser base` (about 20 min; set
   `TOPO_SDFS` to the library on this machine) and keep `table.txt` and the sheets. Also record StoneLantern's Quad Mesh
   time (about 69 s) as the speed reference.
2. **Patch bank.** Add a dump: for every patch of every TopoTest, WaterBasin, TopoChallenge and the lantern, write its
   border (points, side lengths, corner flags, 3D positions, plus the surface samples the fill projects onto) to a file.
   A test `fill_bank` loads the bank, fills each patch alone with the current filler and prints per-patch and total score:
   bad share, flipped, folded, **irregular points (valence not 4)**, mean squareness, and the game's own score formula.
   Running it must take a minute or two. Also write a picture of the worst 20 patches.
3. **Game reference.** Tile Garden's data lives in `E:\_TileGarden` (848 solves in `data/solves`, tools
   `compare_geode.py`, `solve_sheet.py`, `geode_harness.rs`). Get `compare_geode.py` running against this repo (the old
   comparison used worktrees in `C:\Dev`, which this machine does not have; find the `fill` crate if it is somewhere, else
   use the port in `fill/tile.rs`). Result: the median gap of Geode's filler to the best player on the levels with 5 or more
   corners (earlier: Geode 15-23, the crate 0 on 51 levels), and the table of levels where Geode loses most. Back up
   `E:\_TileGarden` files you change; it is a separate private repo, do not commit there and never push.
4. **Symmetry metric.** For a model that is mirror-symmetric (TopoTest cubes with mirrored slots, WaterBasin, the
   TopoChallenge halves), mirror the quad mesh about its symmetry plane and report: share of vertices with a mirror twin
   within 0.1 edge, patch count and quad count per half. Add to `table.txt` as `sym=`.
5. Exit: baseline table, bank test, game comparison and symmetry numbers exist and are written in the Log.

## Phase 1: the filler (the main part of the night, about 4 to 5 hours)
Exit: on the bank and on the game levels, no worse on any model/level class, and clearly better overall, with the numbers
below; fig 7's patch looks like something a person would draw.
Targets (set after phase 0, adjust in the Log if the baseline says otherwise): median gap to the best player on 5+ corner
levels at least 30% lower than the baseline; irregular points on the bank down by a quarter or more; no new flips, folds
or crossings anywhere in the TopoTests table; filling time no more than 15% up.

1. **Learn what humans do** (read-only agent, can run in parallel with step 2 of phase 0). From the 848 solves compare the
   best layout per level with Geode's on each level class (corner count, side-length pattern, flat or curved). Answer in
   plain numbers: how many irregular points, what valences, where they sit (on lines through the patch, near corners or in
   the middle), what quad-size gradient, how often a solve adds rows versus moves a corner. Write `docs/filler-lessons.md`
   with concrete, testable rules, and the 20 levels Geode does worst on.
2. **Look at fig 7 and the worst bank patches.** Why does the search give a knot there: the score, too few candidates,
   settle that cannot undo it, or the patch's border counts? Find the cause before changing anything.
3. **Topological cleanup after the fill** (likely the biggest win, and general): what a person does by hand after a rough
   fill. Local operators on the quad topology, each accepted only when it improves the score and keeps all border points
   fixed: edge rotation/spin, collapsing a diagonal, removing a 3-5 valence pair by sliding it, removing a ring of two
   singularities, pairing nearby 3 and 5 points. Run to a fixed point, deterministic order. Then relax.
4. **Better objective for the search**: use the game's score (squareness plus an irregular-point penalty by valence and
   by position) so the search picks what the cleanup can finish; more candidates for 5-6 sided patches; keep the
   deterministic tie-break (below).
5. **Templates**: add hand-drawn layouts the solves show for the shapes Geode still does worst (the Open Ring, Ledger and
   House classes the crate was weak on), chosen by side counts and lengths, not by file.
6. **Patches with 7 or more sides and curved patches** (today they go to the n > 6 cut): try the same search/cleanup; keep it
   only if the bank and sheets are better.
7. **Speed check** after each step: filling time on StoneLantern and TopoTest08 at 0.05.
After each step: bank test, game comparison, `cargo test --release quadfield`, a harness run on the five most affected models,
commit with the numbers in the message. Full harness run (`run_all.sh`) at the end of the phase, compared with `base`.

## Phase 2: symmetry and determinism (about 2 hours)
Question: why do identical mirrored features get different patches (fig 8)? Do the diagnosis first, fix second.
1. **Run-to-run**: run the same model twice, three thread counts (`RAYON_NUM_THREADS=1,4,16`); the output must be
   byte-identical. (It was on the lantern after the parallel work; check the whole harness set, since a stage might still
   depend on thread timing.) If not: find the stage, make its order deterministic.
2. **Mirror test on a clean model**: a box with two mirrored recesses/slots (copy of the fig 8 situation, built from
   primitives, no file-specific logic). Mirror the SDF, compare patch labels, patch count, border points, quad layout.
   Find the first stage whose output is not mirror-equal: proxy mesh (marching cubes cell diagonals and sample positions),
   label (owner tie-break "earlier shape"), border bisection, corner finding, `merge_close_junctions`, absorb/fold order,
   `solve` counts, the filler's candidate order, or float summation.
3. **Fixes by cause**, general ones only:
   - a proxy that does not favour a diagonal direction (symmetric cell split, or the same tetrahedra both sides), or a
     proxy sampled with the mirror plane on a grid plane when the SDF has a mirror (the Symmetry mode already knows it);
   - tie-breaks by geometry (position in a canonical frame) instead of index;
   - iteration order by sorted coordinates, not by hash or vertex id;
   - sums in a fixed order.
4. Exit: on the symmetric models the `sym=` share of twin vertices rises as high as the cause allows (aim at 98% or more
   with the same patch count in both halves) and nothing else regresses; unit test with the mirrored recess model.

## Phase 3: the patch builder (about 3 hours)
1. **Re-run the ablation with the new filler.** `GEODE_OFF=despeckle,dissolve,split,strips,fold,absorb,aimed,junctions,even`
   one stage at a time at 0.08 (fold, dissolve, despeckle also at 0.05 and 0.1), table as in the TopoTests plan. Stages that
   no longer help get removed or narrowed. Compare with `base` on every model.
2. **Merge pass.** After the patches are built and before filling, try merging neighbours across a border that is only an
   axis-plane or stretch-tile cut inside one face (not a primitive's own edge or a hard crease). Rule: merge when the merged
   patch is still fillable and its trial fill (with the new filler) scores no worse than the two apart, and the merged border
   stays smooth. Greedy best-first, deterministic. Check the user's rule: patches come from each primitive's faces; a merge
   only removes cuts that the filler does not need, and the Composer preview then differs from the builder, so keep the preview
   as the unmerged layout and **document that** (parity tests compare the labels before merging).
3. **Things seen in the pictures**: the long diagonal sliver at the slot end (fig 2), and the seam running into the rounded corner
   of a box face (fig 4). Look for the general cause (a rim chain on a rounded edge cut by a plane through it?).
4. Exit: table no worse than the end of phase 1 on any model, patch count down on the models where merging fits, sheets read.

## Phase 4: final check (about 1 hour)
1. Full harness at the three edges (`run_all.sh E:/_Noiser final`), TopoChallenge at 0.05 and 0.1, the lantern with timing.
2. Look at every sheet and the four close-ups the user sent (slot end, rounded corner, the fig 7 patch, the two wedges).
3. `cargo test --release quadfield`, `cargo test --release sdf_quads`, composer parity tests.
4. Build `geode.exe` if it is not locked. Update this file: the **Log** and a short "State at" section with the final numbers
   next to the baseline, what failed twice, what is left. Commit. Then end the turn with a short phone-readable summary.

## Log
### State at 451cd7d (end of the unattended run; this docs commit follows it)
Harness tags in `target/topo-shots`: `base` (original), `p3`, `final` (final = p3 to the last digit: nothing in the last commits changes results). Tables: `python tools/topotests/cmp_tables.py A B`.

| | base | final |
|---|---|---|
| TopoTests (10 models x 3 edges): patches | 3759 | 3585 |
| quads | 145110 | 139492 |
| flipped / crossing / folded | 379 / 33 / 47 | 372 / 0 / 12 |
| bad (sum of the 30 per-run %) | 32.94 | 20.33 |
| `sym=` mean (27 rows that have it) | not in the base table (phase 0 single models: 32-94) | 86.7 (p3 86.7; before the merge pass 88.5) |
| TopoChallenge 0.05: patches / flipped / crossing / folded / bad % / irregular | 302 / 5 / 23 / 10 / 2.07 / 824 | 249 / 0 / 14 / 0 / 0.70 / 454, sym 85.2 |
| TopoChallenge 0.1: patches / flipped / crossing / folded / bad % / irregular | 302 / 1 / 9 / 2 / 6.32 / (not recorded) | 247 / 0 / 4 / 0 / 2.62 / 388, sym 86.1 |
| Bank (2683 patches): bad % / flipped / folded / squareness | 0.52 / 327 / 9 / 0.731 | 0.42 / 284 / 9 / 0.750 |
| Bank: irregular / knot>=3 / max knot / size-ratio p90 | 7379 / 779 / 13 / 1.140 | 4761 / 230 / 11 / 1.126 |
| Game, 3 corners: median gap / over 5 | 10.0 / 76% | 0.7 / 24% |
| Game, 4 corners: median gap / over 5 | 0.0 / 21% | 0.0 / 11% |
| Game, 5 / 6 / 7+ corners: over 5 | (5+: 20%) | 12% / 6% / 29% (5+: 12%, all 18%) |
| Equivariance (stride 10): start moved / reversed / mirrored / repeat | 43 / 28 / 31 / 100 % | 96.7 / 58.0 / 59.8 / 100 % |

(The bank's irregular 4761 / knot 230 are the numbers after the squint charge of clean3; clean2 had 4682 / 221 with bad 0.44. The last run's
code gives the same bank with `GEODE_FILL_SERIAL=1`, so the speed work did not move it.)

**Speed (TopoTest08 0.05, stage 'filling the patches', which now includes the searched filler's work on 5+ patches: the old counter started
after it, so the numbers 22.5 / 27.6 s in the notes below left it out):** old loop (`GEODE_FILL_SERIAL=1`): `GEODE_CLEAN=0` 28.4 s, default 33.4 s (+17.5%);
patches filled side by side: `GEODE_CLEAN=0` 10.4 s, default 10.9 s (+5%). Profile of the old loop (`GEODE_PHASES=1`, thread-seconds, all patches): search
27, settling the candidates 77 (200 rounds of the surface-projected relax per candidate), settle after cleanup 6.2, `clean::run` 2.4, `Quads::cleaned` 1.6, price 0.02, pick 0.0:
the cleanup was never the cost; the loop was serial per patch (one patch's search is serial, 10-20 settle tasks), so every extra second of per-patch work counted whole.
Merge pass: TopoTest04 0.05 1.7 s, TopoTest08 0.05 0.8 s, StoneLantern 3.4-3.7 s (already parallel; the earlier 12 s was before the area prefilter; not changed).
**End to end, Quad Mesh node alone on StoneLantern at its defaults (edge 0.1; `cargo test --release quad_mesh_node_alone -- --ignored --nocapture` with `GEODE_PANEL_SDF`):**
final 57.0 s; old behaviour by switches (`GEODE_CLEAN=0 GEODE_MERGE=off GEODE_PROXY=plain GEODE_SOFT_CORNER=0 GEODE_STRIP_CHORD=2.5 GEODE_TIE=0 GEODE_CANON=0 GEODE_CLEAN_TILE=0`)
58.3 s with the parallel fill, 62.1 s with `GEODE_FILL_SERIAL=1` (the true old loop). Before the unpinch fix: 61.9 / 57.9 / 63.1 s. Final is -2% / -8% against the old behaviour (limit +15%).
Per-stage on the lantern: `unpinch` took 4.1 s (edge map rebuilt for every parted edge; the symmetric proxy has more pinches), now 0.2 s; fill stage 11 s; merge 3.5 s; relax inside patches 9 s; cut 5/6 corners 4 s.
`cargo build --release` works (geode.exe built 06:43; the exe was not locked).

**What was changed in this run (commit):**
- Phase 0 tools: patch bank `fill_bank`, `fill_game_levels`, `sym=` metric, `docs/filler-lessons.md` (6c07fb0, 023deb0).
- Filler equivariance by a canonical reading of the border (`fill/canon.rs`, `GEODE_CANON=0` off) (a2e735d).
- Layout symmetry: border provenance and mirror diagnostics `GEODE_PROV`/`GEODE_MIRROR` (49323c4), mirror-symmetric proxy (f45126e), strip chords 1.8 widths (afc6753), soft corners (49323c4).
- Geometric tie-breaks in the patch builder, `GEODE_TIE=0` off (a337929).
- Searched filler takes flat 3-sided patches (50835bf); shared fill objective `tile/obj.rs` (af545f9).
- Topological cleanup after the fill `tile/clean.rs` (a8c8d96, 22ff586), candidates cleaned before the choice (b3325bd), crossing guard (1150aef), squint objective (4887261), candidate dedupe (c94fdc8).
- Merge pass `patches/merge.rs` (b8a3c51, on by default in cf9ad1b; `GEODE_MERGE=off`).
- Speed: every patch filled in a `Quads` of its own border, side by side, joined in patch order; output identical to the serial loop and to any `RAYON_NUM_THREADS` (295db2d). `unpinch` with an incremental edge map (451cd7d).
- Debug switches are read once now (`canon::on`, `GEODE_TILE_DEBUG`, `GEODE_CLEAN_STATS`); the Quad Mesh node needs no env switch (defaults: Shape patches, edge 0.1, tile fill on, relax 60).

**Debug env switches (none is needed by users; all read once). Cleanup of night-1208:** removed with their rejected variants: `GEODE_TIE` (index tie-breaks), `GEODE_PROXY` (plain proxy grid), `GEODE_SOFT_CORNER`
(now the constant 60 degrees), `GEODE_STRIP_CHORD` (1.8; 2.5 and 1.4 were worse), `GEODE_FLAT_ANGLE` (35; 55 was worse), `GEODE_NARROW_FACING` (0.7), `GEODE_MERGE` and `_GAIN`, `_QUADS`, `_SETTLE`, `_SIDES`, `_LIST` (constants in `merge.rs`; margin 3, tolerance 0),
`GEODE_KEEP_TINY_ARCS`, `GEODE_CUT_DEBUG`, `GEODE_DBG_OPEN`, `GEODE_DBG_TURNED`, `GEODE_RINGS_DEBUG`. Kept: `GEODE_PROV=1|cuts|turns` and `GEODE_MIRROR=1|list` layout provenance and mirror diagnostics, `GEODE_BANK=<dir>` (+ `GEODE_BANK_STOP`) patch bank dump,
`GEODE_OFF=<stage,..>` patch-builder stage ablation, `GEODE_FOLD_NARROW=1` (opt-in narrow-wall fold, off by default), `GEODE_PHASES=1` per-phase thread time of the searched filler, `GEODE_CLEAN=0` cleanup off, `GEODE_CLEAN_TILE=0` no cleaning of the searched filler's candidates, `GEODE_CLEAN_STATS=1` cleanup statistics,
`GEODE_FILL_SERIAL=1` old serial fill loop, `GEODE_TILE_DEBUG=1` why a fill was refused and each fill's size and time, `GEODE_CANON=0` canonical reading off, `GEODE_TILE_THREE=0` / `GEODE_TILE_FOUR=0` no searched fill for 3-/4-sided patches, `GEODE_OBJ=0` ranking by squareness alone (all in `fill*`, left for the filler's owner),
`GEODE_DBG_PATCH` (patch debug dump, in `fill.rs`), `GEODE_LOOSE_CUTS=1` and `GEODE_GLOBAL_SMOOTH=1` (old smoothing variants; they still select `Quads::repair` in `fill.rs`: remove together), `GEODE_QUAD_STRETCH` (experiment, off), the harness inputs (`GEODE_SDF`, `GEODE_LAYOUT_*`, `GEODE_QUAD_PNG`, `GEODE_BENCH_*`, ...) and the tuning switches of the old `sdf_quads.rs` pipeline.

**Failed attempts (kept out of the code):** dissolve needs a flat border of at least n sides (twins); swallowing specks under 10 triangles; `curved_borders` vote once per pair; a border inside one (layer, shape, face) never sharp (twins 7 -> 3 but flipped/folded up);
corner turn smoothing at several reaches; soft-corner rule for 4-corner patches; strip chord 1.4; cleaning only the top-3 candidates (no faster, game worse); shorter post-clean settle and fewer geometric looks (no faster); merge with tolerance 0 / margin 1
(sym= 04 98 -> 66, 06 84 -> 52); counting the trial's broken quads in the parts' value of the merge; clean steps that move a point the neighbour's relax did not see (replaced by the `Outline` crossing guard).
Prefetching only 3/4-sided patches for the searched filler (5.3 s stage) was superseded by filling every patch alone.

**Open items:** (1) twin patches on TopoChallenge: 7 unpaired (1.89% of area; wall x = -0.6: one side's strip dissolves through a 0.005-long unmarked run, the twin's does not); (2) TopoTest09 bad share (0.85 / 3.75 / 3.9 at 0.05/0.08/0.1: torture model, closed only);
(3) 4-corner knots (bank max knot 11, 4-sided only; 182 4-sided patches with a knot of 3+); (4) 7+ sided and curved patches: irregular 3.5 vs the humans' 2.9 (29% of levels over 5), curved strips on TopoTest04 (169 flipped in the bank, an upper bound);
(5) planes about a box middle other than 0 are not aligned in the proxy; (6) the merge pass costs `sym=` (88.5 -> 86.7): a twin-aware merge needs the mirror planes in non-test code; (7) sliver wedge from an axis plane through a slot centred on it (cylinder cap slot);
(8) the seam into rounded corners of a pad (ring/grid lines ending at a rounded corner); (9) the single slowest settle: the surface-projected relax (200 rounds x every candidate) is 60% of the filler's thread time, a cheaper pre-rank would give another 2x but changes results;
(10) red bad quads remain on thin rim rings (TopoChallenge 0.1 bad 2.62%, TopoTest08 0.08 0.26%) and TopoChallenge 0.05 crossing 14.
**Pictures read at the end (`target/topo-shots/final`, sheets: top = patches from two sides, bottom = quads with bad ones red):** `sheet_TopoChallenge_0.1.png`/`_0.05.png`, `sheet_TopoTest04.png`, `06`, `08` (0.08).
TopoChallenge: red bad quads on the thin ring where the large round boss meets the box and a magenta crossing quad above it; dense ladder knots at the ends of the slot rows on the lower box; the layout is otherwise mirror-like. TopoTest04: the blue flipped strip on the
cylinder's top groove and one red sliver where the post meets the base; large diagonal patches on the pyramid faces. TopoTest06: clean, small rosettes (3-5 pairs) in the plate corners. TopoTest08: red slivers on the lower cylinder rim and at the cube-cylinder joints; big triangular patches on the cylinder.

- Branch `quad-filler` made. Baseline harness (main 39f7413 + release commit): `E:\_Noiser\target\topo-shots\base\table.txt`
  and sheets; the whole run took 14 minutes. Numbers as at the TopoTests handoff (see `tools/topotests/baseline.txt`).
- Lessons agent done: `docs/filler-lessons.md`. **Corrections to this plan:**
  - The game's score has no irregular-point term (`100 * mean squareness * min(1, par/quads)^0.3`). Humans do not minimise
    singularities; they pick smooth quad sizes. So Phase 1 step 4's objective is: squareness + **size smoothness** (p90 of
    adjacent size ratio, max/min) + a knot penalty (about 1.5 points per irregular point in a knot of 3+ within 2 edges), not a
    flat irregular-point count. Irregular totals are judged against the class budget in the lessons, §6 (5 corners: median 5,
    p90 8; 6 corners: 2 / 6; 4 unequal: 4 / 6 and `irr <= 1.4 + 0.56 D + 1.5`).
  - "One or two points on a pentagon" was wrong: humans use 5 (median) on 5-corner patches. Fig 7 is judged by the knot and
    by size smoothness, not by the point count alone.
  - The comparison data in Tile Garden (`data/geode`) is from the old prototypes and flatters Geode. The real gap needs the
    current filler run on the game levels (Phase 0 step 3 becomes a harness test `fill_game_levels`).
  - Zero-defect shapes must come out with zero singularities (lessons rule 1): a check in the bank test.
- Phase 0 done (commits 6c07fb0, 023deb0). Tools (all `-- --ignored --nocapture`):
  `cargo test --release fill_bank` (58 s, 2808 patches from the TopoTests at 0.05/0.08, WaterBasin, TopoChallenge 0.1;
  banks in `target/bank`, regenerate with `sh tools/fill_bank/dump.sh` (9 min) whenever `patches.rs` changes),
  `cargo test --release fill_game_levels` (70 s, 163 Tile Garden levels, table in `target/game/out.txt`), and a `sym=` column
  in `run_all.sh`. Bank totals (current filler): bad 0.93%, flipped 385, folded 53, squareness 0.722, irregular 8200
  (valence 3: 4279, 5: 2359, border 1506), 818 patches with a knot of 3+, max knot 17, size-ratio p90 1.152.
  By sides: 3-sided 490 patches (bad 2.11%, squareness 0.635), 4-sided 2182 (0.60%), 5: 103, 6: 33 (bad 3.15%).
  Bank flips/folds on thin curved strips (TopoTest04, 05) are an upper bound (no thin-wall guard in `fill_alone`).
  **Real gap to the best player (flat game levels, current filler):** 5+ corners: median 0.0 (already at the human median);
  **3 corners: median gap 10, 76% of levels over 5**; 4 corners: median 0 but 21% over 5 (bad_crag_442182: 10 irregular
  points vs 4, knot 6; bad_sphinx_384206 12 vs 6); 7+: irregular 4.57 vs 2.93. Round levels are not faithful, ignore.
  Worst bank patches: TopoTest04's thin curved strips (patch 258731: 3-sided, 335 quads, 106 bad), then 04's 548201/548202/
  548183/548174 (28-48 irregular, knots up to 17), TopoTest05 113908, TopoTest08 647293/647306, TopoTest01 299503.
  **Symmetry (sym=, twin share of vertices within 0.1 edge):** 32-94%, e.g. TopoTest03 32-39% with 24/24 patches per half,
  TopoTest04 131/123 patches, TopoTest09 167/175, TopoChallenge 64%. So even where the patch counts match, the fills of
  mirror patches are not mirror images: the filler (candidate order, start corner, tie-breaks) is a main cause, not only the proxy.
- **Revised order for Phase 1** (from these numbers; the "median gap 30% lower on 5+" target is void):
  1. Filler equivariance and determinism first (it changes fills, so it goes before measuring improvements): on the bank,
     rotate the border loop's start, reverse its direction, mirror it; the filled result must be the same quad mesh (congruent).
     Fix tie-breaks and ordering by geometry (canonical start from side lengths/positions), not by index.
  2. 3-sided patches (490 in the bank; game gap 10): templates and search for triangles; target game 3-corner median gap <= 4.
  3. The worst bank patches and knots (thin curved strips, knots of 17): cleanup operators, size smoothness, knot penalty.
  4. 4-sided patches with too many irregular points (bad_crag, bad_sphinx), and 7+ (irregular 4.6 vs 2.9).
  Targets: game 3-corner median gap <= 4, 4-corner share over 5 <= 12%, bank max knot <= 8, bank bad share down by a third,
  no model worse in the TopoTests table.
- Phase 2's fill-level part (equivariance) is now step 1 of Phase 1; Phase 2 keeps the proxy/labels part.
- **User correction (same evening): the asymmetry that matters is in the patch LAYOUT, not the fill.** Mirrored geometry gets
  different patch borders (e.g. a random diagonal border across a square patch on one side only: fig 8). Small variance
  between sides is acceptable; the present differences are massive and unexplained, above all on TopoChallenge. The asymmetry
  is a symptom: find the disease. So the layout investigation (Phase 2) now comes **before** more filler work: first find
  what produces the diagonal borders (a patch border that follows neither a primitive face, an axis plane nor a stretch tile
  is a bug or a leftover stage: absorb/fold/dissolve joins, `four_corners` aimed cuts, plane splits, despeckle) and why mirror
  twins differ. Equivariance of the fill (step 1 above) is kept only if it is cheap and harmless.
- **Phase 1 step 1 (filler equivariance), partly done; stopped early on the user's priority change** (the asymmetry they meant is in the
  PATCH LAYOUT, not the fill). New test `cargo test --release fill_equivariance -- --ignored --nocapture` (GEODE_EQ_STRIDE=n takes every
  n-th bank patch; stride 10 = 291 patches, 106 s): fills each patch as is (a), start rotated by 1 and 2 sides (b), loop reversed with
  the normal negated (c), mirrored x -> -x with field/projection/normal mirrored and loop reversed (d), and again (e, bit for bit);
  prints shares by side count, the 20 worst, and a HASH for runs with different RAYON_NUM_THREADS (not compared across thread counts yet).
  **What diverged:** the filler read the border from the start corner it was given and broke every tie by index (cut order and `ranked`
  sort in `tile.rs`, `KEEP` truncation, final `min_by`, `polar`, `four_best`, `sharp_corner`, `moved_corners`), so a different start or
  a mirror image took a different layout. Run-to-run in one process is already bit-identical (e: 0 of 291 differ); no thread
  dependence found in the code (candidates are settled with an indexed `par_iter().collect()`), thread-count runs not done.
  **Fix:** `fill/canon.rs`: the border is read from the corner whose (side count, length in 1/8 edge, turn in 5 degrees) key sequence is
  smallest over the 2k readings (k rotations, plus the mirror image: reflected in the border's plane, sides reversed), and the filler
  works only in that reading (`Quads::patch` wraps `patch_inner`; `tile::fill_numbered` wraps `fill_core`; a mirrored reading is
  filled in a reflected world on its border points and brought back with quads turned). `GEODE_CANON=0` turns it off.
  **Shares of patches that agree with (a) within 0.001 edge (stride 10), before (GEODE_CANON=0) -> after:**
  b (start moved) 43.3% -> 97.6% (3 sides 38 -> 100, 4: 43.6 -> 97.3, 5: 50 -> 92.9); c (loop reversed, normal negated) 27.8% -> 56.4%;
  d (mirror) 30.6% -> 57.4%; e 100% -> 100%. Remaining b failures (7): TopoTest07 459620 (4 sides, count differs), the rest 0.003-0.012 edge
  (settling order, not layout). **Not resolved:** d and c at 57% (aim was 97%/99%): the failures are real layout differences, worst
  TopoTest06 192356, TopoTest07 459620, WaterBasin 580275 (inf = different quad count) and many 4-sided TopoTest09 patches of 9-13
  quads at 0.45-0.62 edge. Not yet diagnosed (candidate lists not dumped): likely the key ties (near-symmetric patches whose keys differ
  under the 1/8-edge and 5-degree quantisation, or the mirror's reflection noise at exact score ties), and for c the flip is not a valid
  input for curved patches (the surface curves the other way against the reversed normal), so c can only match on flat patches.
  **Bank totals after (phase 0 in brackets):** bad 0.95% (0.93), flipped 387 (385), folded 48 (53), irregular 8245 (8200), knot>=3 823
  (818), max knot 17 (17): equal within tie-break noise, not better. Game levels: 3 corners median gap 10.0 (10), 4 corners 0.0, 5+ 0.0, all
  0.1: unchanged. `cargo test --release quadfield`: 52 pass after the two crate reference lists of `a_slanted_ell_and_a_house...` moved by
  1-3 thousandths (same layout, settled from the other end). TopoTests harness and the `sym=` comparison NOT run (priority change; the
  build folder is left for the layout investigation). The fix is kept: it is cheap and makes start-corner choice irrelevant.
- **Phase 2 (patch LAYOUT asymmetry and diagonal borders), done; commits 49323c4, f45126e, afc6753 + the final test/log commit.**
  **Tools (prov.rs, measuring only, off unless set):** `GEODE_PROV=1` tags every patch border edge by what made it and prints `PROV` lines;
  with `GEODE_QUAD_PNG` it draws `<prefix>prov{0,1}.png` (patches pale, borders coloured: black shape owner, blue face, green axis, teal tile,
  brown ring/grid, orange plane split, purple strips, red cut5, pink cut5-aimed, dark red cut6, yellow cut-second; honours GEODE_FOCUS/
  FOCUS_YAW/PITCH/PNG_SIZE). Same-label borders are credited to the stage that split the nearest common ancestor of the two patches (a
  parent chain per patch id), not to the newer id. `GEODE_PROV=cuts` / `turns` print each 5/6-corner patch's corners with the border's turn
  (degrees), patches meeting, gap to the previous corner; `turns` also the junctions that are not corners with a turn of 35-60.
  `GEODE_MIRROR=1|list|list,all` pairs patches with their mirror twins after the proxy and after every stage (`MIRROR` lines: agree%,
  patches per side, pairs, unpaired count and area share, pairs with different corner counts; `list` the worst unpaired with born stage).
  Planes come from `fill_tests::mirror_planes` (tests only). Switches for before/after: `GEODE_PROXY=plain`, `GEODE_SOFT_CORNER=0`,
  `GEODE_STRIP_CHORD=2.5` give the old behaviour. Unit test `a_box_with_two_mirrored_slots_gets_mirrored_patches` (a guard only: it also
  passes with the old proxy, the model is too simple to separate them).
  **Provenance (border length by origin, % of total), TopoChallenge before (soft 0, plain proxy, chord 2.5) edge 0.1: shape 47.5, face 17.6,
  axis 18.7, ring 7.4, tile 0.2, split 0.4, strips 3.1, cut5 3.0, cut6 1.0, cut6-aimed 0.2, cut-second 0.5, runs 0.4. After (0.05 and 0.1):
  shape 50.5, face 19.6, axis 21.5, ring 2.8, tile 0.2, split 0.9-1.0, strips 1.2, cut5 0.8, cut6 1.1.** TopoTest07 (0.1, after): shape 35.7,
  ring 26, axis 20.8, tile 8.7, split 2.2, strips 2.0, cut5 2.7 + aimed 0.3; 08: face 27.5, axis 36.3, shape 19.3, tile 8.4, split 2.2, cut5 6.4;
  06: all natural (ring 23, axis 31, shape 26, face 20). So: natural label borders are 85-100% of the length and follow the primitives'
  own division. **The diagonals are** (1) `four_corners` cuts (cut5/cut6/cut-second, red), by design a straight cut from a corner to the
  middle of the opposite side; (2) `strips` cuts (purple): the slot field's diagonal between a slot end and the far corner of the wall cell
  is a strips chord of 2.0 widths (junction to junction, the only junction on the far side was the corner); (3) plane splits (orange) are
  along the owner's axes, not diagonal; (4) 'shape' (black) borders across a blend between two shapes (the sphere/cylinder crossing in
  TopoTest03, 47% of TopoChallenge's length) run where two distances tie: diagonal-looking but they are label changes, not made by a stage.
  **Why a diagonal appeared where its mirror twin had none (instances, TopoChallenge 0.1):** patch 501716 (z>0, 5 corners) was cut by cut5
  because of a corner at (0.231, 0.554, 0.512) with border turn 46 degrees; its twin patch 28113 (z<0) saw the same vertex (0.231, 0.554,
  -0.512) at 43 degrees (below the 45-degree threshold of `corner_points`, cosine 1/sqrt2): 4 corners, no cut. The real turn is about
  45 (the 45-degree lines of rounded edges and diagonal rim lines are everywhere: the PROVCUT turns are spread evenly over 40-60), so the
  proxy's noise decides. The same knife-edge flips `split` (corner count outside 3..6) and `strips` decisions. Other 5th corners are two
  corners 2.0-3.0 proxy sides apart (merge window reach/2 = 2.0).
  **First non-mirror-equal stage (TopoChallenge 0.1, original code; unpaired patches / area):** proxy (twin vertices within 0.01 side: 8%;
  0.5 side: 96%), runs 9 / 0.04% (small patches near the slot field: ring/grid label noise), dissolve 12 / 0.19%, split 19 / 1.71%, strips
  32 / 4.17%, fold 34 / 4.39%, absorb 32 / 4.55%, final (after four_corners) 50 / **15.41%**, 11 pairs with different corner counts.
  So the labels are nearly equal; the layout diverges at the stages that count corners.
  **Proxy causes (measured with `GEODE_LAYOUT_RELAX=0` and an aligned grid):** (a) the sample grid is `lo + i*step` from the bounds, so a
  plane through 0 sits at an arbitrary phase of it: twin share 11%; with samples on the planes through 0 and no relax it is 99.98%; (b) the
  fixed quad diagonal of `surface_nets` (a mirror turns it into the other diagonal) and 5 relax rounds (neighbour sets differ with the
  diagonals) leave 28.7% with the aligned grid alone; (c) with the mirror-invariant diagonal (shorter, ties to the vertex nearest the origin)
  95.8% within 0.01 side, 97.6% within 0.1. So the user's suspicion (marching-cubes triangle direction and precision) was right in part:
  grid phase and diagonal direction, not float precision.
  **Fixes, each measured (TopoChallenge 0.1 unless said; unpaired = patches / area share at `final`):**
  1. *Soft corners* (patches.rs `shared_points`): beyond four corners the softest one, if its turn is under `GEODE_SOFT_CORNER` = 60 degrees
     and under 0.75 x the mean turn of the others, is not a corner (a regular hexagon keeps its six). Unpaired 50 / 15.41% -> 34 / 4.37%,
     patches 302 -> 290, cut5 border 3.0 -> 1.0%, split 0.4 -> 0.0%. (50 degrees: 39 / 7.55%; 75: 29 / 3.03% but more crossings.) Harness vs
     base: 01 28 -> 27 patches, 02 51 -> 48, 04 254 -> 248, 05 60 -> 58, 07 145 -> 143, 08 105 -> 101, flipped 04 0.05 171 -> 176, 07 improved
     (0.08 flipped 2 -> 0, crossing 10 -> 4), 09 flipped 3 -> 0, folded 8 -> 0.
  2. *Symmetric proxy* (`sdf_mesh::raw_mesh_symmetric`, used by the layout; samples on the coordinate planes through 0, quads cut along the
     shorter diagonal, a tie along the diagonal through the vertex nearest the origin): TopoChallenge 0.1 unpaired 34 / 4.37% -> **5 / 1.79%**,
     pairs with different corner counts 0, patches 290 -> 261 (130/131 per side), sym= 69% -> 89%, bad 6.29 -> 3.02, flipped 1 -> 0, crossing 16 -> 2.
     Harness (soft60 -> proxy1) `sym=` 0.05/0.08/0.1: 02 81/73/75 -> 89/98/98, 03 32/41/42 -> 64/92/95, 04 43/57/62 -> 82/97/97, 05 60/72/65 ->
     99/100/100, 06 61/82/97 -> 89/88/93 (0.1 down from 97), 07 65/82/73 -> 80/77/97, 08 50/60/77 -> 87/88/84, WaterBasin 79/83/85 -> 95/94/96;
     patch counts per half now equal on 02, 03, 04 (124/124, was 131/123), 05, 06, 07 (71/71), 08 (51/51). Bad % down on 04 (1.17 -> 0.37 at
     0.05), 05, 01; **TopoTest09 (closed-only) worse: patches 342 -> 355, crossing 0/2/0 -> 28/28/27, folded 0/6/24 -> 12/12/34, bad 1.06/3.66/4.97
     -> 2.47/5.80/9.04; still open 0, multi 0.** Totals base -> proxy1: patches 3759 -> 3738, flipped 379 -> 384, crossing 33 -> 83 (all 09), folded
     47 -> 58, bad 32.9 -> 33.5.
  3. *Strip chords* (`strips`, `GEODE_STRIP_CHORD` 2.5 -> 1.8 widths): removes the diagonal chord of the slot field wall cells. TopoChallenge
     0.1: patches 261 -> 251, bad 3.02 -> 3.11, flipped 0, crossing 2 -> 4. Harness proxy1 -> chord18: 07 142 -> 136 patches, bad .75/1.07/1.19 ->
     .51/.76/.86, flipped 0, crossing 0; 09 355 -> 331 patches, bad 2.47/5.80/9.04 -> 2.14/4.94/5.99, flipped 3/3/10 -> 5/7/5, crossing 28/28/27 ->
     31/31/31; 08 102 -> 100, 04 same. Totals proxy1 -> chord18: patches 3738 -> 3642, flipped 384 -> 385, crossing 83 -> 93 (09), folded 58 -> 44,
     bad 33.5 -> 28.3. **Failed/rejected:** chord 1.4 (harness chord14): bad 29.9 but 07 flipped 0 -> 7, crossing 0 -> 25 at 0.05; 1.8 and 2.0 on
     07 are clean.
  **Final numbers vs the TopoTests plan's last TopoChallenge run (p_final_tc) and the baseline `base` (`target/topo-shots/chord18`):**
  TopoChallenge edge 0.05: patches 302 -> 251, flipped 5 -> 0, crossing 23 -> 14, folded 10 -> 0, bad 2.07 -> 1.24, irregular 824 -> 775, sym=
  79% (halves 125/126), unpaired 5 / 1.79%. Edge 0.1: patches 302 -> 251, flipped 1 -> 0, crossing 9 -> 4, folded 2 -> 0, bad 6.32 -> 3.11,
  sym= 89% (halves 125/126). Patch counts equal at both edges. TopoTests table (totals, 30 runs): patches 3759 -> 3642, flipped 379 -> 385,
  crossing 33 -> 93 (09 only: 0/2/0 -> 31/31/31), folded 47 -> 44, bad 32.9 -> 28.3; 07: 0.05/0.08/0.1 flipped 2/2/0 -> 0, crossing 6/10/9 -> 0.
  Pictures: `target/prov/tc10_prov0.png`/`prov1` (before), `fin0.1prov0/1.png`, `fin0.05prov0/1.png` (after), `slot_before_prov0.png` and
  `slot_after_prov0.png` (slot field close-up: the random diagonal on the left only, then mirror-equal diagonals, then none after the chord fix is in
  `fin*`), `TopoTest06_/07_/08_prov*.png` (target/prov), `t03_prov0.png`.
  **Left:** (1) 5 unpaired patches on TopoChallenge: the wall at x = -0.6 (patch 539709 vs 539711/539712) is plane-split once on one side and
  twice on the other: the split picks the best of several equal-scoring planes by iteration order (`split` loop: first of k = 0..3 and of the
  median/hole cuts wins); a tie-break by geometry would fix it. (2) The proxy is 96% mirror-equal after the 5 relax rounds: the relax uses the
  neighbour sets, which differ with the diagonals only if the rule ties; the rest is the projection tolerance. (3) Tie-breaks by vertex index
  remain in `loops` (start at the smallest id), the cut5 `then(a.cmp(&b))`, the cut6 `min_by` and `aimed_best`; they did not show as first causes.
  (4) 09 got worse in crossing (torture test, closed only). (5) Planes not through 0 (a model mirrored about its box middle) are not aligned.
  (6) The fill bank in `target/bank` is stale (patches.rs and the proxy changed): regenerate with `sh tools/fill_bank/dump.sh` before using
  `fill_bank`. (7) cut5 is still 6.4% of TopoTest08's border (aimed/plain cuts of 5-cornered curved patches), 'shape' blend-tie borders are 20-50%.
- **Phase 2b (tie-breaks, corner knife-edge), commit a337929 + this log commit.** (Items 1, 2, 4, 5 done; 3 not done.)
  **1. Geometric tie-breaks** (`patches.rs`, `GEODE_TIE=0` restores the index ones): `gkey` (absolute coordinates in units of the triangle side,
  invariant under a reflection in a plane through 0) and `steps` (values quantised so noise-level differences tie) are used in `loops` (start vertex),
  `dissolve` (the round visits patches by centroid key, not by patch id: ids are union-find roots, twins get unrelated ids and the visit order decided
  which twin was joined first), the plane split (even-count median is the mean of the two middle values; equal scores go to the cut nearest the shape's
  middle), cut5 (cost in fifths of a side, then corner key), cut6 and the reflex choice, `aimed_best` (score in hundredths of a radian, then end-point keys).
  **Effect, harness `tie1` vs `chord18` (30 runs):** patches 3642 -> 3648, flipped 385 -> 371, **crossing 93 -> 0, folded 44 -> 12**, bad 28.3 -> 22.9
  (TopoTest09 0.05/0.08/0.1: crossing 31 -> 0, folded 12/20/12 -> 0/12/0, bad 2.14/4.94/5.99 -> 1.07/2.99/3.23, flipped 5/7/5 -> 0/3/0; the rest of the table
  unchanged to +-0.1 bad). `sym=` mixed: 04 0.05 82 -> 87, 07 0.05/0.08 80/79 -> 84/81, 09 81/83/81 -> 81/86/85 (halves now 172/161 vs 167/164), but 06 0.08 88 -> 82,
  08 0.08/0.1 82/87 -> 80/85. **TopoChallenge** (not in run_all): 0.05 patches 251 (125/126), sym 79.3 -> 85.1, bad 1.24 -> 1.04, irregular 775 -> 759, flipped 0, crossing 14,
  **unpaired 5 -> 7** (1.79% -> 1.89% of area); 0.1: sym 88.1 -> 86.7, bad 3.11 -> 3.19, unpaired 5 -> 7, crossing 4. So the tie-breaks fix the order effects but
  did NOT fix the TopoChallenge wall; its cause is different:
  **Diagnosis of the 5-7 unpaired (wall x = -0.6, shape 2 face 7, patch 249141 and its pieces):** it is not a tie. The wall is one patch spanning both sides of z = 0.
  On z < 0 the 'runs' stage leaves three specks of 7-9 triangles at the ends of the slot strip (label noise where the ring/grid labels meet the wall); they add junctions,
  so the border run strip/wall is cut into short runs and `curved_borders` marks the run as sharp (more than half bent) with no flat piece at all (`flat` = none), so the
  strip cannot dissolve into the wall and stays a separate patch with its two corners on the wall. On z > 0 there are no specks, one run of the border has a tiny unmarked
  bit (0.005 long, one edge), so the strip dissolves. Then the wall has 3 corners on one side and 2 on the other, and the plane split needs a second cut on the side with 2.
  The first decision that differs is the sharp marking of a border run after the specks, so it is proxy/label noise amplified by a per-run majority vote.
  **Failed attempt A (dissolve needs a flat border of at least n sides: `GEODE_FLAT_LEAST` 2 and 4):** TopoChallenge 0.05 unpaired 7 -> 11, flipped 0 -> 2, folded 0 -> 6:
  the strips simply stay as patches elsewhere, asymmetrically. Removed.
  **2. Corner threshold knife-edge: two attempts, both rejected, code removed.** B: turn measured as the mean of the cosines at reaches 0.75, 1, 1.5 x the 4-side reach
  (`GEODE_TURN_SMOOTH`): TopoChallenge 0.05 / 0.1 unpaired 7 -> 8, flipped 0 -> 3 / 2, folded 0 -> 10 / 6 (longer arms cut round rounded corners and merge the diagonal-rim
  turns at 45 with their neighbours). C: the soft-corner rule extended to four-corner patches (turn < 50 degrees and < 0.6 x the mean of the others, `GEODE_SOFT3`): unpaired 7 -> 7,
  pairs with a different corner count 0 -> 1, no gain. Why: the real turns of rim lines are about 45 degrees (spread evenly over 40-60), so any absolute threshold on a
  noisy turn flips some twin pair; smoothing only moves where it flips, and a relative rule turns 3-vs-4-corner decisions into the same knife-edge. A real fix needs the
  decision to see both twins (not possible without mirror knowledge in the builder) or a layout that does not care whether the soft corner exists.
  **3. Planes about a box middle other than 0: not done.** `raw_mesh_core(aligned)` aligns the grid with planes through 0 only; the plane test is in `fill_tests::mirror_planes`
  (tests only) and a mirrored model about its box middle would need that test moved to non-test code, the grid phase set so the plane is a grid plane
  (`lo = plane - ceil((plane - lo)/step)*step`) and `split_quads_symmetrically`'s tie rule measured from a point on the plane instead of the origin. No shifted model to verify it
  on (the library is read-only), so left.
  **4. New Phase 1 baseline (bank regenerated after a337929, `fill_bank`, 2683 patches in 21 banks, 48 s):** bad 0.52%, flipped 327, crossing 3, folded 9, squareness 0.731,
  irregular 7379 (valence 3: 3828, 5: 2208, 6+: 25, border 1318; minimum 505, excess 6874), knot>=3 779 patches, max knot 13, size-ratio p90 mean 1.140, replay_diff 0.
  By sides: 3: 387 patches (bad 0.91%, flipped 44, crossing 2, sq 0.656, irregular 681, knot>=3 31, max knot 6); 4: 2200 (bad 0.44%, flipped 283, crossing 1, folded 9, sq 0.745,
  irregular 6116, knot>=3 691, max knot 13); 5: 70 (bad 0.34%, sq 0.777, irregular 380, knot>=3 42, max 7); 6: 26 (bad 0.89%, sq 0.700, irregular 202, knot>=3 15, max 9). The patch
  set changed (2808 -> 2683 patches) so these are not comparable with the Phase 0 numbers. Worst: TopoTest04 0.05 patches 549667/549668/549671/549676 (4 sides, 30 flipped, thin curved
  strips), TopoTest08 0.05 682698/682709 (242 quads, 46 irregular), TopoTest05 556710 (knot 12). `fill_game_levels` (163 levels): 3 corners median gap 10.0 (76% over 5), 4 corners 0.0 (21% over 5),
  5 corners 1.0, 6: -0.0, 7+: 0.1 (36% over 5), 5+ 0.0 (20% over 5); all 0.1; unchanged from Phase 0 (the filler did not change).
  **5. Final harness `tie1` and tests:** `cargo test --release quadfield` 53 pass, `composer_gpu` 6 pass. `target/topo-shots/tie1`, diagnostics in `target/p2b`.
  **Left:** the sharp-run vote on short runs next to 'runs' specks (a speck-removal pass before `curved_borders`, or marking a run by its length-weighted majority over the whole
  chain between corners instead of junction to junction, is the lead for the wall); item 3 above; TopoTest04/05/08 worst patches (filler).
- **Filler-quality agent, step 1: diagnosis (before any change).** Baselines re-run: bank (`target/p1/bank0.txt`) and game table (`target/p1/game0.txt`) equal the numbers above.
  Pictures: `tools/fill_bank/draw_fill.py <game dir> <png> <ids...>` draws the game fills with 3s red, 5s blue, border roles green
  (`target/p1/pics/g3.png` 3-corner levels, `g4.png` 4-corner, 7+ and a few 5/6 ones); bank `target/bank/worst.png`.
  **3 corners (gap 10, 76% over 5):** every game triangle goes through `moved_corners` (way 2): one grid whose four corners are put on a
  triangle border, so a real corner becomes a side point with 2 quads (border irr 3-4, interior 0), the grid is squashed into a 60-degree
  wedge (three_quarter 26 vs 55, snowman 47 vs 69; squareness 0.29-0.55). The searched filler is not asked: `tile_three()` (GEODE_TILE_THREE) is off.
  **With `GEODE_TILE_THREE=1` the game table moves 3 corners: median gap 10.0 -> 1.6, share over 5: 76% -> 29%, over 10: 48% -> 5%, irr 3.24 -> 2.38
  (human 3.81), score median 48.2 -> 57.6 (human 58.5).** Bank (flat triangles only, 163 of 387): flipped 44 -> 0, bad 0.91 -> 0.80%, sq .656 -> .686,
  but irregular 681 -> 937 (+256: interior 3s +126, 5s +44, border +86), knot>=3 31 -> 52. So the earlier "no gain" came from reading the bank's
  irregular count, which the game does not score and humans spend (3.8 on triangles); squareness and flips are what the switch buys. The remaining price (knots) is for the objective/cleanup.
  **4 corners (21% over 5; crag_442182 10 irr vs 4, sphinx_384206 12 vs 6, drop/rhombus 6 vs 4/2, knot 6):** all are unequal-sided flat quads, filled by tile (`tile_four`):
  the picture shows a transition row as a *string* of 3-3-5 / 3-5-3 points right behind the row (knot 6), and the winner is the squarest candidate: the objective is squareness
  only, with `TEMPLATE_MARGIN` 3 keeping the template; nothing prices a knot, nothing can slide or merge the like pairs afterwards (settle keeps topology).
  **Bank worst 20:** all 4-sided: TopoTest04 0.05 549667/68/71/76 (33 quads, 30 flipped, thin curved strip), 08 682698/682709 (242 quads, 46 irr, knot 7), 05 556710/541883 (knot 12, 27 irr),
  01 251770 (36 irr, knot 11), 04 18543/30970 (447 quads, 36 irr), 03 (324 quads, 32 irr): big 4-sided curved patches with unequal sides, a long transition ladder = one irregular
  pair per row step, size ratio and knots (orange on worst.png) strung along the rows, i.e. the same cause as the game's 4-corner losers at bigger scale; irregular count grows with D, human fit 1.4 + 0.56 D.
  **7+ (irr 4.29 vs 2.93, 36% over 5; drawn_12 51 vs 68):** `Quads::cut` splits at the shortest chord corner i to i+3 with the chord count by length, not by what fills; the 3-5 strings sit
  at the cut end (picture) and the two halves are not searched against each other.
- **Filler-quality agent, status at the usage pause (branch quad-filler, nothing running).** Done and committed: step 1 diagnosis (e020512), step 2 (`tile_three` on by default and tried before the
  wedge; `GEODE_TILE_THREE=0` off): game 3 corners median gap 10.0 -> 0.7, over 5 76% -> 19% (29% after step 3, noise of one level); bank 3-sided flipped 44 -> 0, bad .91 -> .79%, sq .656 -> .690,
  irregular 681 -> 817; harness `three` vs `tie1`: flipped 371, crossing 0, folded 12 unchanged, bad 22.94 -> 22.98, quads -1% (`python tools/topotests/cmp_tables.py`). Correction to the step 1 text: most, not every,
  game triangle used `moved_corners` (three were wedges, three way 0). The bank's `replay_diff` is stale truth (recorded with the old switch), not a regression; no `dump.sh` needed unless `solve`/`patches.rs` change.
  Step 3 (tile/obj.rs, shared objective in tile's pick and `four_best`; weights GEODE_OBJ_SCALE 0.6, GEODE_OBJ_SMOOTH 0.3; full weights hurt the game's 3 and 5 corners): bank irregular 7515 -> 7167, knot>=3 790 -> 684.
  **Step 4 (tile/clean.rs, hooked in `Quads::patch` via `cleaned`; edge rotation + quad collapse, steepest first, objective = squareness gain + obj price, border fixed, rejects folds):
  UNCOMMITTED at this note except for what the next commit takes (commit follows this entry).** Numbers (bank, before the cheap pre-filter / slides default): irregular 7167 -> 4648, knot>=3 684 -> 264, max knot 12 -> 7, bad .52 -> .40%, sq .737 -> .751,
  flipped 283 -> 285, folded 9, crossing 3, euler_fail 0; with slides on (default now): irr 4678, knot>=3 269, max 7, bad .39. Game (step 4): 4 corners irr 2.79 -> 2.39 (gap>5 still 21%), 5 corners gap>5 12%, 6: 6%, 7+: 29%.
  fill_equivariance (stride 10): b 96.7%, c 55.8, d 58.7, e 100 (unchanged). **Pending:** (a) SPEED: `every_even_border_fills` went 11 s -> 87 s (the cleanup costs ms per patch; bank wall 47.7 -> 54.2 s, +14%), whole-model time (TopoTest08 0.05) not yet measured; the quadfield suite took 298 s before the pre-filter, recheck;
  (b) full harness for step 4: `TOPO_SDFS="H:/My Drive/NoiserLibrary/SDFs" TOPO_OUT=/e/_Noiser/target/topo-shots sh tools/topotests/run_all.sh /e/_Noiser clean1` (14 min), compare with `python tools/topotests/cmp_tables.py target/topo-shots/three/table.txt target/topo-shots/clean1/table.txt`;
  (c) steps 5 (7+/curved strips) and 6 not started; ideas: two-step moves in clean, cleaning inside tile candidates, a chord search for n > 6.
- **Filler-quality agent, second session (speed, harness, candidates).** Commits: cleanup pre-filter (geometry only for the 8 best steps by topology per pass, `GEODE_CLEAN_STATS=1` prints per-patch cost),
  then "the searched filler cleans each candidate before it chooses" (`GEODE_CLEAN_TILE=0` off, `GEODE_CLEAN=0` turns the whole cleanup off).
  **Speed:** clean::run is only 18 s of 615 thread-seconds on the bank (78% of it the 6-12 round local settles of judged steps, 0.5 ms each); the rest of the cost is the surface settle after a changed patch. Bank wall 45.6 s (off) -> 51-54 s.
  Whole model, `filling the patches` stage: TopoTest08 0.05 22.6 s -> 24.3 s (+8%, cleanup only) -> 26.4 s (+17%, with candidate cleaning); TopoChallenge 0.1 1.22 s -> 1.91 s (stage only, under a second). End to end the share is smaller (the stage is
  not the whole run; StoneLantern not timed). `cargo test --release quadfield` is 54 pass in 73 s, not 12 s: `every_even_border_fills` (about 20k synthetic fills, no surface) went 11 s -> ~70 s; the real tests are unchanged.
  **Harness (vs tie1, 30 runs):** `clean1` (cleanup in Quads::patch only): flipped 371 -> 372, crossing 0 -> 2 (TopoTest05 0.1), folded 12 -> 12, bad 22.94 -> 20.87. `clean2` (plus candidate cleaning): same flipped/crossing/folded, bad 22.94 -> 21.77.
  Better: 01 0.1 1.57 -> 0.45, 04 0.05 0.38 -> 0.09, 08 0.05 0.13 -> 0.04, 05, 03; **worse: 07 0.1 bad 0.85 -> 1.77, 09 0.08/0.1 2.99/3.23 -> 3.77/3.94 (torture models), 05 0.1 two crossing pairs** (cause not found; look at the cleaned patches next to rounded rims: a collapse
  moves a point the neighbour patch's relax did not see). `target/topo-shots/clean1`, `clean2`.
  **Bank now (clean2):** irregular 4682 (7379 at baseline), knot>=3 221 (779), max knot 11 (13; 4-sided only, 5/6-sided <= 6), bad 0.44%, flipped 284, crossing 3, folded 9, sq 0.750, p90 1.125, euler_fail 0. By sides: 3-sided knot>=3 10, 5-sided 21.
  **Game now:** 3 corners median gap 0.7, over 5 24%; 4 corners median 0.0, over 5 11% (was 21%), over 10 7%; 5 corners over 5 6%; 6: 6%; 7+: 29% (irr 3.5 vs human 2.93). `target/p1/game5.txt`.
  **Not done:** step 5 beyond reading: 7+ patches already go through `tile` (whole) so a `Quads::cut` chord search would only help non-flat ones; the thin curved strips (TopoTest04 549667.., flips) are untouched (the bank counts them as an upper bound);
  next ideas: two-step cleanup moves, a crossing guard in `cleaned` (check the patch's faces against the neighbours' near the border), the 07/09 regressions.
- **Phase 1c agent (clean3: fixing the clean2 regressions).** Commits: crossing guard, squint objective, candidate dedupe + this log.
  **(1) TopoTest05 0.1 crossings (2 pairs, mirror twins).** Cause: patch 701196 (4-sided, 19 quads, wraps a rim; twin 701192) lost a quad to a *collapse* whose result is a quad made only of
  border points (so it is not among the quads touching a movable point, which is all `judge_step` looked at); that quad joined border points over a concave side and crossed the neighbour
  patch 375494. Same with `GEODE_CLEAN_TILE=0`, so it is `Quads::cleaned`, not candidate cleaning. Fix (clean.rs): `Outline` (border seen along its mean normal) and a step is refused when it leaves more
  quads across the border than before (centre outside, or the middle of a chord between two non-neighbouring border points outside), judged on every quad that contains a changed point. 05 0.1: crossing 2 -> 0, bad 4.27.
  **(2) TopoTest07 0.1 bad 0.85 (tie1) / 1.22 (clean1) / 1.77 (clean2).** Per patch (`GEODE_LAYOUT_DIAG=1` PATCHBAD, CLEAN=0 vs CLEAN_TILE=1): seven small 4-sided curved patches (8 quads) became 11 quads with 2 bad each, plus
  two 3-sided ones. Cause (`GEODE_TILE_LIST=1` prints every candidate: plain score, penalty, squint count): the objective charges an irregular point per quad, so on 7-8 quad patches one point is worth 2 game points, and
  `TEMPLATE_MARGIN` 3 then keeps a template that squints (3 quads with a corner outside 30..150) over a search fill with 1 or none (plain 22 vs 17). Fixes: `obj::penalty` charges 0.3 quads' worth per squinting quad
  (`GEODE_OBJ_SQUINT`), the template margin is not given to a template that squints more than the best fill, and `cleaned` refuses a result with more squinting quads or a quad flatter than min(worst before, 0.1)
  (that last guard stopped a thin patch whose cleaned layout put an interior point 0.13 spacing from a border point and crossed the neighbour: crossing 4 -> 0). 07 0.1: bad 1.77 -> 1.04, crossing 0.
  **(3) TopoTest09:** shares nothing with the 07 cause beyond the squint charge; 0.08/0.1 3.77/3.94 -> 3.75/3.92 (tie1 2.99/3.23), still closed (open 0). Not worked on.
  **(4) Speed: NOT solved.** Candidates are now deduplicated (the search finds the same layout up to six times; each distinct one is cleaned once, the result copied) and `clean::run` takes a `looked` argument.
  Top-3-only candidate cleaning: no faster (26.5 s vs 26.9) and worse on the game (4 corners over 5: 11% -> 15%, 3 corners 24% -> 29%), so every distinct candidate is cleaned (`CLEANED` 10). A shorter post-clean settle (2 rounds)
  and 3 geometric looks per pass: no faster either (26.3, 26.5). Measured by `GEODE_CLEAN_STATS=1`, the whole of `clean::run` is only 1.2 s thread-time on TopoTest08 0.05 (251 calls, 0.4 s of it geometry), so the +2.5-5 s of the
  filling stage is NOT the cleanup steps: look at what else differs per cleaned candidate (the projected relax after the cleanup, `penalty`, a winner that now differs and is settled again in `cleaned`).
  TopoTest08 0.05 filling stage (same session, back to back): CLEAN=0 22.5 s, CLEAN_TILE=0 24.3 s (+8%), now 27.6 s (+22%; the earlier +17% was 26.4 s: noise is about 1 s).
  **Harness clean3 vs tie1 (30 runs):** patches 3648 = 3648, quads 141426 -> 139550, flipped 371 -> 372 (04 0.05 168 -> 169; same as clean1/clean2), **crossing 0 -> 0, folded 12 -> 12**, bad 22.94 -> **20.84** (clean1 20.87, clean2 21.77).
  Per model vs tie1: 01 0.1 1.57 -> 0.45, 04 0.05 0.38 -> 0.09, 08 0.05 0.13 -> 0.04, 05 0.1 4.86 -> 4.27, 07 0.1 0.85 -> 1.04 (was 1.77), 09 0.08/0.1 2.99/3.23 -> 3.75/3.92 (worse), rest equal or better. `target/topo-shots/clean3` (`clean3_top3` is the top-3 variant: bad 20.67).
  **Game (fill_game_levels):** 3 corners median gap 0.7, over 5 24%; 4 corners median 0.0, over 5 11% (with top-3: 15%); 5 corners 12%; 6: 6%; 7+: 29%. `cargo test --release quadfield` 54 pass, `composer_gpu` 6 pass.
  **Left:** speed (above); 09's bad share; 07 0.1 still 0.19 above tie1 (small curved patches: the per-quad irregular charge is large there; scaling it by patch size is the next try).
- **Phase 3 agent (patch builder: twins, re-ablation, merge pass).** Tools: `target/p3/` (scripts `run.sh` TopoChallenge with GEODE_MIRROR, `tc.sh exe tag edge ENV..` one-line TopoChallenge summary,
  `ablate.sh`, `runexe.sh exe tag "edges" ENV..`; they run copies of the test exe in `target/p3/bin` so source edits do not disturb a long run). Harness tags in `target/topo-shots`: `off_<stage>` (0.08 only), `m1..m3`, `p3a`, `p3` (final).
  **(1) TopoChallenge unpaired twins (7 at 0.05 and 0.1): three attempts, none kept, the earlier diagnosis was incomplete.** (a) swallow: a patch under 10 triangles joins the neighbour across its longest border before the first
  `curved_borders` (9 specks joined, unpaired at the dissolve stage 4 -> 1, but at `final` still 7, patches/quads/bad identical): the specks were not the cause. (b) `curved_borders` votes once per pair of patches instead of per run between junctions: no change at all.
  (c) a border between triangles of one (layer, shape, face) is never sharp (`GEODE_SAME_FACE`): TopoChallenge 0.1 unpaired 7 -> 3 but flipped 0 -> 2, folded 0 -> 8, bad 2.52 -> 3.13 (0.05: bad 0.71 -> 1.32, irregular 454 -> 504); harness 0.08 only 09 changed: crossing 0 -> 6, flipped 3 -> 9. Rejected, code removed.
  **Finding that corrects the earlier note:** with the specks gone the z<0 strip (patch 189192, 236 triangles) still has NO flat border at all (`flat: None`, all its borders to box faces and wall are marked bent), while its z>0 twin (354073) is dissolved only through one
  unmarked edge run 0.005 long into a *different* patch (351028). So the twin that dissolves is the accident (a 4-edge contact), not the one that stays; the "minimum flat border" rule was tried before and was worse, so this is recorded as failed twice.
  **(2) Re-ablation with the new filler, edge 0.08, all ten models, vs clean3 (patches, flipped, crossing, folded, bad; clean3 totals: 1216, 115, 0, 12, 7.39):**
  despeckle off 1217/115/0/12/7.61 (marginal: 09 +0.24, 05 +0.13, 01 -0.14; TopoChallenge 0.1 off: 253 patches, bad 2.48 vs 2.52, irregular 439 vs 415) keep;
  dissolve off 1233/114/0/8/8.10 (07 bad 0.52 -> 1.15, +17 patches) keep; fold off 1261/115/1/12/9.07 keep; absorb off 1260/112/7/0/8.87 (09 crossing 7) keep; aimed off 1218/115/4/12/7.45 (07 crossing 4) keep;
  strips off 1197/100/0/0/7.16 at 0.08 (better on 04, 09, worse on 07) but TopoChallenge 0.1 strips off: 241 patches, flipped 0 -> 2, folded 0 -> 5, bad 2.52 -> 3.10: keep (the slot field needs it);
  rings off 1015/513/6204/395/19.0 (needed, hugely); junctions off 1216/151/89/49/40.3 (needed); split off 1187/129/39/39/9.72 (needed); even (fill.rs) off 1216/115/0/12/7.30 and 2.5% fewer quads (34486 -> 33629): not needed for defects any more, bad -0.09 within noise
  (05 -0.31, 08 -0.21, 09 +0.38, 01 +0.05): left on, worth a look with the game score. **No stage could be removed**: every one still earns defects or patches; the 'needed' claims for split and junctions hold (and rings). Tables: `python tools/topotests/cmp_tables.py target/topo-shots/clean3/table.txt target/topo-shots/off_<stage>/table.txt` (0.08 rows only; compare with the 0.08 rows of clean3).
  **(3) Merge pass (`patches/merge.rs`, on by default; `GEODE_MERGE=off` turns it off).** After the layout (after `four_corners`, before `join_poor`/arcs) neighbours A, B are merged when every edge of their border lies between triangles of the same (layer, shape, face) (an axis/tile/ring/strip/plane cut, not a
  shape or face change) and none is a `curved_borders` bend; the merged outline must be a disk with 3 to 4 corners (`GEODE_MERGE_SIDES`), no neighbour's corner may sit on the removed border, and at most 60 quads (`GEODE_MERGE_QUADS`; pairs whose area is over 1.5 x that are not even tried: they cost 25 s on TopoTest08 0.05 for 0 merges, now 0.8 s).
  Trial: the arcs are traced and counted as the real fill will (`trace_arcs` factored out of `run`, `fill::border_points` = the solve and the spread of points), A, B and the merged patch are each filled alone with `fill_alone`, and `Alone::value` = the game's score (mean squareness x min(1, par/quads)^0.3) less `tile::obj::penalty`; merge when
  value(merged) - quads-weighted value(A, B) >= `GEODE_MERGE_GAIN` (3 game points), the merged fill has no more broken quads (`judge::bad`) than the worse part. Greedy: largest gain first (gains in 1/20 points, then geometric key of the centroid), a patch in one merge a round, at most 8 rounds, per-patch and per-pair values cached across rounds.
  Not run for `patches_only` (the Composer preview): its colours and the `composer_gpu` parity tests stay on the unmerged builder labels; **the final layout therefore differs from the preview by the merged patches** (`prov` pictures and `MIRROR stage=final` are also pre-merge; `MIRROR stage=merge` and the quad pictures are after).
  **Tuning (0.08, vs clean3, totals):** tolerance 0 / no margin (m1): patches 1216 -> 1069 (-12%), flipped 115 -> 101, folded 12 -> 13, bad 7.39 -> 7.49, but `sym=` 04 97.9 -> 66.4, 06 83.7 -> 51.5 (one-sided merges and 9 patches straddling the mirror plane that the 57%-equivariant filler fills unevenly). Margin 1 (m2): 1149 patches, bad 7.19, folded 13, sym 04 77.9.
  Margin 3 (m3): 1179, flipped 101, folded 13 (04 0.08 one folded edge), bad 7.29. TopoChallenge 0.05 with margin 3: a 71-quad merge gave flipped 1, folded 1, bad 0.71 -> 0.84, hence the 60-quad cap (then flipped 0, folded 0, bad 0.70, sym 83.3 -> 85.2).
  Failed on the way: counting the trial's broken quads in the *parts'* value (the plain `fill_alone` projection breaks parts next to thin walls that the real fill does not): more merges, TopoChallenge 0.1 crossing 4 -> 12, sym 89 -> 76. Removed.
  **Final harness `p3` (three edges, 30 runs) vs clean3:** patches 3648 -> 3585 (-1.7%), quads 139550 -> 139492, flipped 372 = 372, crossing 0 = 0, folded 12 = 12, bad 20.84 -> 20.33 (03 0.1 1.01 -> 0.71, 04 0.08 0.10 -> 0.03, 04 0.1 0.11 -> 0.06, 09 3.75/3.92 -> 3.70/3.86, 07 0.1 +0.01, 05 0.08 +0.01).
  Patches per model: 04 0.08/0.1 248 -> 240, 09 0.05 333 -> 319, 07 136 -> 134/131/133, 06 152 -> 149/148, WaterBasin 68 -> 67/66, 03 and 02 0.1 48 -> 47. TopoChallenge (not in the harness): 0.1 patches 251 -> 247, flipped 0, crossing 4 = 4, bad 2.52 -> 2.62, irregular 415 -> 388, sym 89.3 -> 86.1;
  0.05 patches 251 -> 249, flipped 0, crossing 14 = 14, folded 0, bad 0.71 -> 0.70, irregular 454, sym 83.3 -> 85.2. **Cost:** `sym=` mean over the 18 rows that have it 88.5 -> 86.7 (worst: 03 0.1 81.1 -> 65.6, 09 0.05 81.6 -> 75.4, 07 0.08 80.7 -> 76.3; best WaterBasin 0.1 98.3 -> 100): merged patches on one side of a mirror plane
  without a twin merge, or a merged patch straddling the plane, are filled less mirror-equal. The merge decision is a trial-fill comparison, hence a knife edge for twins; the margin of 3 and the 60-quad cap keep it to clear cases. Time: the merge adds 0.8 s (TopoTest08 0.05) to 12 s (TopoTest04 0.05; before the area filter 24 s). Pictures: sheets in `target/topo-shots/p3/`.
  `cargo test --release quadfield` 54 pass, `composer_gpu` 6 pass. No unit test for the merge pass itself (its switches are read once from the environment; the harness is the test).
  **(4) The two things the user pointed at.** Diagonal sliver at a slot's end: with strips chord 1.8 there is no strips diagonal any more (`target/p3/fin_prov0.png`, `base10_prov0.png`); what is left on the cylinder cap's slot is the cap's horizontal axis plane (green) running
  through the slot because the slot is centred on it, which leaves a thin wedge patch between that line and the slot's rim where they converge: an axis cut by design, not a bug, not changed. Seam into the rounded corner of a box face (the emboss pad's frame, left and right strips of the ring grid, `base10_prov1.png`): these are ring/grid lines that end at the pad's rounded corners; their
  cut-off narrow cells are merge candidates but only merge when the trial fill is better by 3 points; no general cheap fix found, recorded. GEODE_PROV was not re-run on the merged layout (prov draws before the merge).
  **Left:** twins (1) above; the merge's effect on `sym=` (a twin-aware decision needs the mirror planes in non-test code, see Phase 2b item 3); `even` stage to re-check with the game score; the merge only handles flat-cut pairs of at most 4 corners and 60 quads (`GEODE_MERGE_SIDES=5/6`, `GEODE_MERGE_QUADS` untested beyond that);
  geode.exe not built (not needed for these measurements).
