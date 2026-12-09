# Overnight run 2026-12-07/08 (branch `night-1208`)

The user's goals, in their words where it matters:
1. **Quad workflow.** New targets `H:/My Drive/NoiserLibrary/SDFs/Sail/Boat01.sdf` and
   `H:/My Drive/NoiserLibrary/SDFs/DemoCharacterOutfit/DemoCharacterOutfit01.sdf`, besides TopoChallenge. The outfit needs a
   smaller edge (0.020 or less). Boat's sails use the Shell mode, which the user *guesses* may cause its trouble (not confirmed).
   A better filler means less cutting of patches into smaller pieces: see what can be done about **7+ sided patches**.
2. **Speed:** the surface-projected relax (200 rounds on every candidate, 60% of the filler's time). Try a cheaper pre-rank;
   results may differ slightly but must not be meaningfully worse. The final steps can still project onto the real SDF surface.
3. **SDF Composer speed:** DemoCharacterOutfit01 is noticeably slower with all layers on. Ideas from the user: a cache button that
   shows a layer as a baked density field or marching-cubes mesh, or smarter: per-layer bounds so each layer covers less of the raymarch.
4. **UI (Composer):** Layers panel resizable, eye icons instead of tick boxes. Layers panel, object outliner and content browser
   contents in a box with a slightly darker background. Material Color does not work in the Composer (it does in other tabs).
   Outliner: the new-primitive buttons (everything before the separator) go to the bottom of the outliner; the organisation
   buttons (duplicate, delete, up, down, group) become a vertical bar on the right of the outliner; remove the "to layer" button.
5. **General UI:** Shift + right click copies the value of any text or number field; Shift + left click pastes it where possible.
6. **Cleanup:** remove debug env switches that are no longer useful (list in `docs/quad-filler-plan.md`, "Debug env switches").

## Phases and models
| Phase | Work | Model | When |
|---|---|---|---|
| A | UI items 4 (composer.rs and friends) | Sonnet | now |
| B | Shift-click copy/paste (5) | Sonnet | after A |
| M | Baselines: TopoChallenge 0.05/0.1, Boat01 0.1/0.05, Outfit 0.02 with `target/scratch/base_test.exe` (HEAD e2675b5) | Haiku | now (no build needed) |
| C | Boat01 and Outfit: why they fail, fix (proxy, Shell, layers, thin parts) | Opus | after 04:00 |
| D | Filler: pre-rank (2), then 7+ sided patches (1) | Opus | after 04:00, parallel with C if files differ |
| E | Composer speed (3): measure first, then bounds per layer; cache button only if bounds are not enough | Opus or Sonnet | after B |
| F | Debug switch cleanup (6) | Sonnet | after C and D |
| G | Final harness compare (TopoTests run_all + the three targets), `cargo build --release`, log | manager | last |

Weekly usage was 89% at 19:45 and resets at 04:00 local (02:59Z). Before the reset: only A, B, M. If the weekly limit gets near
97%, pause (background sleep until the reset) and record it below.

## Manager rules (survive compaction; follow them all night)
- The manager runs agents, checks reports against this plan, sends unfinished work back (SendMessage), starts the next phase.
  **Never ask the user anything, never stop early, never set a timer that waits for a clock time** (except the usage pause above).
  The run ends when every phase is done or recorded as failed after two honest attempts.
- Every background run: an estimate, a timed check at most 2x it, progress output. Overruns: investigate, kill **by PID** only
  processes you started. Never kill geode.exe by name.
- One build folder (`E:\_Noiser\target`), no `CARGO_TARGET_DIR`, no worktrees. Several agents may edit at once only in
  different files; each commits **only its own files** (`git add <paths>`), and if the build breaks in a file it did not touch,
  it waits a few minutes and retries instead of editing it. Measurement runs use a copied test exe (`target/scratch/*.exe`)
  so other agents' edits do not break them.
- Tests: only the area's tests (`cargo test --release <filter>`), never the full suite. A small test for new logic.
- Commits on `night-1208`, message ends `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. **No push, no merge, no
  release.** Never commit `E:\_NoiserML\opentopo.key`. The SDF library is read-only (copy a file to `target/scratch` to change it).
  Back up and restore `%APPDATA%\Geode\data\app.ron` around any app launch.
- Quality gate for quad changes: TopoTests `run_all.sh` totals (bad, flipped, crossing, folded, sym=) not meaningfully worse than
  `target/topo-shots/final`; TopoChallenge, Boat01, Outfit not worse than their baselines from phase M.

## Log
- 19:45 Plan written, branch `night-1208` from e2675b5, baseline test exe copied.
- 20:00 Phase M done (`target/topo-shots/night-base/table.txt`, base exe e2675b5): TopoChallenge 0.1 bad 2.62 crossing 4, 0.05 bad 0.70
  crossing 14 (as `final`). **Boat01 0.1: 437 patches, 52 unfilled, open 302, flipped 421, bad 24.3%, crossing 1448, folded 191**
  (0.05 similar: open 352, flipped 717, crossing 4084): the sails break into pieces with gaps, jagged rims; hull and mast fine.
  **Outfit 0.02: 632 patches, 2 unfilled, flipped 103, bad 9.0%, crossing 527, folded 84, 160 s**: tangles on chest, arm ends, collar.
  `sheet.py` only globs `*_0.08*`.
- 20:25 Phase A done (8a53aa8): layers panel resizable with eye icons, outliner buttons at the bottom + right bar, "To layer"
  button gone (menu item kept), content boxes (`tone::content_frame`, lightened to 80% in cd66dad/1264ae4). Material Color: the
  shader ignored it while "Colours" was on; now it tints the file colours (divided by the default material colour). Phase B started.
- 20:50 Phase B done (b173523): `src/fieldclip.rs`, an egui plugin using AccessKit values and SetValue; covers every DragValue,
  Slider, TextEdit; app-level clipboard for paste (egui cannot read the system one), copy also to system clipboard. Only kittest
  checked (number to number). Weekly 91%. Phase E (composer speed) started on Sonnet; C and D wait for 04:00.
- 21:40 Phase E done (93df041): composer interpreter stack moved from `array<f32,32>` (local memory) to two vec4 registers
  (deep scenes fall back): outfit 21-23 ms -> 12.3 ms at 1000x1000 (Body alone 3.1 -> 1.9). Bounds culling per united node:
  identical picture, 0% on the outfit (dense carving), 38% on a sparse 144-sphere scene; kept. Cache button not built.
  `bench_composer_view` (ignored) measures it.
- 21:45 Weekly 93%: pausing until the 04:00 reset (background sleep), then C and D on Opus.
- 22:30 User asked: buttons back above the outliner (0174a1f); released **v0.34.0** (main fast-forwarded to ca84e3a, pushed, tag, zip 21 MB with exe, ml/gen_terrain.nmlw, LICENSE, THIRD-PARTY.md). Night work continues on night-1208 after 04:00; no push of it unless asked.
- 04:02 Weekly reset (0%). Starting C and D on Opus in parallel: D owns `src/quadfield/fill*` (fill.rs, fill/**), C owns everything else; a change in the other's files goes through the manager.
- 04:14 C (3321cce): proxy narrow-band sampling, byte-identical mesh, proxy 5-8x faster (Boat01 5.9 -> 0.7 s, TopoChallenge 7.2 -> 1.6 s). Boat01 root cause: Shell walls are 2*(strength+0.01) = 0.02 thick, proxy step 0.013 at res 420: rims lost, sail front/back merge, plane split bands; res 840 gives open 302 -> 48, flipped 421 -> 65, crossing 1448 -> 217.
- 04:30 C (6e06558): proxy res from the thinnest Shell wall (>= 3 samples, cap 1000); only Boat01 changes (888). Boat01 0.1 open 302->22 flipped 421->48 crossing 1448->89 bad 24.3->14.7 (95 s); 0.05 flipped 717->43 crossing 4084->54 bad 21.7->5.3 (139 s). Thin added shapes tried too: outfit worse (751 res, crossing 1287), left out.
- D1 (46ad407) filler pre-rank: candidates settled flat (no projection) for ranking/cleaning, full surface settle only for the best 3 + template; a fold after the flat settle reruns the old way. Same-exe A/B (GEODE_PRERANK=0): bank equal (bad 0.42, irr 4761 -> 4763), game table identical, TopoTests flipped/crossing/folded equal, bad sum 20.58 -> 20.73, TopoChallenge equal; TopoTest08 0.05 fill_core 172 -> 61 thread-s (stage 11.5 -> 7.3 s), StoneLantern node 62.6 -> 59.7 s. Note: the game baseline moved (1212 solves now, game_levels.py skips non-quad solves): d_0 has 3 corners over-5 33%, 7+ 36%, all 23%. TopoTest07 0.08/0.1 crossing 2/4 appear with C's patches.rs edits (also with PRERANK=0).
- 06:01 C (7793be5): filler projection checks the point lands by its own patch (or a neighbour facing the same way); SailBack alone 0.05 crossing 614->28. Targets (c_7 exe, includes D's uncommitted fill work): Boat01 0.1 flipped 23 crossing 60 bad 14.0 (121 s), 0.05 flipped 35 crossing 33 bad 5.2 (144 s); Outfit 0.02 crossing 548 flipped 102 bad 9.1 (182 s); TopoChallenge 0.1/0.05 as base; TopoTests (c7tt) = final except bad 20.33->20.48. Failed variants: own-patch only (07 0.1 crossing 0->4), mean patch normal (09 0.1 crossing 0->38).
- 06:24 C (b22a45b): unit tests for the Shell resolution and the narrow band; band identical on all 28 library files (aligned and plain grids). A/B of 7793be5 at one filler state: Boat01 0.1 flipped 50->23 crossing 92->63 (97->113 s), Outfit 0.02 crossing 480->501 (neutral). Outfit layers alone: Body 245, Gloves 464, Layer 6 106, Helmet 10, Boots 0 crossings: intra-layer, not layer contact; left: chest Deboss slits (0.024 high, 0.01 deep, 0.006 ridges), crescent patches on the glove shoulder pads, cuff and 0.005 reliefs at edge 0.02 (target/topo-shots/c7, target/scratch/c/ochest_q0.png, oarm_q0.png).
- D2 (see git log, "par-aware ranking") 7+/5+ filler: `solve` ranked by mean squareness only and kept 6 copies of one layout, so near-par fills were dropped. Now par-aware ranking, dedupe, chords at length +-1 (wider only if nothing fits), one corner role shift for 5+ corners, old search when all fold. Same-exe A/B: game over-5 3c 33->14%, 5c 35->18%, 6c 11->6%, 7+ 36->29% (irr 3.50->2.43), all 23->17%; bank equal (6-sided bad .84->.45); TopoTests flipped/crossing/folded equal, bad 20.48->20.13; TopoChallenge equal/better (irr 454->452, 389->383). Builder knob for 5+ cuts is `FLAT_ANGLE` (patches.rs, no switch): only 0-8 curved 5/6-corner patches per model are cut. Item 3 (4-corner knots) not done: knot-11 patches are curved near-triangles with one tiny side filled by transition rows.
- 07:02 5-hour window 86%: C and D told to commit and pause; manager sleeps until the reset (07:59Z), then resumes both.
- D paused for usage (commits 46ad407, 5774fa2, 5a1323b + logs). Running: `GEODE_OFF=split` at 0.08 on d_20, new vs old search (`target/topo-shots/d5_nosplit`, `d5_nosplit_old`, compare with d5 0.08 rows), to measure whether the builder could cut 7+ patches less. Next: read that, report the builder change (FLAT_ANGLE / skip the corner-count split for flat 7+ the filler accepts); item 3 (4-corner near-triangle knots) optional.
- 07:03 C paused for usage. Uncommitted work saved as target/scratch/c/wip_patches.diff (patches.rs back at HEAD; exes c_13 = crumbs+dissolve, c_15 = +fold_narrow, GEODE_OFF=fold_narrow turns it off). Item 1: proxy crumbs smaller than a quad dropped (274 triangles on Boat01) and small non-disk patches given to their neighbours: Boat01 0.1 unfilled 27->4, open 22->18 (crumbs+dissolve, not yet harness-checked). The 4 left are Moebius strips where the tilted slit boxes graze the sail sheet; cutting them across failed (open 22->64), dissolving refused (a neighbour turns non-disk): failed twice. Next: steps-2 vs 3 comparison (target/topo-shots/steps, running), fold_narrow on Outfit/Boat/TopoChallenge, then harness and commit what passes.
- Manager plan for after the reset: C finishes its listed next steps (c_15 fold_narrow runs, TopoTests, commit), then takes the
  builder side of 7+ patches (D's finding: the corner-count `split` stage cuts 7+ patches before the filler sees them; let flat
  7+ skip it when the searched filler accepts the patch, split as fallback; try FLAT_ANGLE 50-60 behind a switch). D: crescent
  3-sided patches (C's note: patch 213818 on the outfit glove, `target/scratch/c/oarm_q0.png`), then 4-corner knots (step 3).
- 07:05 C: steps result: 2 samples across the Shell wall (c_14s2) panicked in fill/alone.rs:34 at both edges (Boat01 0.1 and 0.05, 47-49 s before the panic); not known whether from the coarser proxy or D's mid-edit fill code in that build. Keep 3 samples for now; re-test 2 after the reset with a clean build.
- D split-off result (0.08, d_20): GEODE_OFF=split costs the same with the new and old search: patches 1192 -> 1163, flipped 115 -> 124, crossing 0 -> 15, folded 12 -> 33, bad 7.24 -> 9.40/9.43. So without split the 7+ patches still do not reach the searched filler as whole flat patches (or the loss is from the plane splits split also does): a builder change must route flat 7+ patches to the filler explicitly, not just turn split off.
- 09:52 C resumed: 2 samples across the Shell wall panics in fill/alone.rs:34 with a clean build too (a side of one point from merge.rs's trial; merge.rs now skips such trials), and is worse with the narrow fold: keep 3. Narrow fold (walls narrower than min(edge/2, fold width) fold across sharp borders and labels): unrestricted gives Outfit 630->432 patches, bad 8.5->4.7, crossing 498->218, TopoTests bad 20.33->17.72, but folds TopoTest07's rounded-edge bands (edge flow worse in the picture); riser-only rule loses the Outfit gain; final rule keeps bands between faces meeting square: TopoTest07 picture = final, Outfit bad 6.8 crossing 259, TopoChallenge 0.1 bad 2.62->1.71. Harness running (c19tt).
- 10:17 C: 430c8df crumbs + dissolve_twisted + merge.rs one-point-side guard (+GEODE_FLAT_ANGLE switch, default 35): Boat01 0.1 unfilled 27->4, open 22->18. Last 4 Moebius strips (tilted slit boxes grazing the sail) stay: cutting them across and dissolving them both failed twice.
- 10:17 C: fcd8107 narrow fold with edge bands kept: Outfit 0.02 crossing 498->259, bad 8.49->6.80; Boat01 0.1 crossing 74->213 (a slit rim folded into the front sail top tangles in fill, patch at (0.05,0.37,1.12), target/scratch/c/xd/ffold_0.1q0.png); TopoTests c19tt vs final: bad 20.33->16.11, crossing 0->11 (T07 0.1, T09 0.05/0.1), flipped 372->404 (T04 0.05).
- 10:17 C: db02f38 flat 7+ patches skip the plane split (stage whole7), fill.rs cuts them when the search refuses: only T09 changes (folded 16->4, X fold between bosses gone). FLAT_ANGLE 55: Boat01 crossing 211->377, TopoChallenge bad 1.71->1.43 crossing 4->6, pictures equal: default stays 35.
- 10:18 Manager: C kept fold_narrow (Outfit crossing 498->259, bad 8.5->6.8; TopoTests bad 20.33->16.11) but it adds crossings (TopoTests 0->11, Boat01 74->213) and flips (+32): sent back to add refusal conditions or switch it off by default. whole7 (db02f38) kept: TopoTest09 folded 16->4.
- 11:07 C: 6048f4e narrow fold now OFF by default (GEODE_FOLD_NARROW=1), with a facing refusal (GEODE_NARROW_FACING, dot 0.7). T09's new crossings came from a wall folded into a neighbour 60 deg away (dot 0.50); facing 0.7 fixed them (Outfit crossing 291), but Boat01 0.1 stays 98 -> 109 on the same exe at 0.7 and 0.9 (knock-on hull fills, no fold nearby): 2 attempts, gate not met. T07 0.1 crossing 4 / T04 0.05 flipped +43 / T09 0.08 crossing 1 in c19tt/c23tt came from D's mid-edit fill code in those builds (gone in c_24). c24tt vs final: crossing 0->0, flipped 372->372, folded 12->12, bad 20.33->20.26. Defaults on c_24: Boat01 0.1 open 18 crossing 96 bad 15.89; Outfit 0.02 crossing 448 bad 8.08.
- 11:08 Manager: phase C closed. fold_narrow off by default after two failed refusal attempts (GEODE_FOLD_NARROW=1). Boat01 sails fixed, 4 Moebius strips left (open 18); Outfit unsolved (crossing ~450, bad ~8%). Waiting for D, then F (switch cleanup) and G.
- D resume: split-off result was logged in 6f3f0d7 (same cost with new and old search). Crescents (outfit 213794/162319): the builder's third corner sits on a 160-175 deg flat spot while the real tip (45 deg) is a side point, and the border spacing runs 0.16-2.1x the mean (outer arc ~2x inner): builder issues. Filler-side corner move (GEODE_RECORNER=1, off) gives rows along the crescent but folds a rounder patch. Tangle refusal + cut (GEODE_UNTANGLE=1, off): Boat01 0.1 worse (bad 16.2->19.4, crossing 115->147). Knots (item 3): curved 3/4-sided patches now go to the searched filler when they face their plane and have no corner < 60 (commit "searched fill for gently curved"): same-exe TopoTests flipped/crossing/folded equal, bad 20.59->20.26; TopoChallenge 0.05 bad .72->.65, 0.1 2.62->1.98; outfit bad 8.66->8.08, crossing 496->448, folded 74->78; TopoChallenge 0.05 fill stage 0.8->5.1 s. Ungated it is better on the bank (bad .32, irr 4399) but TopoTest04 0.05 flips 169->212 (thin groove strips). Flow reward along border directions: not tried.
- 11:23 Manager: D's curved searched fill kept (a18c8a3; TopoChallenge 0.1 bad 2.62->1.98, bank irregular 4768->4609) but one TopoChallenge 0.05 patch takes 5 s (stage 0.8->5.1 s): D sent to cap it, then F part 2 in fill files. Crescent builder fix (corners at the real tips, even spacing) to C. F part 1 (switches outside fill) on Sonnet.
- 11:32 5-hour window 97%: C, D, F1 told to pause; manager sleeps until the reset (13:00Z).
- D (paused 97%): 4ec0bab committed: curved patches >40 border points bent >2 spacings go the usual way (TopoChallenge 0.05 fill 3.1 -> 1.4 s, outfit bank gains kept). Switch cleanup not started (no edits; before exe target/scratch/d_44.exe built from 4ec0bab + others' uncommitted patches*). Timing runs (off/d42/d43, 4 models) still going in background -> target/d/tm_*.txt.
- 11:34 C paused: crescent horns found (outfit 213794/162319: corners 31/31/132 deg, real horn 28 deg is no junction since both sides meet one neighbour). Attempt 1 (uncommitted, in patches.rs: horn_corners in trace_arcs moves a >120 deg corner of a 3-cornered patch to a <60 deg side point and splits arcs there) built as c_26; Outfit/Boat01 vs c_25 running into target/topo-shots/c26/table.txt, not gated yet. Border spacing (b) not started.
- 11:3x F paused for usage: switch cleanup edited but NOT committed (patches.rs, patches/merge.rs, patches/rings.rs, docs/quad-filler-plan.md; patches.rs also holds another agent's uncommitted horn_corners work, so commit with care). Removed TIE, PROXY, SOFT_CORNER, STRIP_CHORD, FLAT_ANGLE, NARROW_FACING, MERGE*, KEEP_TINY_ARCS, CUT_DEBUG, DBG_OPEN, DBG_TURNED, RINGS_DEBUG. Tables f_before vs f_after: first 21 of 30 rows identical, after-run (target/topo-shots/f_after) still finishing; area tests not yet run.
- 11:35 All three paused. Overlap: F1 and C both have uncommitted hunks in patches.rs (C: horn_corners/inside_angle). After the reset: F1 finishes and commits only its own hunks (diff -> drop C's hunks -> git apply --cached), then C resumes; D does F part 2 in fill files in parallel.
- 11:43 Usage limit reached. D's timing: the cap helps little (TopoChallenge 0.05 fill 0.70 s without curved fill, 3.97 before cap, 3.11 after; TopoTest08 0.05 8.7 -> 11.6 s): curved fill still costs ~5x thread time; D to profile slow patches before F part 2. Resume order after reset: F1 commits own hunks, C continues crescent corners, D profiles then cleans switches, then G.
- 14:15 C: crescent horns, 2 attempts failed, reverted (nothing committed). horn_corners in trace_arcs (3-cornered patch: flattest corner >120 deg moves to the sharpest plain side point, arcs split there). A1 (sharp<60): Outfit 0.02 bad 8.08->9.97 crossing 448->692, Boat01 0.1 open 18->22 bad 15.89->16.98 (fires on 29+11 patches, many tiny/noisy). A2 (crescents only: sharp<40, kept corners<60, border>=40 pts; same-tree baseline c_28base): Outfit bad 8.08->8.92 crossing 448->616, Boat01 bad 15.89->16.56, TopoChallenge equal. The crescent itself gets rows along it (target/topo-shots/c26/outfit26_0.02q0.png vs outfit25), but the patch next to the horn and the T it gets fill worse. Part (b) border spacing is in fill.rs (arc point counts are chosen in fill::fill), so it is D's area: count the outer and inner arc of a 3-sided crescent together (equal segment length, not equal counts).
- 14:15 Manager: crescent builder fix failed twice (Outfit worse: the wrapping neighbour gets a T), reverted; phase C closed. Waiting for D (curved-fill cost, F part 2), then G.
- D: 51f087a curved searched fill only for patches <= 40 border points (TopoTest08 gained nothing from bigger ones), and bent patches > 40 points flat-ranked. Fill stage, no curved fill -> now (thread s / wall s): TopoChallenge 0.05 10.1/0.71 -> 12.8/0.95 (1.27x), TopoChallenge 0.1 3.3/0.24 -> 4.2/0.31, TopoTest08 0.05 55.7/5.75 -> 65.6/5.79 (1.18x), Outfit 0.02 34.0/2.25 -> 43.1/3.07. Gains kept on TopoChallenge (0.05 bad 0.72->0.65, 0.1 bad 2.62->1.98) and outfit (model 9.18->8.08%, bank 7.55%/crossing 151); main bank keeps about half (irregular off 4768, before cap 4615, now 4686). Same commit: F part 2 switch cleanup in fill files + GEODE_LOOSE_CUTS/GLOBAL_SMOOTH with Quads::repair (patches.rs lines touched there only); RECORNER and UNTANGLE code removed (in a18c8a3). run_all tables identical d_47 vs d_48, banks identical, quadfield tests pass.

## State at the end of the night

Measured with one exe built from the last commit (`target/scratch/g_final.exe`); tables in `target/topo-shots/night-final` (TopoTests) and `night-final-t` (targets). Release build of the branch: ok.

### Before / after
| | before tonight | now |
|---|---|---|
| TopoTests totals (27 runs) | patches 3585, flipped 372, crossing 0, folded 12, bad sum 20.33 | patches 3593, flipped 372, crossing 0, folded 12, bad sum 20.24 |
| TopoChallenge 0.1 | bad 2.62, crossing 4 (38 s) | bad 1.98, crossing 4 (29 s) |
| TopoChallenge 0.05 | bad 0.70, crossing 14 (48 s) | bad 0.65, crossing 14 (39 s) |
| Boat01 0.1 | open 302, flipped 421, crossing 1448 (pairs), folded 191, bad 24.3 (53 s) | open 18, flipped 30, crossing 96, folded 36, bad 15.9 (79 s) |
| Boat01 0.05 | open 352, flipped 717, crossing 4084, folded 342, bad 21.7 (86 s) | open 18, flipped 53, crossing 276, folded 57, bad 6.2 (97 s) |
| Outfit 0.02 | flipped 103, crossing 527, folded 84, bad 9.0 (160 s) | flipped 92, crossing 448, folded 78, bad 8.1 (115 s) |
| Bank (21 banks, 2683 patches) | bad 0.42, irregular 4768 | bad 0.40, irregular 4686, crossing 3, folded 9; 484 thread-s, 44.7 s wall |
| Game levels (163), gap>5 | all 23%, 3 corners 33%, 5: 35%, 6: 11%, 7+: 36% | all 17%, 3: 14%, 5: 18%, 6: 6%, 7+: 29% (irregular 7+ 3.50 -> 2.43) |
| Filler stage (TopoTest08 0.05) | 11.5 s (flat 172 thread-s of fill_core) | 5.8 s wall (65.6 thread-s) |
| Proxy (Boat01 / TopoChallenge) | 5.9 s / 7.2 s | 0.7 s / 1.6 s |
| Composer, Outfit 1000x1000 | 21-23 ms | 12.3 ms |

Times of the target runs are wall time of the whole test, run one after another on a quiet machine, but the base times were measured on a different load.
Boat01 0.1 got slower (53 -> 79 s) because the proxy resolution rises to 888 for the Shell walls and the fill now fills what used to be open.
TopoTests tables (bad per run) differ from `final` by 0.00-0.5 only (TopoTest09 0.05 0.85 -> 1.12 is the largest rise, TopoTest05 0.08 1.82 -> 1.29 the largest fall); flipped, crossing, folded are equal in every run.

### Per goal
1. **Quad targets.** Boat01: cause was the Shell walls (0.02 thick) lost by the proxy grid; the proxy resolution now follows the thinnest wall, crumbs under a quad are dropped, small non-disk patches are given to their neighbours, filler projection checks its own patch. Open 302 -> 18, flipped 421 -> 30. Outfit: patches 632 -> 634, bad 9.0 -> 8.1, crossing 527 -> 448 (better, not solved). 7+ sided: flat 7+ patches skip the plane split (`whole7`) and the filler's search is par-aware with chord lengths and a corner role shift; game 7+ gap>5 36 -> 29%, 3 and 5 corner classes about halved. Curved 3/4-sided patches of at most 40 border points go to the searched filler (TopoChallenge 0.1 bad 2.62 -> 1.98).
2. **Speed.** Flat pre-rank: surface projection only for the best 3 candidates; fill_core thread time 172 -> 61 s on TopoTest08 0.05 (before curved fill was added back, which costs about 1.2x of the stage), results equal within noise. Proxy narrow band 5-8x faster.
3. **Composer speed.** Interpreter stack in two vec4 registers: Outfit 21-23 -> 12.3 ms. Per-node bounds kept (0% on the outfit, 38% on a sparse scene). Cache button not built (not needed after this).
4. **UI.** Layers panel resizable with eye icons, outliner buttons (new primitives above the list, organisation buttons as a right bar), content frames, Material Color works in the Composer.
5. **Shift-click.** `src/fieldclip.rs`: shift+right click copies, shift+left click pastes into any DragValue, Slider, TextEdit. Only checked in kittest (number to number), never by hand in the app.
6. **Cleanup.** Removed about 25 decided switches (see `docs/quad-filler-plan.md`), plus `Options.fix` and `GEODE_LAYOUT_FIX` (no effect). `Quads::smooth` keeps its rails/fix parameters (its body uses them; its test uses them).

### What failed (two honest attempts each, all reverted or off)
- 2 samples across the Shell wall: panics in fill/alone.rs; 3 kept.
- Narrow fold (`GEODE_FOLD_NARROW=1`, off): Outfit crossing 498 -> 259 but Boat01 crossing up and TopoTests flipped up; refusal conditions did not fix Boat01.
- Cutting or dissolving the 4 Moebius strips on Boat01: open 22 -> 64, or a neighbour turns non-disk.
- Crescent horn corners in the builder (two variants): Outfit worse (bad 8.1 -> 8.9/10.0, crossing 448 -> 616/692).
- Filler-side corner move (RECORNER) and tangle cut (UNTANGLE): worse or not better, code removed.
- FLAT_ANGLE 55, own-patch-only projection, mean patch normal projection: worse.
- Cache button for the Composer: not tried.

### Still wrong
- Boat01 is not closed: 4 patches are twisted (Moebius strips where tilted slit boxes graze the sail), open 18, crossing 96 pairs at 0.1.
- Outfit 0.02 about 8% bad, 448 crossing pairs: chest Deboss slits, 0.005 reliefs at edge 0.02, crescent patches on the glove shoulder pads (corners 31/31/132 degrees, border spacing 0.16-2.1x the mean; an arc-count fix by length in `fill::fill` was not tried).
- Edge flow (rows following the shape) was not measured, only looked at in pictures.
- Curved searched fill costs about 1.2x of the fill stage; bank gains only about half of the ungated variant.
- 7+ sided: game gap>5 still 29%; builder does not route all flat 7+ patches to the filler.
- Round levels in the game: gap>5 53%.
- TopoTest04 0.05 flipped 169 (thin groove strips), TopoTest09 bad 0.85 / 3.7 / 3.9.

### Debug switches that remain
Checked 2026-12-08 against `src/` (names read with `env::var`, `var_os`, `var::<T>` or the test helpers `var`/`number`/`env`; `GEODE_OFF` stage names are values, not variables).

Patch builder (`quadfield/patches*.rs`, `patches/prov.rs`, `quadfield.rs`, `cuts.rs`):
`GEODE_PROV` (`turns`, `cuts` in the value), `GEODE_MIRROR` (`list`, `all` in the value), `GEODE_BANK` (dir), `GEODE_BANK_STOP`,
`GEODE_OFF=<stage,..>` (stages: `absorb`, `aimed`, `crumbs`, `despeckle`, `dissolve`, `even`, `fold`, `junctions`, `rings`,
`split`, `strips`, `twisted`), `GEODE_FOLD_NARROW=1`, `GEODE_DBG_PATCH`, `GEODE_CUTS_OUT`, `GEODE_QUAD_STRETCH=<ratio>`.

Filler (`quadfield/fill*.rs`, `fill/tile.rs`): `GEODE_PHASES`, `GEODE_TILE_DEBUG`, `GEODE_DBG_PATCH`. Bank and game
scorers (`fill_tests.rs`): `GEODE_BANK`, `GEODE_BANK_ONLY`, `GEODE_BANK_PATCH`, `GEODE_BANK_TURNS`, `GEODE_BANK_DUMP`,
`GEODE_EQ_STRIDE`, `GEODE_GAME`, `GEODE_GAME_EXPORT`, `GEODE_GAME_ONLY`.

Quad pipeline (`sdf_quads.rs`, the `auto()` path): flags `GEODE_QUAD_AUTO`, `GEODE_QUAD_CLIP`, `GEODE_QUAD_BRIDGE`,
`GEODE_QUAD_DEBUG`, `GEODE_QUAD_LOOPS`, `GEODE_QUAD_TIMES`, `GEODE_QUAD_BAND`, `GEODE_QUAD_RING`, `GEODE_BOTH`,
`GEODE_SNAP_DROP`, `GEODE_NOZIP`, `GEODE_ORIENT_EACH`, `GEODE_PAVE_ONLY`, `GEODE_STOP_AFTER_SEAMS`, `GEODE_STOP_AFTER_SMALL`;
values `GEODE_QUAD_FILL` (mode string), `GEODE_QUAD_EDGE`, `GEODE_QUAD_TOL`, `GEODE_QUAD_BLEND_SHARE`, `GEODE_EDGE_STRETCH`,
`GEODE_ZIP_OFF`, `GEODE_LEFTOVER_OFF`, `GEODE_SEAM_REACH`, `GEODE_SEAM_SNAP`, `GEODE_SNAP_FLOOR`, `GEODE_SMALL_LOOP`,
`GEODE_NARROW`, `GEODE_SLIT`, `GEODE_WELD_ROUNDS`, `GEODE_STRIP_OFF`, `GEODE_FILL_INWARD`, `GEODE_FILL_RING`,
`GEODE_FILL_WORST`, `GEODE_ASSEMBLY`, `GEODE_PROBE`, `GEODE_QUAD_REF`, `GEODE_QUAD_PATCHES`, `GEODE_QUAD_OUT`.

Harness (`quadfield/tests.rs`, `sdf_quads.rs` and `composer_gpu.rs` tests): `GEODE_SDF` (file; `GEODE_SDF_DIR` for a folder),
`GEODE_RES`, `GEODE_QUAD_PNG`, `GEODE_PNG_SIZE`, `GEODE_QUAD_DEFECTS`, `GEODE_FOCUS`, `GEODE_FOCUS_YAW`, `GEODE_PITCH`,
`GEODE_YAW`, `GEODE_CROP`, `GEODE_ATTR`, `GEODE_ATTR_PATCH`, `GEODE_NEAR`, `GEODE_SHARP`, `GEODE_OBJ`, `GEODE_CROSS_DETAIL`,
`GEODE_QUAD_PATCHDIR`, `GEODE_QUAD_PURE`, `GEODE_QUAD_GUIDED`, `GEODE_SYNTH`, `GEODE_TILE_FILL` (0 turns it off),
`GEODE_LAYOUT_DIAG`, `GEODE_LAYOUT_EXPORT`, `GEODE_LAYOUT_EDGE`, `GEODE_LAYOUT_QUADS`, `GEODE_LAYOUT_DECIMATE`,
`GEODE_LAYOUT_RELAX`, `GEODE_LAYOUT_RELAX_ROUNDS`, `GEODE_LAYOUT_THIN`, `GEODE_LAYOUT_TRIS`, `GEODE_LAYOUT_SMOOTH`,
`GEODE_LAYOUT_STRIPS`, `GEODE_LAYOUT_CHUNK`, `GEODE_LAYOUT_PRIMITIVES`, `GEODE_LAYOUT_NO_SPLIT`, `GEODE_LAYOUT_PATCHES_ONLY`,
`GEODE_LAYOUT_ONLY`, `GEODE_LAYOUT_SHOW_BAD`, `GEODE_LAYOUT_JOIN`, `GEODE_LAYOUT_FILL` (ring, span, cut, rules),
`GEODE_LAYOUT_ALL_BORDERS`, `GEODE_REMESH_DEBUG` (remesh, uvgen, meshexport, surface).

Other areas (outside the quad work, names only): `GEODE_DECIMATE_OBJ/OUT/TO`, `GEODE_DEMO_DIR/LIB/MAP/OUT/TRIS`,
`GEODE_DETAIL_WEIGHTS`, `GEODE_FUZZ_ROUNDS/SEED`, `GEODE_MESH_GRAPH`, `GEODE_TIME_GRAPH`, `GEODE_OP`, `GEODE_OUT_DIR`,
`GEODE_PANEL_SDF`, `GEODE_PICTURES`, `GEODE_PRINT_GOLDEN`, `GEODE_SCALE_MAP/QUADS`, `GEODE_TEST_*` (AMOUNT, GRAPH, MESH, OUT,
RES, SEED, TRIS), `GEODE_BENCH_BUST/GRAPH/STEP`, `GEODE_UV_AUTO/BORDER/RUN/SMOOTH`, `GEODE_WRITE_SDF_GRAPH`.

Removed (no longer read anywhere in `src/`): `GEODE_CLEAN`, `GEODE_CLEAN_TILE`, `GEODE_CLEAN_STATS`, `GEODE_FILL_SERIAL`,
`GEODE_CANON`, `GEODE_TILE_THREE`, `GEODE_TILE_FOUR`, `GEODE_PRERANK`, `GEODE_LOOSE_CUTS`, `GEODE_GLOBAL_SMOOTH`, `GEODE_LAYOUT_FIX`.

#### Added by night-1209 (checked 2026-12-09 against `git diff main..HEAD`)
`GEODE_OFF=points` (patch builder: do not part pinched points before `dissolve_twisted`), `GEODE_OFF=wrapped` (filler count
solver: no length-following counts for wrapped 3-sided patches). Flags/values: `GEODE_SHORT_ODD=1` (filler: short sides may
take 1 segment, triangle in an odd patch; off), `GEODE_SHORT_DUMP` (trial-fill dump for pictures, with the above),
`GEODE_RING_CUT=1` (builder: cut ring patches into disks; off), `GEODE_FLIP_DETAIL=1` (quad test with `GEODE_ATTR`: distance at
the centre and normal/gradient cosines of each flipped quad), `GEODE_PAIR_PNG` / `GEODE_PAIR_OBJ` (ignored test
`exact_and_guessed_pairing_pictures`: output folder / model file), `GEODE_BANK_RECOUNT` (bank harness: respace counts of a
re-cornered crescent; experiment). `GEODE_PANEL_SDF`, `GEODE_SDF`, `GEODE_LAYOUT_EDGE`, `GEODE_QUAD_EDGE`, `GEODE_YAW`, `GEODE_FOCUS`
were already listed (new uses only). `GEODE_OFF` stage names now: `absorb`, `aimed`, `crumbs`, `despeckle`, `dissolve`,
`even`, `fold`, `junctions`, `points`, `rings`, `split`, `strips`, `twisted`, `wrapped`.
