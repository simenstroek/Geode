# Filler lessons from 848 Tile Garden solves (read-only analysis, 2026-12-06)

For `docs/quad-filler-plan.md` Phase 1 step 1. Source: `E:\_TileGarden\data\solves` (848 files, 659 completed, 168 levels in
`www/puzzles/index.json` have at least one completed solve), `data/geode/*` and `compare.json`. Nothing in either repo was edited and
no cargo was run. Analysis scripts: `C:\Users\Nemi\AppData\Local\Temp\claude\492bd1a9e78d7970\5c146b1e-0cc2-4420-ac6a-639d44c15300\scratchpad\w\`
(`lib.py`, `run1.py`, `s*.py`; temp folder, may be cleared).

## 0. Read this first: what the data can and cannot say
- **The Geode fills in `data/geode` are NOT the current filler.** They are from 2026-12-04 09:25 and come from the old prototypes in
  `simple.rs` (`span` = rows, `cut` = "searched cuts", `pieces` = "drawn cut rules"). The current `fill.rs`/`fill/tile.rs`/`relax.rs`
  (ported 2026-12-06) has no output on the game levels anywhere. Of 64 levels in `compare.json`, the prototype left non-quad faces
  (triangles etc.) in 44 (searched cuts), 48 (rows), 57 (drawn rules). **The scores of those fills are inflated, not deflated:** `rate()` in
  `compare_geode.py` averages squareness over the 4-sided faces only and charges leftover triangles just through `par/len(faces)^0.3`, so a fill that
  leaves its worst cells as triangles scores higher than it should. Every "Geode >= human" count below is an upper bound; true losses are at least as large.
  No bank or dump of the current filler exists on this machine (`fill_bank` is Phase 0 step 2, not present).
  **Needed to answer the real question** (current filler vs best player): run `compare_geode.py`-style harness against `fill/tile.rs`
  (needs cargo, not allowed here), plus the 65 `bad_*` levels, which `compare_geode.py` never covered (they postdate it).
  Geode's real fills of the `bad_*` patches came from per-model dumps (`geode_dump.rs`, read by `bad_patches.py <dump folder>`); that folder is not on
  this machine (searched `E:\_TileGarden`, `E:\_Noiser/tools`, the user folder, time-boxed; `source/lantern/*.txt` are border files only). Only the `why` string survives (sec 5).
- **The game's score has no irregular-point term.** `score = 100 * mean(squareness) * min(1, par/quads)^0.3`, squareness =
  `min side/max side * max(0, 1 - sum|angle-90| / 360)` (3D). Odd points are only drawn as red rings in `solve_sheet.py`. "Best
  player layout" = best squareness, not fewest singularities. Humans still show a strong preference (see sec 3).
- Best solve per level = highest score recomputed with the current formula (stored scores agree on spot checks). Levels: 45 basic,
  13 drawn, 45 chapter (`ch_*`), 65 `bad_*` (patches Geode itself filled badly, from `bad_patches.json`). Median best score is only 62: these
  are hard patches, not 100-point rectangles. Patches are small: median 16-24 quads, deepest vertex is 2 edges from the border (median).
- "Irregular" = valence != 4 inside; on the border != 1 at a convex corner, 2 on a straight point, 3 at a reflex corner (the game's
  `odd_points`, turn threshold 50 degrees, projected on the level's view plane). Corner count = convex + reflex corners of the outer loop.
  Flat/curved = smallest/largest singular value of the level's vertices > 0.03 (curved is the majority: 92 of 168 above 0.05).
- Not determined: sec 8.

## 1. Geode vs best player (prototype outputs only, 55 levels without hole that still exist)
Score = game score after the game's relax, inflated for fills with triangles (sec 0). "best(w3,w4)" = max of searched cuts and drawn rules per level.
**Only the all-quad fills (12 of 55 with w3, 2 with w4) are a fair comparison**; there Geode's score equals the human's on the zero-defect shapes
(rectangle 100/100, L 100/100, aitch 100/100, roof slice 82/82, hook 74/74). The "levels Geode >= human" column is not evidence that Geode matches people.
| class (corners) | levels | human best median | w3 median | w4 median | best(w3,w4) median | levels Geode >= human |
|---|---|---|---|---|---|---|
| 3 | 3 | 55 | 62 | 55 | 62 | 3 of 3 |
| 4 | 19 | 62 | 66 | 59 | 69 | 15 of 19 |
| 5 | 5 | 50 | 36 | 48 | 48 | 2 of 5 |
| 6 | 5 | 69 | 66 | 58 | 66 | 3 of 5 |
| 7+ | 11 | 77 | 77 | 57 | 77 | 8 of 11 |
| 0-2 (round) | 12 | 66 | 66.5 | 58.5 | 67 | 9 of 12 |
- All-quad fills (no triangles left): w3 12 of 55 (3 in class 4, 1 in 6, 6 in 7+, 2 round), w4 2 of 55. On those, irregular counts equal the human's
  (0 vs 0): they are the zero-defect shapes. The prototype therefore says nothing about irregular points on 5/6-corner patches.
- On the 65 `bad_*` levels the only Geode-side data is the `why` tag of its fill at the time: 42 of 65 have folded quads (mean 2.2 over all, up to 10), stretched quads mean 6.4
  (median 5). By class (n, folded>0, mean stretched, human best score / irr): 3: 14, 8, 6.0, 60 / 4.1; 4: 24, 12, 5.5, 62 / 4.0; 5: 9, 6, 6.3, 65 / 5.4; 6: 13, 13 (all), 8.6, 68 / 3.7; 7+: 3, 3, 7.3, 52 / 4.7.
  So Geode's worst failures (folds) are on 6-corner patches; humans solved those with 3.7 irr and score 68.
- Gap (human minus best(w3,w4)) > 0 on only 15 of 55 levels; >= 10 on 2. The plan's earlier figure (Geode 15-23 below, the crate 0 on 51 levels)
  was not reproducible from files here.

## 2. Human best layouts per class (the reference the filler should reach)
n = levels; irr = total irregular (interior + border); knot = max irregular points within 2 edges of one irregular point.
| class | n | score med | quads/par | irr mean (p50/p75/p90/max) | interior | border | knot p50/p90/max | levels with 0 irr |
|---|---|---|---|---|---|---|---|---|
| 3 | 21 | 58 | 1.27 | 3.5 (3/5/6/7) | 2.6 | 0.9 | 3/5/5 | 0 |
| 4, opposite sides equal | 10 | 74 | 1.02 | 0.0 (0/0/0/0) | 0 | 0 | 0/0/0 | 10 |
| 4, one pair equal | 28 | 60 | 1.15 | 3.6 | 2.1 | 1.5 | - | 0 |
| 4, both unequal | 22 | 61 | 1.13 | 3.7 (4/4/6/8 for both unequal groups) | 2.1 | 1.6 | 2/4/6 | 0 |
| 5 (14 convex, 3 with a reflex) | 17 | 64 | 1.07 | 5.0 (5/5/8/9) | 3.2 | 1.8 | 3/5/6 | 0 |
| 6 (31 are 5 convex + 1 reflex) | 35 | 61 | 1.08 | 2.9 (2/4/6/8) | 1.7 | 1.1 | 2/4/6 | 6 |
| 7+ | 14 | 71 | 1.09 | 2.5 (2/5/6/7) | 1.2 | 1.3 | 2/4/7 | 6 |
| round (0-2 corners) | 15 | 63 | 1.00 | 3.8 | 2.1 | 1.7 | 1/4/4 | 0 |
| with a hole | 5 | 64 | 0.99 | 6.8 (8/10/10/10) | 2.8 | 4.0 | 4/5/6 | 1 |
- Flat vs curved: 6 corners flat 2.0 irr (n=17) vs curved 3.7 (n=18); 4 corners flat 2.7 (21) vs curved 3.3 (40); 3 corners flat 2.5 (4) vs
  curved 3.8 (17); 7+ flat 2.0 (3) vs curved 2.6 (11). Curved patches cost about one extra singularity.
- By origin: basic levels 2.9 irr (1.5 interior); `bad_*` levels (Geode's own bad patches) 4.2 irr (2.8 interior, 1.74 threes + 1.06 fives, knot >= 3 in 54%).
- **A person does not use "one or two" on 5-corner patches in this data**: 5 corners need 5.0 irr median (3.2 interior); only a
  regular pentagon `[2,2,3,2,3]` is done with one interior 5 (score 58) and a regular hexagon `[3]*6` with two interior 5s (score 57). The
  data supports "few, and arranged", not "one or two" (sec 3, 5).
- 4 corners, opposite sides equal: 10 of 10 best layouts are a plain grid, 0 irregular points, nq/par 1.02. Any other 4-corner shape needs some.
- 4 corners, unequal: irr rises with the side imbalance D = |a-c| + |b-d| (D is even): D=2 -> 2.9 irr (n=25), D=3-4 -> 4.2 (17), D>=5 -> 4.75 (8);
  fit irr = 1.39 + 0.56 D, r = 0.66.
- 6 corners and 7+ are mostly L/T/U shapes (5 convex + 1 reflex): they decompose into grids with zero defects when side counts agree
  (6 of 35 and 6 of 14 have 0 irr; 7+ with all sides >= 2 edges: median score 80, 5 of 8 with 0 irr, mean 1.6 irr).

## 3. Irregular points: valence, position, pairing
All 168 best layouts: interior irregulars 338 (valence 3: 235 = 1.40/level, 5: 101 = 0.60/level, 6: 2). Border irregulars 233 (1.39/level):
side point with 3 quads 108 (46%), side point with 1 quad (becomes a corner) 60 (26%), convex corner with 2 quads 41 (18%), reflex corner with 2
quads 13, reflex with 4 quads 4, other 7.
Euler identity (true for every valid quad disk, so it only confirms my border classification, 163 of 163 hole-free levels; not a finding about humans):
`sum_interior (4 - v) + sum_border (usual - v) = 4 - (convex - reflex)`.
So the minimum number of defects is `|convex - reflex - 4|` (0 for every 4-corner and 5+1 six-corner patch; 1 for a pentagon; 2 for a convex hexagon).
Humans' excess over that minimum: 3 corners 2.3, 4 corners 3.0, 5 corners 4.0, 6 corners 2.6, 7+ 1.9.
- **Position.** 288 of 338 interior irregulars (85%) are neighbours of a border point (graph depth 1), 48 (14%) at depth 2, 2 at depth 3; this holds per
  class (76-100%). Patches are only 2 rings deep, so "far from the border" is not available; the human layout keeps every depth >= 2 vertex regular.
  Distance of an interior irregular to the nearest corner point: 1 edge 9%, 2 edges 33%, 3 edges 22%, 4 edges 18%, 5+ 17%.
- **Pairing.** 105 adjacent interior irregular pairs: (3,5) 81 = 77%, (3,3) 11, (5,5) 9, (3,6) 4. Per level: 0.48 adjacent 3-5 pairs overall; 1.18 on 5-corner
  patches; 0.91 on `bad_*`; 0.0 for 4-corner equal. 47% of all interior irregulars sit in an adjacent 3-5 pair.
- **Line.** Euclidean test (second/first singular value of the irregular points' positions < 0.15) on the 57 levels with >= 3 interior irregulars: 28%
  lie on one line (median ratio 0.21; 5-corner 0.31, `bad_*` 0.16 with 42% on a line). Irregulars are not generally collinear.
- **Knots.** 43% of best layouts have >= 3 irregulars within 2 edges of one another (5 corners 76%, 3 corners 57%, 4 unequal 41-55%, 6 corners 26%, 7+ 43%).
  Within one level, solves with a bigger knot score lower: -1.5 points per irregular in the knot (r -0.29; 5-6 corners -1.2, r -0.38).
- **Pentagons.** Convex pentagons (n=14): 12 use >= 1 interior 5 (mean 1.5 fives, 1.9 threes, 0 sixes), plus 1.7 border shifts. Hexagons (5+1): 11 of 31 use a 5
  (mean 0.55 fives, 1.16 threes). A 6-valent point appears twice in 168 levels.
- **Cost of an irregular point** (within-level demeaned regression over the 413 solves of levels with >= 3 solves): -0.9 score points per irregular
  (r -0.22; 4 corners -1.8, r -0.37; 5-6 corners -0.3, r -0.17), border irregulars -2.3 (r -0.36). The strongest score predictors are size smoothness
  (sec 4), not the count. The fewest-irregular solve of a level has 3.25 irr on average vs 3.40 for the best-scoring one: humans do not chase the count.

## 4. Quad size, gradient, rows vs corner changes
- Quad edge ~ 0.95 x border spacing (median; 0.93 on 3 corners, 0.95-0.98 elsewhere, p10 0.83, p90 1.06). nq/par median 1.10 (p10 0.90, p90 1.40); more than
  par on 104 of 168 levels, equal 26, fewer 38. par = area / spacing^2, so humans add about 10% more quads than the nominal count.
- Gradient is mild: max/min quad size median 1.46 (3: 1.47, 4: 1.45, 5: 1.57, 6: 1.49, 7+: 1.23, grid levels 1.0); across a shared edge median 1.06, p90 1.18
  (5 corners p90 1.23, 7+ 1.11, 4 equal 1.02). Quads touching a convex corner 1.01x the mean, reflex corner 0.99x. Quads one ring in are 6-7% smaller than
  border-touching ones (inner/border size 0.94; deepest ring vs border ring 0.93).
- Smoothness predicts score (within-level slope per unit of the p90 adjacent size ratio: -49 points, r -0.62; per unit of max/min: -17, r -0.50).
  More quads raise the score slightly (+0.7 points per extra quad on average, r +0.33, none for 5-6 corners).
- Rows added vs corners moved: pins never move, but their roles do. 70% of 4-corner, 82% of 5-corner, 69% of 6-corner and 36% of 7+ best layouts change at least one
  border point's role (border irr per level 1.3 / 1.8 / 1.1 / 1.3). In unequal 4-corner levels the interior irregulars are 78 threes and 27 fives, and the border
  shifts are 53 side-point-to-3, 14 side-point-to-corner, 8 corner-to-2, 2 side-to-4: the row-count change is made by a 3-valent border point plus one interior
  3 or 5, not by a long row of transitions. An action log exists per solve (add/erase/undo/move) but was not mined for order of operations.

## 5. The levels where Geode (prototype) loses most, with the human layout
Gap = human best minus max(w3, w4), a lower bound on the true loss (sec 0); "x" = non-quad faces left in that fill. Only 15 of 55 levels have a positive gap; I list those
and do not pad to 20 with ties (the other 40 have gap 0 or Geode ahead). For the current filler the real top 20 needs the `bad_*` dumps or a harness run (sec 8).
Geode's own worst `bad_*` patches by its `why` tag (human best score / irr / quads): eiffeltower_314107 7+ corners 10 folded 13 stretched (61/4/38), sphinx_384214 4 corners 10 folded (63/2/22),
sphinx_78487 3 corners 10 folded (76/3/28), eiffeltower_212119 6 corners 6 folded 18 stretched (64/4/36), bla_773313 4 corners 10 folded (64/4/31),
asdasdasdasd_516003 6 corners 10 folded (61/8/31), stonelantern_509170 5 corners 7 folded 11 stretched (50/5/24), vase02_697093 3 corners 23 stretched (45/3/16).
| level (id) | corners, sides | human / w2 / w3 / w4 | gap | what the human did |
|---|---|---|---|---|
| drawn_12 Crook | 5+2r, curved, 2 4 2 4 4 8 4 | 68 / 36 / 28 (6x) / 45 (6x) | 23 | 22 q (par 21), 1 interior 3, border: 2 side points to 3, 1 side to corner, 1 reflex to 2 |
| lantern_231386 Cap Tip | round, curved | 69 / 20 / 47 (4x) / 40 (2x) | 22 | 18 q (par 16), four interior 3s (ring), no border shifts |
| rhombus Kite | 4, curved, 4 3 3 4 | 74 / 65 / 65 (2x) / 65 (2x) | 9 | 11 q, one adjacent 3-5 pair |
| drawn_15 Clover | 5, curved, 3 7 7 4 9 | 44 / 13 / 21 (16x) / 35 (8x) | 9 | 21 q (par 14), 4 threes + 1 five (2 adjacent 3-5), 4 side points to 3 |
| slant_step Ramp | 5+1r, flat, 7 2 3 2 3 3 | 75 / 34 / 66 (4x) / 61 (6x) | 9 | 17 q, no interior irregular; reflex to 2, 1 side point to 3 |
| drawn_07 Sail | 6, curved, 1 4 2 4 2 5 | 61 / 51 / 52 (8x) / 51 (2x) | 9 | 18 q, one 3 and two 5s, corner to 2 |
| drawn_08 Thorn | 5, curved, 1 6 1 7 7 | 49 / 36 / 36 (12x) / 42 (6x) | 7 | 14 q (par 20), NO interior irregular, 5 border shifts (2 side to 3, 2 side to corner, 1 corner to 2) |
| capsule Capsule | round, curved | 71 / 70 / 66 (4x) / 26 (2x) | 5 | 15 q (par 23), no interior irregular, 4 side points to corners |
| arrow Arrow | 5+2r, flat, 5 1 4 4 1 5 2 | 66 / 40 / 62 (6x) / 26 (28x) | 4 | 20 q, 2 threes + 1 five |
| disc Dome | round, curved | 69 / 61 / 67 (4x) / 33 (4x) | 2 | 21 q (par 21), four interior 3s |
| drawn_10 Hill | 5, curved, 4 4 1 8 1 | 50 / 29 / 28 (10x) / 48 (4x) | 2 | 12 q, one 3 plus 2 side points to 3 |
| lantern_148183 Elbow | 4, flat, 8 3 6 3 | 70 / 69 / 69 (2x) / 59 (10x) | 1 | 23 q, 1 interior 3 + 1 side point to 3 |
| lantern_258318 Roof Panel | 4, curved, 8 4 2 4 | 76 / 75 / 75 (4x) / 73 (6x) | 1 | 22 q, 2 threes + 1 five (2 adjacent 3-5), 1 side to 3 |
| bottle Bottle | 6+2r, curved | 66 / 53 / 65 (2x) / 57 (2x) | 1 | 20 q, 2 threes + 1 six, 2 corners to 2, 2 reflex to 2 |
| drawn_14 Knee | 4, curved, 6 3 8 3 | 68 / 67 / 67 (2x) / 51 (10x) | 1 | 23 q, 1 interior 3 + 1 side point to 3 |
The two large gaps (drawn_12, Cap Tip) and the 5-corner ones (Clover, Thorn, Hill, Sail) are where the prototype left triangles; 16 of the top 20 have
non-quad faces in both w3 and w4. Hard patches for the current filler, from the `bad_*` set (human best uses >= 4 irr; use as fixtures once the bank exists):
`bad_geode_699006` (5 corners 3 4 4 3 6: 26 q, 4 threes + 4 fives, 4 adjacent 3-5 pairs, score 65), `bad_sphinx_323722` (6 1 6 4 5: 27 q, 3+2, 4 pairs, 68),
`bad_vase02_446592` (1 6 6 4 9: 37 q, 2+2, 65), `bad_crag_245591` (6 3 4 4 5: 28 q, 2+3, 73), `bad_sphinx_384234` (4 9 1 8 4: 27 q, 2+2, 72),
`bad_sphinx_384361` (3 8 3 4 4: 30 q, 2+1, 68). Human irregular totals there are 5-9 (those six: 9, 7, 5, 5, 5, 5): a filler "knot" of that size on those is human-like; larger is not.

## 6. Rules for an implementer (ordered by expected gain; each can be asserted on the bank)
Use the human numbers above as budgets (best layout p50 / p90 of total irregular points: 3 corners 3/6, 4 unequal 4/6, 5 corners 5/8, 6 corners 2/6, 7+ 2/6).
1. **Zero-defect shapes must come out with zero.** If `convex - reflex == 4` and the side counts allow a decomposition into grids (all 4-corner equal-opposite, most L/T/U),
   the result has 0 irregular points and nq/par <= 1.05. Test: 10 of 10 human grid levels, 6 of 35 hexagon-class, 6 of 14 in 7+; fail = a search bug. Gain: largest, because it also bounds the cleanup.
2. **Defect budget = identity + class cap.** Assert the Euler identity `sum_int(4-v) + sum_bd(usual-v) == 4 - (convex - reflex)` for every fill (a validity check: it always holds for a valid disk); score each
   candidate by `excess = total_irr - |convex - reflex - 4|`. Reject (or add a heavy penalty to) any candidate above the class p90 total (above) and prefer <= p50. Test: bank share above p90 = 0.
3. **Make smoothness part of the objective, not only squareness.** Add the p90 of adjacent-quad size ratio and max/min size: within-level slopes are -49 points per unit and -17 per unit and
   they explain more than the irregular count. Targets: p90 ratio <= 1.2 (human median 1.17-1.23, 7+ 1.11), max/min <= 1.5 (human median 1.46). Test: bank medians within those.
4. **Penalise knots, not points.** Cost per irregular inside a knot (>= 3 irregular within 2 edges): about 1.5 score points each. Test: max knot <= 5 (human p90 4-5, 5-corner max 6),
   share of fills with knot >= 3 on 5-corner patches <= 76%, on 4-corner unequal <= 45%, on 6-corner <= 26%.
5. **Offer border role shifts as moves** (human: 1.4 per level, 82% of pentagons, 70% of 4-corner). The three that matter: side point to 3 quads (46%), side point to corner with 1 quad (26%),
   convex corner to 2 quads (18%). Candidate and cleanup operators must be able to apply them; a corner that is "2 quads" is legal. Test: take the human best of each `bad_*` level, feed its border roles to the filler and check it reaches the human score within 3 points.
6. **Singularities sit in the outer ring.** 85% of interior irregulars neighbour the border; 14% are at depth 2; depth >= 3 is 0.6%. For patches only 2-3 rings deep (the whole game set), an irregular point with all four neighbours interior is a flag. Test: share of interior irregulars with depth >= 2 <= 20% on the bank (check separately for deeper patches; see sec 8).
7. **Pair only unlike valences.** Of adjacent interior irregular pairs 77% are 3-5; 3-3 and 5-5 are 19%. Cleanup order: first remove adjacent like pairs (3-3 and 5-5 by merging or flipping the shared edge), then slide 3-5 pairs toward the border and onto it. Test: adjacent like pairs <= 0.15 per level.
8. **Pentagon template: one 5, then fix counts with 3s.** 12 of 14 convex pentagons use >= 1 interior five (mean 1.5 fives, 1.9 threes, 1.7 border shifts, no six); cap interior fives at 2 and threes at 3 unless the p90 budget says more. A 6-valent point only for a regular hexagon-like patch (2 of 168 levels). Test: valence-6 count <= 1% of fills; pentagon fills with 3 or more fives = 0.
9. **Unequal 4-corner: budget by side imbalance.** `irr <= 1.4 + 0.56 D + 1.5` with D = |a-c| + |b-d| (human mean 1.39 + 0.56 D, r 0.66). Row-count change = one 3-valent side point + one interior 3 or 5, spread over 2 rings (adjacent size ratio <= 1.2); do not add a row of 4-3 pairs. Test: fill irr vs D line; excess slope <= 0.2 above the human fit.
10. **Target quad count and size.** Aim for nq ~ 1.10 x par (p10 0.90, p90 1.40; 62% above par) and mean edge ~ 0.95 x border spacing; do not let the "nearest wanted quad count" tie-break pick fewer than 0.95 par when a 1.1 par candidate is within 3 points (more quads: +0.7 points each). Test: bank median nq/par in 1.05-1.15.
11. **Curved patches get one more singularity, not a different topology.** Flat 6-corner 2.0 vs curved 3.7 irr; 4-corner 2.7 vs 3.3. Do not penalise curved fills for one extra defect relative to the flat budget; test: curved budget = flat p50 + 1.
12. **Holes need a ring of border shifts.** 5 levels, 4.0 border shifts and 2.8 interior irregulars per level (6.8 total, max 10). Do not apply the 5-6 corner caps to patches with holes; test: only check the identity of rule 2.

## 7. Suggested order of work (what to build first)
Rule 2 (identity + budget as a score) and rule 1 (zero-defect search check) first, because they need only counts; then rule 3 and 4 in the candidate objective
(`TEMPLATE_MARGIN`-style ranking in `fill/tile.rs` currently ranks by squareness only); then the cleanup operators of rules 5 and 7; rules 8-10 as candidate sets/templates.

## 8. What I could not determine
- The current filler's irregular points, scores and gaps (no output, no cargo allowed): sections 1 and 5 use the prototype (69% of its w3 fills, 44 of 64, contain triangles, and their scores are inflated).
  Geode's actual fills of the 65 `bad_*` patches (dump folder of `geode_dump.rs`) were not found; with them the per-class Geode-vs-human irregular, knot and valence table and a real top 20 are a one-hour job.
  Everything about "Geode's knot" is therefore untested; rules 2-4 give thresholds to test it with.
- Where on a "straight line through the patch" irregulars sit in grid terms (only the Euclidean collinearity test was run: 28% on one line) and the orientation of 3-5 pairs relative to rows.
- Behaviour in deeper patches (> 3 rings): the game's patches are small (deepest vertex 2 edges, median), so rule 6 and the "depth" numbers may not carry over to large Geode patches.
- Rows added vs corners moved as a sequence (order of actions in the logs not mined); human quad count > par may partly come from the `springy` settle (not examined).
- Flat vs curved uses a singular-value proxy, not the game's own flag; side-length "pattern" was only reduced to opposite-equality, min side 1 edge, and max/min ratio. Min side 1 edge: 4 corners 3.3 irr (n=9), 5 corners 5.0 (n=5), 6 corners 3.1 (n=14), 7+ 3.7 (n=6) vs 3.6 (unequal, n=42) / 5.0 / 2.7 / 1.6 for min side >= 2.
- Human best layouts are best by squareness, so a lower-irregular layout of the same patch may exist; the within-level data (fewest-irr solve 3.25 vs best 3.40) suggests they are close.
