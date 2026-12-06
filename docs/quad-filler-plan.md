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
(nothing yet)
