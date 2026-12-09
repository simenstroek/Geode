# Quads from shape patches: unattended plan (approved 2026-12-03)

## Goal
An SDF Composer file goes in; a closed, all-quad mesh comes out that follows the shapes' own edges, as a method of the
Quad Mesh node in Geode.

## Current state (2026-12-05, read this first)

**Update 2026-12-08 (night-1208, details in `docs/night-1208-plan.md`, last section):** the pipeline below still holds. Changed since: proxy resolution follows the thinnest Shell wall, proxy crumbs are dropped and small non-disk patches dissolved, flat 7+ patches skip the plane split, the filler pre-ranks without projection and is par-aware, curved 3/4-sided patches of up to 40 border points use the searched filler. `GEODE_LAYOUT_FIX` and `Options.fix` are gone; switches that remain are listed in `docs/night-1208-plan.md`. Numbers: TopoTests bad sum 20.24 (flipped 372, crossing 0, folded 12), TopoChallenge 0.1 bad 1.98, 0.05 bad 0.65, Boat01 0.1 open 18, Outfit 0.02 bad 8.1.

**Update 2026-12-09 (night-1209, `docs/night-1209-plan.md`, "State at the end"):** pipeline unchanged. Changed since: Boat01 is closed (pinched points parted before the twisted-patch dissolve), odd fixed borders get one triangle, wrapped 3-sided patches follow their lengths, the Quad Mesh keeps each quad's identity through Displace, Subdivide and Auto UVs (exact pairing), a second run on one thread makes the same quads. Off: `GEODE_SHORT_ODD`, `GEODE_RING_CUT`; curved cap stays 40. Numbers: TopoTests unchanged (bad 20.24, flipped 372, crossing 0, folded 12), TopoChallenge unchanged, Boat01 0.1 open 0 (bad 15.09), Outfit (re-saved file) bad 10.27 with 22 patches unfilled, game mean gap 1.8 (gap>5 19%).

The sections below this one are history, oldest decisions first. Current work: better **patch layout**, judged on the user's
TopoChallenge model (in their library, not in the repo) in the node's "show patches only" preview. The other library files
are not being scored for now.

### Pipeline, in the order `patches::run` does it
1. Layer fields with **chamfers turned into hard joins** (`without_chamfers`). The quads stay on that sharp surface until a
   projection step exists; a chamfer's own patch strip should come back with it.
2. Marching cubes (resolution 420), weld by position, **`unpinch`** (an edge on four triangles, where the mesher's surface
   touches itself, is parted), relax.
3. Label each triangle by layer, shape, face and axis sides (the grid on a holed sphere or cylinder was deleted in step 2: it never fired). Cut triangles where
   the label changes. Patches are the connected runs of one label.
4. **`dissolve`**: a patch with two corners or fewer joins a neighbour across a flat border, before any cutting.
5. All cutting, large first: `chunks`, split unusable patches by an axis plane, `straighten` those borders, `strips`.
6. `curved_borders` marks borders on sharp bends (blue in the preview). Then `fold` merges narrow patches, never across blue.
7. `four_corners` cuts five- and six-cornered patches, **each once**. Triangles are left to the quad builder.
8. With `patches_only` the run stops here. Otherwise borders become arcs, `fill` makes the quads, then smoothing.

Rule from the user: all cutting happens before folding.

### Corners
A corner is a point where three or more patches meet **and** the outline turns more than 45 degrees (`corner_points`). The
five/six cut counts only those. (The node had a `junction_corners` option that counted every junction at any angle, so a
rectangle with a T became two rectangles; it made the quads worse and was removed on 2026-12-06. `junction_points` is still
used by `dissolve` and the diagnostics.)

### Patch borders in the graph (2026-12-06)
The node's mesh carries the edges between patches (`RawMesh::patch_edges`). Subdivide splits them with their edges and
Displace keeps them; Remesh and the other meshers make none. Auto UVs has three methods (`UvMethod`, stored as the `patches`
and `planar` switches): Automatic (xatlas cuts), Patches and Planar.

**Patches** (`src/uvpatch.rs`): each patch is an island. Every island is flattened on the surface as it is (least squares
conformal map, then up to 40 rounds of as-rigid-as-possible relaxing with every point free, keeping the best state with no
turned triangle and an outline that does not cross itself). Neighbours are joined when they flatten together within
`max_stretch` (1.3) along a border that is at least `min_border` (10 %) of the boundary of each; without that limit
islands grow long strips on thin bridges. Patches xatlas has to cut (rings round holes) are cut by it.

**Automatic** flattens a smoothed copy of the surface (`smoothing`, default 3), which rounds the creases of a clean mesh:
mean anisotropy 1.21 and worst island 9.3 on TopoTest07, against 1.007 with smoothing 0. `relax` (default on) flattens each
xatlas island again on the real surface, keeping xatlas's layout where that is less stretched: 1.10 and 1.31 at smoothing 3.

**Packing** (both): islands are laid on a 512 grid as the cells they touch (4 turns each, biggest first, first free place,
one scale for all, searched), not as bounding boxes. xatlas cannot pack charts it did not make (its input-UV mode re-cuts
them, and the Rust wrapper gives no output for its UV-mesh mode).

**Seeing it** (2026-12-06): the Mesh graph view has a view-options button beside Wireframe: wireframe, patch borders (blue),
UV borders (red), stretch (blue to red, per triangle, also in the UV layout) and checkers (with a size). A Run keeps what it
made in memory (`MeshCache::last_shown`) and the view shows that, so the borders survive a Run instead of being lost reading
the OBJ back. The eye now also works on Auto UVs and Transfer UVs nodes, for a quick look at the unwrap. Stretch is the same
measure the joins use: the worst of the island's area stretch, its mean anisotropy and the distortion 95% of its area stays
within (so a stretched corner is not averaged away).

**Reuse** (2026-12-06): every node that makes a mesh (Quad Mesh, Remesh, Subdivide, Displace, Transfer UVs, Auto UVs) keeps
its result in `MeshCache::values`, by what it depends on (`Runner::value_key`: its settings and everything before it, the
seed, the files read, the preview's triangle limit). A run or preview that finds the same key skips the node ("node 3:
reused what it made last time" in the log), so changing Auto UVs settings does not make the quads again. Two results are
kept per node and 30 million triangles in all; a terrain cut into chunks is not kept.

The OBJ writer for a mesh with UVs writes one `v` per point of the mesh (islands cut points apart; they are welded again by
source vertex) and one `vt` per cut point, and honours "write quads" by pairing triangles that are not across an island
border.

### TopoChallenge, measured at c299c4d (not re-measured since)

| edge | junction corners | patches filled | open edges | bad % |
| --- | --- | --- | --- | --- |
| 0.03 | off | 560 / 560 | 0 | 6.67 |
| 0.05 | off | 427 / 427 | 0 | 10.31 |
| 0.1 | off | 304 / 304 | 0 | 16.26 |
| 0.03 | on | 693 / 693 | 0 | 8.52 |

At 0.03 with junction corners off there are 159 flipped quads and 3 patches shaded in the preview. The node run headless at
0.1 gives 304 patches, 5936 quads and 96 triangles.

### Layout experiments (branch exp-layout, 2026-12-05)
`GEODE_LAYOUT_DIAG=1` prints, per patch, its corners, side lengths (in proxy triangles), how much of each side is a real
border, the corner angles and the share of bad quads expected from them (`Outline::expected_bad`); the test adds `PATCHBAD`
(what the filler really made) per patch. Over edges 0.03, 0.05 and 0.1 (1279 patches) what predicts a bad patch is its
smallest corner: four-sided patches with a corner under 30 degrees are 8% of the patches, 34% bad quads and 76% of the
flipped quads of the four-sided patches; three-sided patches with a corner under 40 degrees give 70% of the three-sided bad
quads. With all corners between 30 and 150 a four-sided patch is 4.8% bad. Side ratio and mismatch of opposite sides
come second. More than half of the sharp corners have a side that is no real border.
- **Noise.** One run is not evidence: two joins more or less move flipped by 40 and crossing pairs by 300 (the filler's
  annealing re-rolls with every change in the arc count). Compare sums over edges 0.03, 0.05, 0.1, or per-patch tables.
- `join` (`GEODE_LAYOUT_JOIN=1`, off by default): a patch expected to fill badly joins the neighbour across a border that
  is not a sharp bend when the two are a disk with 3 or 4 corners and fewer bad quads are expected. 9 to 17 joins:
  bad quads 3557 to 3413 over the three edges, flipped 280 to 296, crossing pairs 1837 to 1962: no gain worth the risk.
  With more joins (15 to 41) it is worse: bad 7.00/10.54/18.45 against 6.20/12.42/16.44.
- Failed: joining before the five and six cut (results of 4 to 6 corners, then 4 to 5): flipped 80 to 155, crossing pairs
  384 to 1062. Dissolving patches of three corners (not two) before cutting: bad 13.4, flipped 127. Joining a
  three-cornered patch with no check on the neighbours' corners: a neighbour loses a corner that is no junction any more
  and the filler leaves open edges (the check is in `join_poor`).
- What is left is mostly sharp corners between two real borders (a flat sliver between two ridges that meet at 20
  degrees, 5 proxy triangles wide at its base): cutting across leaves the same wedge, smaller; only a filler that can end
  such a sliver, or a layout that may move a real border, helps.

### Open
- The quads close but look rough: ragged creases, and at the default edge 0.1 about one in six quads is bad.
- A lens-shaped patch on a flat face can survive `dissolve`: another border arriving on its sharp side gives it three
  corners. A rule for lenses was tried and removed (it did not catch the case and spoiled another patch).
- Two-cornered patches made by the later cuts or folds are not revisited.
- `unpinch` leaves points in the same place; whether export or UVs weld them back together is unchecked.
- No projection back onto chamfers yet (step 1).
- Mirrored modelling for Remesh and Quad Mesh (for speed, not to hide asymmetry): done as the `symmetry` setting, see `docs/symmetry-mode.md`; how a spline or wire layer should
  be meshed is undecided.

## Where we are (2026-12-03)
Spike in `src/quadfield/tests.rs` (`patch_layout_of_a_file`) and `src/quadfield/fill.rs`. Checkpoint committed at approval.

| | Vase02 | StoneLantern |
|---|---|---|
| Patches filled | 494 / 504 | 499 / 514 |
| Mean corner error from 90 deg | 18.6 | 19.0 |
| Bad quads (corner < 30 or > 150) | 9.8% | 9.4% |

## New direction (2026-12-03, during M3, from the user)
"Im not entirely sure how we get from perfectly square patches (rocket for example) to wobbly loops. I suspect its
because of the edge matching in multiple directions to preserve loop count across the entire model. I dont want to fully
triangulate and merge verts on all corners, but preserving straightness in loops is pretty important. Maybe we can allow
triangulation by some measure. Not everywhere, but where it prevents having to break a uniform grid."

So "all quads" becomes: quads, with a few triangles where they keep a grid uniform. Straight loops come first. The
targets for bad and flipped stay.

## Milestones, in order
Targets in M2 and M3 are goals, not promises.

**M0 Checkpoint.** Commit the current work locally.

**M1 Scoreboard.** One command runs a fixed set of files (Vase02, StoneLantern, a box, box + cylinder, blended join,
Rocket, Bearing, HexNutComplex, Mushroom, Arch) and reports per file: filled %, open edges, edges on 3+ faces, flipped
quads, corner error, bad %, irregular points, distance to the surface, time. Fixed-view pictures. Same input gives same
numbers on every run. Find why the plain box takes over 5 minutes.
Done: a baseline table for all ten files.

**M2 Every patch filled, mesh closed.**
Done: 100% filled, 0 open edges, 0 edges on 3+ faces on every file.

**M3 Quality.** Squarer chunks, no long strips, fewer lines meeting at one point, border points that slide along their
border, better 3/5/6-corner patterns.
Done: bad quads under 3%, mean corner error under 12 deg, 0 flipped quads, edges of the shapes stay on the shape edges.

**M4 Into Geode.** The code leaves the test file; a "Shape patches" method on the Quad Mesh node for SDF input, with a
quad size setting, progress and Cancel.
Done: works from the app and headless, under 60 s on Vase02, tests for the new code, a screenshot of the result.

## Baseline
M1, 2026-12-03, default settings (resolution 420, quads 100, chunk 12, smooth 30, relax 5). Reproduce, from the repo
root with nothing else running (about 6 minutes; table.md, logs and pictures land in the folder given):

    python tools/shape_quads_scoreboard.py <output folder>

| file          | filled  | quads | open | 3+ edges | flipped | corner err | bad % | irregular | dist mean | dist max | time s |
| ---           | ---     | ---   | ---  | ---      | ---     | ---        | ---   | ---       | ---       | ---      | ---    |
| Vase02        | 494/504 | 18698 | 246  | 0        | 520     | 19.65      | 10.10 | 526       | 0.0136    | 0.4359   | 54.1   |
| StoneLantern  | 501/514 | 20770 | 276  | 0        | 247     | 19.82      | 10.04 | 522       | 0.0140    | 0.7261   | 49.5   |
| Rocket        | 166/176 | 5908  | 284  | 0        | 121     | 16.80      | 10.87 | 315       | 0.0195    | 1.4231   | 8.4    |
| Bearing       | 327/327 | 18726 | 0    | 0        | 196     | 14.44      | 6.34  | 110       | 0.0120    | 0.2775   | 58.6   |
| HexNutComplex | 215/219 | 11499 | 234  | 0        | 44      | 10.70      | 1.87  | 328       | 0.0160    | 1.0369   | 17.5   |
| Mushroom      | 430/452 | 16340 | 444  | 0        | 23      | 14.08      | 4.00  | 661       | 0.0096    | 0.8413   | 43.3   |
| Arch          | 173/189 | 12923 | 474  | 0        | 0       | 9.17       | 1.35  | 448       | 0.0078    | 0.2292   | 14.4   |
| box           | 358/384 | 19536 | 724  | 0        | 0       | 2.61       | 0.14  | 654       | 0.0001    | 0.0577   | 14.6   |
| boxcyl        | 362/386 | 16326 | 576  | 0        | 1       | 5.22       | 0.34  | 512       | 0.0015    | 0.1335   | 16.5   |
| blend         | 362/384 | 16645 | 526  | 0        | 0       | 5.99       | 0.44  | 475       | 0.0014    | 0.0979   | 15.8   |

- open, 3+ edges: edges of the quad mesh with one face, or three and more. irregular: points of the quad mesh without
  exactly 4 edges (points on an open outline count too).
- corner err: mean distance of a quad's corners from 90 deg. bad %: quads with a corner under 30 or over 150.
- flipped: quad normal against the SDF gradient at its centre.
- dist: |SDF| at quad centres and edge middles, in wanted quad sizes (box diagonal / 100).
- The same file now gives the same numbers on every run (fixed hash keys). The figures under "Where we are" came from a
  run with random iteration order, so they differ a little.
- box, boxcyl and blend are in tests/shape_quads/; the other seven are read from H:/My Drive/NoiserLibrary/SDFs/.
- The box taking over 5 minutes was the QuadWild export's decimation step (GEODE_LAYOUT_DECIMATE), not the fill path:
  on flat faces one point swallowed its neighbours into a huge fan. src/decimate.rs now limits a merged point to 16
  edges: 348 s to 10 s. This also applies to the app's mesh export decimation.

## M2 result
2026-12-03. All ten files: every patch filled, 0 open edges, 0 edges on 3+ faces, no quad with a repeated point, none
doubled, none wound against its neighbour. Same command as the baseline:

| file          | filled  | quads | open | 3+ edges | flipped | corner err | bad % | irregular | dist mean | dist max | time s |
| ---           | ---     | ---   | ---  | ---      | ---     | ---        | ---   | ---       | ---       | ---      | ---    |
| Vase02        | 504/504 | 19247 | 0    | 0        | 572     | 20.38      | 11.11 | 368       | 0.0135    | 0.4359   | 55.0   |
| StoneLantern  | 514/514 | 21148 | 0    | 0        | 249     | 19.93      | 10.33 | 362       | 0.0141    | 0.7261   | 49.8   |
| Rocket        | 176/176 | 6446  | 0    | 0        | 121     | 15.96      | 10.18 | 107       | 0.0186    | 1.4231   | 8.5    |
| Bearing       | 327/327 | 18726 | 0    | 0        | 196     | 14.44      | 6.34  | 110       | 0.0120    | 0.2775   | 58.5   |
| HexNutComplex | 219/219 | 13160 | 0    | 0        | 29      | 10.17      | 1.34  | 141       | 0.0150    | 0.8652   | 18.8   |
| Mushroom      | 452/452 | 16998 | 0    | 0        | 23      | 14.13      | 3.89  | 401       | 0.0096    | 0.8413   | 44.6   |
| Arch          | 189/189 | 13930 | 0    | 0        | 0       | 8.95       | 1.21  | 94        | 0.0078    | 0.2320   | 14.4   |
| box           | 384/384 | 21106 | 0    | 0        | 0       | 2.75       | 0.17  | 112       | 0.0001    | 0.0577   | 15.2   |
| boxcyl        | 386/386 | 17294 | 0    | 0        | 1       | 5.26       | 0.31  | 112       | 0.0014    | 0.1335   | 17.3   |
| blend         | 384/384 | 17614 | 0    | 0        | 0       | 5.90       | 0.30  | 108       | 0.0013    | 0.0979   | 15.7   |

- The cause: unequal four-sided patches, plus one seven-sided patch in HexNutComplex (it was skipped before filling).
- Fill, in order: grid or split from the middle as before; unequal four sides get rows where three segments become one;
  more than six sides are cut in two along a line between corners; anything left is one grid with its corners moved
  along the border (always possible for an even border; on the ten only one half of that seven-sided patch gets it).
- Quality against the baseline: HexNutComplex and Rocket better; Vase02 (bad 10.10 to 11.11 %, flipped 520 to 572,
  corner 19.65 to 20.38) and StoneLantern (bad 10.04 to 10.33 %) a little worse with the formerly missing patches now in;
  the others at most 0.15 degrees and 0.03 % of bad worse, or better.
  The Vase02 difference is the new patches: about 250 of the 549 added quads are bad. Fewer irregular points everywhere except Bearing
  (same), mostly because points on open outlines counted as irregular.
- Tried and removed, for M3: repairing the segment counts by chains across strips after annealing. Almost no patch then
  needs transition rows and irregular points drop (box 112 to 32), but strips of unlike width get one count: box corner
  error 2.75 to 5.18, 14 % more quads.

## M3 log
Single files run with the test's defaults; numbers are flipped / corner err / bad % / dist max. Baseline is the M2 table.

Diagnosis (temporary counters and a picture with bad quads red, flipped blue):
- Flipped is real: of Vase02's 572 only 5 have 3 corner gradients agreeing with the quad. Not a measuring artefact.
- Most flips and bad quads exist before smoothing (Vase02 749 flipped, 16.2 % bad), smoothing removed only a part.
- Flipped quads sit in thin features (Rocket's fins), where a grid point projects to the other wall.
- Bad quads sit on pinned borders (Vase02: 19 % of quads with two pinned points, 8 % of free ones), in narrow bands and
  grooves, at points where many patches meet, and in 3-corner patches (22 %). Fill path is not the cause: grids and
  split-from-middle patches hold nearly all of them; transition rows are bad on Vase02 only (48 %, 549 quads).

Experiments:
- E1, guarded smoothing (in place, a move refused if the point's quads get further from square; border points slide
  along their arc's own line): Rocket 94 / 11.50 / 4.95 / 1.85, HexNut 26 / 8.77 / 1.38 / 3.17, Vase02 432 / 14.15 /
  7.00 / 4.09, box 0 / 2.63 / 0.04 / 0.058. Large gain in angles; dist max much worse, so not kept as is.

- E2, same with a guard on the height of quad centres and side middles over the surface: Vase02 444 / 14.50 / 7.31 /
  0.31, Rocket 98 / 11.53 / 5.00 / 1.18, HexNut 29 / 9.65 / 1.38 / 2.33 (that maximum is already there before smoothing).
- E3 (limit per quad) as good as E2; E4 (settled points skipped) cut Vase02's time from about 3 min to 74 s (baseline 55)
  for 0.3 degrees; E5 (a point counts as settled below 0.5 % of its spacing, not 2 %) kept: E3's angles at E4's speed.
- Sweeps, no use: 15 or 80 smoothing rounds instead of 30 (within 0.1 degree of each other); more slack for evening
  moves (HexNut flipped 28 to 32); a weaker barrier beyond 45 degrees (HexNut bad 1.47 to 1.99 %).
- E8, while a patch is filled its points go to its own triangles first (not to the far side of a thin wall), kept:
  Rocket 60 / 11.41 / 4.31 / 1.28, HexNut 23 / 9.72 / 1.47 / 2.32, Vase02 355 / 14.44 / 7.14 / 0.32, but Vase02 now 92 s.

Straight loops (after the new direction). New columns: bend deg = mean turn of a line at a point with four edges and
four faces, in the surface's plane; bent % = share over 20 deg; tri % = triangles among faces. Points where a line ends
are not measured (nor are irregular points of all-quad meshes), and real borders that turn on purpose count as bends.

- E8 turned out to bend loops more than M2's plain smoothing: bend / bent % M2 -> E8: Rocket 7.74 / 9.92 -> 9.47 / 14.35,
  HexNut 3.21 / 1.72 -> 6.46 / 8.39. Part of E1's angle gain was bought with wobble.
- Diagnosis, Rocket (box):
  - Counts: arcs are off their own length by 1.88 segments on average, 17.8 at most (box 1.06 / 4.9); only rounding,
    with the annealing switched off: 0.82 / 2.0. 106 of 473 arcs are shorter than one quad.
  - Opposite points of grid sides are out of step by 0.79 segments on average, 49 % by over half (box 0.18, 12 %);
    without the annealing 0.38 and 23 % (box 0.05, 2 %). So the compromised counts slant the grid lines.
  - Without annealing but all quads, 108 of 129 four-sided patches need transition rows instead and loops get no
    straighter (9.47 -> 9.77). Matching has to be given up together with the 3:1 rows.
  - Not the cause: chunk cuts (chunking off: 9.34 / 13.51). Real borders bend most (mean 20 deg, 33 % over 20, partly
    intended), inside patches 8 deg; smoothing took the inside from 6.4 to 8.2 deg.
- Smoother, Rocket and HexNut (bend / bent / bad %): averaging unchecked = M2 (7.67 / 9.60 / 10.0; 3.25 / 1.82 / 1.25);
  averaging first, then moves refused only for corners beyond 45 deg off square (kept): 9.81 / 13.00 / 4.44 and
  3.59 / 2.33 / 0.58, HexNut distance max 0.84 (M2 0.87, E8 2.32). The same without the first phase: 9.68 / 13.59 and
  5.11 / 5.41. Tried, no better: a small all-angle term (10.43), no search steps for good points above cost 0.5 / 1 / 4
  (bad up to 8 %, bend the same), search steps that must gain, no sliding on real borders (9.94), no height guard.
  Open: on Rocket fixing the bad quads still costs 2 deg of bend; leaving them (M2 level) keeps lines as straight as M2.
- Triangles (GEODE_LAYOUT_TRIS=t, default 0.25, 0 = all quads): a four-sided patch whose opposite sides differ by at
  most t times the shorter takes the whole difference in one row of quads and triangles; the count solver charges such a
  difference 0.3 per line instead of forbidding it. Counts stay even, other patches stay all quads.
  Rocket by t (bend / bent / tri / flipped / bad): 0: 9.81 / 13.00 / 0 / 76 / 4.44; 0.25: 8.12 / 10.68 / 1.13 / 59 /
  3.34; 0.5: 9.08 / 12.17 / 2.33 / 69 / 3.53; 1: 8.77 / 11.55 / 3.23 / 56 / 3.24. Box: bent 0.60 -> 0.42, corner 2.77 ->
  2.27 at 0.57 % triangles. 0.25 taken.
- Not tried: odd arc counts (needs triangles in 3-, 5- and 6-sided patches, or counts odd only between four-sided ones),
  triangles anywhere but four-sided patches, chunking, corner detection.

- Default settled on straight loops: smoothing is plain averaging again (in place, settled points skipped), and the
  search that repairs bad quads is a switch, GEODE_LAYOUT_FIX=1. Rocket / Vase02 at TRIS 0.25: without it bent 8.12 /
  8.26 % and bad 7.65 / 9.04 %; with it bent 10.68 / 12.01 % and bad 3.34 / 4.74 % (M2: 9.92 / 8.52 and 10.18 / 11.11).
- Time: the triangle search for E8 only when the straight projection moves over 0.1 quad (4 s of Vase02's 99), normals
  every tenth round (8 s); 15 rounds instead of 30 was another 18 s with the same quality (not taken: without FIX the
  default is already under 60 s).
- Triangles can raise the quad count (Rocket 6446 -> 7593, box 21106 -> 24748): equal-count compromises had made some
  meshes coarser than asked (rounding alone gives box 24984), but Rocket's own rounding gives 5966, so there the solver
  also lengthens arcs until a difference is small enough for triangles. At TRIS 1 Rocket has 6123 faces, 3.2 %
  triangles, bent 11.55 % with FIX.

M3 result (defaults: TRIS 0.25, FIX off; same command as the baseline). Closed and filled on all ten:

| file          | filled  | quads | open | 3+ edges | flipped | corner err | bad % | irregular | dist mean | dist max | time s | bend deg | bent % | tri % |
| ---           | ---     | ---   | ---  | ---      | ---     | ---        | ---   | ---       | ---       | ---      | ---    | ---      | ---    | ---   |
| Vase02        | 504/504 | 20178 | 0    | 0        | 426     | 18.24      | 9.46  | 526       | 0.0130    | 0.5187   | 58.4   | 7.59     | 8.13   | 0.90  |
| StoneLantern  | 514/514 | 24533 | 0    | 0        | 248     | 18.74      | 9.07  | 628       | 0.0117    | 0.5413   | 54.6   | 7.47     | 8.30   | 1.28  |
| Rocket        | 176/176 | 7593  | 0    | 0        | 77      | 14.32      | 8.09  | 164       | 0.0145    | 1.3144   | 9.6    | 6.74     | 8.04   | 1.13  |
| Bearing       | 327/327 | 20723 | 0    | 0        | 61      | 13.55      | 5.25  | 280       | 0.0113    | 0.2838   | 62.1   | 4.54     | 4.56   | 0.82  |
| HexNutComplex | 219/219 | 15944 | 0    | 0        | 23      | 10.29      | 0.84  | 314       | 0.0127    | 0.8458   | 23.7   | 3.26     | 1.64   | 1.08  |
| Mushroom      | 452/452 | 17567 | 0    | 0        | 15      | 13.36      | 3.47  | 567       | 0.0089    | 0.6479   | 46.8   | 5.51     | 5.51   | 1.13  |
| Arch          | 189/189 | 16250 | 0    | 0        | 4       | 7.01       | 0.28  | 206       | 0.0067    | 0.1294   | 16.3   | 2.05     | 1.40   | 1.11  |
| box           | 384/384 | 24748 | 0    | 0        | 0       | 2.30       | 0.13  | 148       | 0.0001    | 0.0577   | 15.9   | 0.83     | 0.35   | 0.57  |
| boxcyl        | 386/386 | 25776 | 0    | 0        | 2       | 4.05       | 0.16  | 240       | 0.0010    | 0.1335   | 18.3   | 1.37     | 0.80   | 0.87  |
| blend         | 384/384 | 25490 | 0    | 0        | 1       | 4.36       | 0.15  | 228       | 0.0009    | 0.0906   | 17.4   | 1.36     | 0.81   | 0.83  |

The M2 build measured with the new columns, for comparison:

| file          | bend deg | bent % |
| ---           | ---      | ---    |
| Vase02        | 7.96     | 8.52   |
| StoneLantern  | 7.97     | 9.26   |
| Rocket        | 7.74     | 9.92   |
| Bearing       | 4.65     | 5.03   |
| HexNutComplex | 3.21     | 1.72   |
| Mushroom      | 5.32     | 5.62   |
| Arch          | 1.99     | 1.74   |
| box           | 0.77     | 0.56   |
| boxcyl        | 1.49     | 1.19   |
| blend         | 1.50     | 1.23   |

With GEODE_LAYOUT_FIX=1 (run before the two speed changes; same quality within 0.2 deg, times now lower):

| file          | filled  | quads | open | 3+ edges | flipped | corner err | bad % | irregular | dist mean | dist max | time s | bend deg | bent % | tri % |
| ---           | ---     | ---   | ---  | ---      | ---     | ---        | ---   | ---       | ---       | ---      | ---    | ---      | ---    | ---   |
| Vase02        | 504/504 | 20178 | 0    | 0        | 317     | 16.31      | 4.74  | 526       | 0.0131    | 0.5115   | 99.3   | 10.04    | 12.01  | 0.90  |
| StoneLantern  | 514/514 | 24533 | 0    | 0        | 171     | 16.89      | 3.72  | 628       | 0.0115    | 0.5020   | 117.8  | 8.81     | 11.15  | 1.28  |
| Rocket        | 176/176 | 7593  | 0    | 0        | 59      | 12.88      | 3.34  | 164       | 0.0143    | 1.3144   | 17.3   | 8.12     | 10.68  | 1.13  |
| Bearing       | 327/327 | 20723 | 0    | 0        | 33      | 11.97      | 1.90  | 280       | 0.0115    | 0.2786   | 92.5   | 5.26     | 6.06   | 0.82  |
| HexNutComplex | 219/219 | 15944 | 0    | 0        | 15      | 9.38       | 0.36  | 314       | 0.0122    | 0.8112   | 33.1   | 3.43     | 1.94   | 1.08  |
| Mushroom      | 452/452 | 17567 | 0    | 0        | 18      | 12.42      | 0.87  | 567       | 0.0090    | 0.6474   | 72.5   | 5.85     | 6.46   | 1.13  |
| Arch          | 189/189 | 16250 | 0    | 0        | 2       | 6.69       | 0.10  | 206       | 0.0067    | 0.1178   | 21.8   | 1.98     | 1.36   | 1.11  |
| box           | 384/384 | 24748 | 0    | 0        | 0       | 2.27       | 0.04  | 148       | 0.0001    | 0.0672   | 20.9   | 0.84     | 0.42   | 0.57  |
| boxcyl        | 386/386 | 25776 | 0    | 0        | 0       | 3.97       | 0.05  | 240       | 0.0010    | 0.1335   | 25.3   | 1.35     | 0.85   | 0.87  |
| blend         | 384/384 | 25490 | 0    | 0        | 0       | 4.34       | 0.07  | 228       | 0.0009    | 0.0912   | 24.8   | 1.38     | 0.91   | 0.83  |

Targets not met: bad under 3 % (Vase02, StoneLantern, Rocket, Bearing, Mushroom) and corner under 12 deg (Vase02,
StoneLantern, Rocket, Bearing, Mushroom) by default, and flipped is 0 on box only.

Regressions against M2 at the defaults, with TRIS 0 runs to attribute them: flipped Arch 0 -> 4 (TRIS 0: 0, so the
triangle rows), boxcyl 1 -> 2, blend 0 -> 1 (not checked); distance max Vase02 0.436 -> 0.519 (TRIS 0: 0.426, triangles),
Bearing 0.278 -> 0.284 (not checked). Irregular points rise where triangles end lines (Rocket 107 -> 164, boxcyl 112 ->
240). Face counts differ from M2 by up to about half, so the angle and straightness comparisons are not like for like.
A repeat run of box gives the same SCORE line.

Second round (face count, triangles beside 3-, 5- and 6-sided patches, time). Defaults unchanged (TRIS 0.25, FIX off).

**Round 2 rejected (manager):** loops bend more on 9 of 10 files, triangles triple, and a long column of triangles runs
down Rocket. DRIFT and the uneven split are taken out again (the filler is that of commit 3d5bd40); only the chunking
speed-up stays. "Kept" and the tables below describe the rejected state.

- Correction to the round above: most of its straightness gain on Rocket was the finer mesh, not the triangles. All
  quads at 7643 faces (QUADS 108.5) bends 8.30 %; M3 at 7593 faces 8.04 %. Triangles did lower bad and flipped there.
- "Rounding alone" (every arc at its own length): Rocket about 5950 faces, HexNut 15300, box 24880, Vase02 14560. So
  M2 and M3 were far from the size asked for in both directions (M2 coarser on box, M3 +28 % on Rocket, +39 % on Vase02).
- Tried, Rocket faces / bent % / bad %: M3 7593 / 8.04 / 8.09. Penalty only for lengthening: 5671 / 9.74 / 8.23
  (HexNut shrank to 10748 faces). Any difference of up to 2 segments always taken as triangles: 5988 / 9.87 / 7.70,
  4.9-6.1 % triangles, HexNut bent 2.34-2.99; not kept. Triangle cost 1 instead of 0.3, TRIS 0.5: no better.
- Kept: with triangles on, an arc pays 3 per squared half count off its rounded length (DRIFT); a 3-, 5- or 6-sided
  patch that no split from the middle fits is split anyway and each of its grids takes its mismatch as triangles, up to
  a shortfall of 8 segments (SHORTFALL) or TRIS of its shortest side. Rocket 6699 faces / 8.25 / 6.59, 3.25 %
  triangles; at matched size (QUADS 106.5, 7883 faces) 7.28 / 5.55. Vase02 at matched size (QUADS 110, 19509 faces)
  8.67 / 10.28 against M3's 20178 / 8.13 / 9.46: slightly worse there.
- Time: chunking keeps the triangle neighbours from one round to the next (same SCORE lines): Bearing 57 -> 52 s,
  Vase02 57 -> 51 s. Smoothing is only about 11 s of Bearing's time; chunk rounds 4-7 take 12 s for 28 cuts.
- Not done: the Arch flips from triangle rows (4 -> 3 by the above, not looked into).

DRIFT alone, without the uneven split (faces / bent % / bad %): Rocket 6828 / 8.39 / 7.02, HexNut 15196 / 1.76 /
1.26, Vase02 16307 / 9.53 / 11.09 (flipped 472, distance max 0.48). With the split: 6699 / 8.25 / 6.59, 14928 / 2.06 /
0.91, 16628 / 9.36 / 10.60 (338, 0.38). Kept, although HexNut bends 0.3 % more: everything else gains. The split does
not end the forcing: on Vase02 34 three-, 11 five- and 49 six-sided patches still fit neither way and get moved corners.
On Rocket a column of triangles runs down one long border of the body (from DRIFT, not the split): TRIS caps the
difference only as a share of the shorter side. An absolute cap is the next thing to try.

Final table of this state (repeats the earlier run's numbers exactly, times aside):
| file          | filled  | quads | open | 3+ edges | flipped | corner err | bad % | irregular | dist mean | dist max | time s | bend deg | bent % | tri % |
| ---           | ---     | ---   | ---  | ---      | ---     | ---        | ---   | ---       | ---       | ---      | ---    | ---      | ---    | ---   |
| Vase02        | 504/504 | 16628 | 0    | 0        | 338     | 19.13      | 10.60 | 898       | 0.0149    | 0.3810   | 54.5   | 8.32     | 9.36   | 3.03  |
| StoneLantern  | 514/514 | 19763 | 0    | 0        | 192     | 18.60      | 9.50  | 988       | 0.0135    | 0.8784   | 50.5   | 8.19     | 9.46   | 2.81  |
| Rocket        | 176/176 | 6699  | 0    | 0        | 79      | 13.23      | 6.59  | 334       | 0.0160    | 1.3308   | 9.2    | 6.90     | 8.25   | 3.25  |
| Bearing       | 327/327 | 17540 | 0    | 0        | 19      | 11.95      | 4.01  | 564       | 0.0148    | 0.2604   | 55.1   | 4.58     | 4.44   | 2.58  |
| HexNutComplex | 219/219 | 14928 | 0    | 0        | 19      | 9.89       | 0.91  | 542       | 0.0127    | 0.7144   | 21.6   | 3.53     | 2.06   | 2.75  |
| Mushroom      | 452/452 | 13985 | 0    | 0        | 15      | 13.48      | 3.47  | 864       | 0.0117    | 0.8487   | 43.5   | 6.34     | 6.86   | 2.83  |
| Arch          | 189/189 | 14056 | 0    | 0        | 3       | 7.24       | 0.27  | 290       | 0.0077    | 0.2014   | 13.5   | 2.43     | 1.64   | 1.62  |
| box           | 384/384 | 24880 | 0    | 0        | 0       | 2.21       | 0.12  | 216       | 0.0001    | 0.0577   | 13.9   | 0.93     | 0.39   | 0.84  |
| boxcyl        | 386/386 | 17164 | 0    | 0        | 1       | 4.84       | 0.21  | 310       | 0.0014    | 0.1335   | 15.6   | 1.78     | 1.15   | 0.78  |
| blend         | 384/384 | 17147 | 0    | 0        | 1       | 5.24       | 0.25  | 302       | 0.0013    | 0.0966   | 15.4   | 1.74     | 1.09   | 0.78  |

Against M3: faces down on all files but box (up 0.5 %), by up to a third; bent % up on most files, as the meshes
are coarser; irregular points up by up to 70 % (more places where a line ends); distance max worse on StoneLantern
(0.54 -> 0.88), Mushroom (0.65 -> 0.85), Arch (0.13 -> 0.20), better on Vase02 (0.52 -> 0.38).

## Manager rules (of the 2026-12-03 unattended run only, no longer in force)
- The session manages; agents do the work. One writing agent at a time (the files overlap). Read-only reviewers may run
  beside it.
- Every report is checked against the scoreboard and the pictures, looked at by the manager. A claim is not a result.
- Accept: commit locally. Regression or unfinished: send it back. Two failed attempts at one item: record why here and
  move to the next item.
- No questions mid-run. A finished step means starting the next. Never wait for a clock time. Stop when the plan is done.
- Every job has a time estimate and a limit. Near the usage limit: background sleep until it resets.
- No push, no release, no downloads (list wanted downloads below for the morning).
- Never `taskkill` by name; only PIDs this run started. Build only to `target/release`. Run only the tests for the changed
  area. Never commit or send `E:\_NoiserML\opentopo.key`. No PS 5.1 `Set-Content` / `Out-File`.

## Not in scope
QuadWild integration, changes to the Field-aligned method, releases.

## Log
(one line per accepted or abandoned step)
- M1 accepted. The decimate.rs valence limit (box export 348 s -> 9.5 s) was left out: it changes the app's mesh export. Ask the user.
- M2 accepted: ten of ten filled and closed (box, Vase02, HexNutComplex rerun by the manager). Vase02/StoneLantern quality slightly worse; left to M3.
- M4 accepted: "Shape patches" on the Quad Mesh node (`src/quadfield/patches.rs`, also what the scoreboard runs). Vase02
  headless 49.5 s at edge 0.0215 (diagonal/100): 20841 quads, 202 triangles, closed. Cancel within 0.75 s.
  Known limits: the 60 s margin on Vase02 is about 10 s; the default edge 0.1 is coarse for Vase02 (22 % bad); a
  full Run's wireframe re-pairs the reloaded OBJ's triangles; faces reach only an OutMesh wired to the node.
  Of the 14 other library files, at diagonal/100, five fail with a message: WindowTriple01, bla and asdasdasdasd leave
  patches unfilled; altar01 and test have borders through places where the dense mesh pinches (edges on four triangles,
  touching or thin parts; altar01 fails the same at three edge values).

## Unattended session results (TopoChallenge.sdf, base layer, all quads)

Merged: all-quads default, wedge template, guarded smoothing with own-patch projection, straightening (`fill/relax.rs`),
and `Quads::repair` (patches with flipped, folded or crossing faces are filled again in other ways, judged after
smoothing that patch alone). Head: c59505e.

| edge | flipped | crossing pairs | folded | bad % | open/multi/tris |
|---|---|---|---|---|---|
| 0.05 | 16 | 9 | 0 | 3.25 | 0/0/0 |
| 0.1 | 17 | 2 | 0 | 6.28 | 0/0/0 |

Baseline at the start: flipped 80, crossing 384, folded 107, bad 12.4% (edge 0.05). **Not done**: flipped is not 0.
About 6 patches per edge give the same result with every alternative fill; their defects come from border arc counts
(slivers from blend bands, slot pockets 1-2 quads wide, disc groove). Ideas left: arc-count/sliver-aware `solve`,
merging thin patches, a ring patch around slot holes plus a floor strip, welding. Chamfer fidelity (dist_max ~1 quad)
and irregular points (~1100) are open too. Possible metric mismatch: the test measures flips against the chamfered
surface normal, the filler against the chamfer-free one (unconfirmed). Run time at 0.05 is now ~5 minutes.
Failed and dropped: join variants in layout, corner-moving template search, sliver-aware solve weights, lower wedge
solve weight, edge rotation for 3/5 pairs, more smoothing rounds, freeing neighbour points in repair (25+ min runs).
No symmetry option was added; the node was not run headless.

## Fixed borders (branch exp-faithful)
Border points are fixed; smoothing only relaxes inside patches (default). `GEODE_GLOBAL_SMOOTH=1` restores sliding along
real borders, guarded rounds and `repair`; `GEODE_LOOSE_CUTS=1` lets smoothing cross non-real cuts; `GEODE_KEEP_TINY_ARCS=1`
turns off the junction join. Cause of sheared grids in plain rectangles: arcs between junctions a few thousandths apart
still got 2 segments each (counts are 2*m, m >= 1), so a side of "18" was really 16 and the grid lines ran skewed by two
segments. `merge_close_junctions` (patches.rs) joins the ends of arcs under 0.5 * target (never a whole side, never when a
patch would touch itself). `GEODE_DBG_PATCH=1` prints SIDES (per patch side counts) and PSHEAR (per patch corner deviation).
Left: 5 of 72 four-sided WaterBasin patches (0.1) have unequal opposite counts (solve; shared arcs around a ring);
TopoChallenge flips without `repair` (58 vs 16) come from wedge/transition fills (way 3: 35% bad).

## Obstructed six-corner cuts (branch exp-flips, TopoTest02)
Cause of the flips on TopoTest02 (flipped 37/15/18 at edge 0.05/0.08/0.1, all of them in four wedge-filled pieces): a face
with a round hole that breaks through one of its edges is a six-cornered patch whose three diagonals all run through the
hole. The cut (`four_corners`) found its way along the rim, leaving a zero-width sliver of border-hugging quads and a 10 to
24 degree corner; no fill (wedge or plain grid) can untangle that. It was a layout problem, not a count problem.
Rule now: a planned cut whose mesh path runs more than `HUGGING` (10 %) of its middle next to the patch border is
obstructed. A five-corner patch then takes the aimed cut instead (`aimed_best`: from a corner to points of the side across
from it, the one that keeps off the border and has the widest smallest angle at both ends, at least 20 degrees). A
six-corner patch takes an aimed cut to a side (four corners and five), and the five-corner piece is cut once more
(`second_cuts`). That is the one exception to "each cut once", only for six-corner patches with no clear diagonal.
Unobstructed patches are cut exactly as before. TopoTest02: 38 to 40 patches, flipped 0, crossing 0, folded 0 at 0.05, 0.08, 0.1.

## State after the Topo basics session (WaterBasin, TopoTests)

Rules now followed: patches come from the primitives' own faces and axis cuts (polygons now too), independent of edge length
(no chunking, junction merge threshold from mesh size); every arc gets points with consistent spacing and an even side total
(deterministic `solve`); border points are never touched again; each patch is filled alone; only patch interiors are relaxed
(`relax rounds` on the node; old global smooth/repair/straighten behind `GEODE_GLOBAL_SMOOTH`); 5-corner patches are cut from
the corner with the shortest cut to the middle of the opposite side, obstructed 5/6-corner cuts are aimed instead.
Clean at edge 0.08: WaterBasin, TopoTest01, 02, 03, 05. Open edges are 0 on all nine. Still flipped/crossing: TopoTest04 (prism
primitive has no faces), 06, 07, 08 (ragged blend border, wedge slivers), 09 (hex nuts in recesses). TopoChallenge is not
measured since the rules changed. Also in: patch borders in blue in wireframe, symmetry mode (docs/symmetry-mode.md), axis
gizmo, library subfolders. Next: cap-plane split and stretch divisions for primitives (exp-prims, if merged).
## Cap planes and stretch tiles (branch exp-prims)
Two label rules, in `face_and_axis_sides` (patches.rs) and `patch_color` (composer_view.wgsl); change both together. The data
is `Primitive::round` (width of the rounded edges, brush units times group scale), `Primitive::scale`, `half`; the helpers
are `cap_axis`, `cap_offset`, `is_on_cap`, `stretch_of`, `stretch_tiles`, `stretch_tile` in sdf_model.rs.
- **Cap plane.** The cap axis is Y for a cylinder and polygon, Z for a prism, and the long axis for a box that is stretched
  (n >= 2). A point is on the cap when |q[axis]| > half[axis] - offset, offset = max(round / 2, 0.01 * group scale), at most
  half[axis] / 2. The cap is everything beyond that plane (flat face and round edge, by position); the sides end there. The
  cap still takes the axis cuts of the other two axes. Round: cylinder min(rounding, 0.999 * min(hx, hz)), polygon and prism
  `rounding`, box max(vertical_radius, edge_radius), sphere none.
- **Stretch.** n = floor(longest half extent / second longest + 0.5 (+ 1e-3)), at least 1 (at most 32); a polygon's extents
  are (hx, hy, hx). For n >= 2 the long axis is cut into n equal tiles, n + 1 when n is odd so the middle plane stays a cut
  (n = 2: just the middle). A tile is about as long as the shape is wide (twice the half extent the other axes get after
  their middle cut: halving the long axis `2 * n` times instead gave 83 patches on TopoTest02 and 3 crossing pairs at 0.1).
  The tile number sits above the three sign bits of `sides`; a face perpendicular to the long axis is not cut by it.
- Prisms (`Brush::Prism`) are now `PrimitiveKind::Prism` in the patch builder (they were unlabelled): caps along Z, sides
  bottom / slanted left / slanted right, same axis cuts.
## Label precision (branch exp-labels, TopoTests step 1)
Cause of the ragged box/cylinder border on TopoTest08: the right box and the stretched box have their +z faces in one
plane (z = 0.5), so on that face both distances are bit-identical and the owner of their join is an exact tie. The CPU
rule (finite difference 1e-7, plus a "moves the surface by more than 0.005" guard that never engaged there, since a
0.09 blend of equal values moves it by k/4 = 0.0225) decided that tie by rounding: 301 of ~5000 probe points on that face
flipped between the two boxes. The shader's rule (step 1e-4, strict `>`) happened to keep the earlier box.
Rule now, the same in `accumulate_owner` (sdf_model.rs) and `owner_shape` (composer_view.wgsl): step `OWNER_STEP` 1e-4,
and the new side takes over only when the join is more than `OWNER_MARGIN` (1 %) more sensitive to it; a tie keeps the
earlier shape. The 0.005 guard and `GEODE_LAYOUT_TIE` are gone. Tests: `the_owner_constants_are_shared` (reads the WGSL
constants) and `the_patch_view_owner_is_the_patch_builders` (GPU `owner_shape` vs CPU owner at 4000 surface points of a
TopoTest08-like scene: 0 differ; 1 differed before the margin).
Cutting: each side whose ends differ is bisected between the ends' own labels (not the despeckle-voted ones, which made
the bisection run to the 0.02/0.98 clamp); a side that differs only by the vote is cut in the middle. A triangle with
three labels gets its inner point where the three meet on an 8x8 grid over it, else between its cuts.
Known differences left between the preview and the patch builder: chamfers (the builder works on `without_chamfers`
fields, the shader blends with chamfers: TopoTest01, 03, 04, 07 have them), tubes (the builder cuts by segment and bend
side, the shader paints a spline one colour; no TopoTest has one). Mirror and repeat copies now match (exp-repeats:
`shape_label` and `LayerField::shape_copy` port the shader's `shape_local`; see the TopoTests log).
Harness (`C:\Dev\shot\plan\labels_after` vs `base`): TopoTest08 flipped 53/23/11 -> 5/2/2, crossing 625/252/96 -> 62/22/2
(edges 0.05/0.08/0.1); 01, 02, 03, 05 at most as bad (03 crossing 4 -> 0); WaterBasin unchanged (64, bad 0, flipped 0).
Worse: TopoTest07 at 0.08/0.1 (crossing 40/60 -> 97/178) and TopoTest06 at 0.05/0.08, a little. Not the three-label
point (07 is the same without it). The old 0.005 guard kept a thin band beside each hard crease on the earlier shape;
now the border lies on the crease itself (07: hard intersects, chamfers made hard), where the marching-cubes mesh
rounds the crease and vertices project to either face, so that border is scalloped per cell (it was scalloped one
band over before as well). That is a crease problem for step 4, not an owner-rule one.
Despeckle on TopoTest08 after the fix: 210 + 11 vertices voted (199 of 320k left on a label not their own), all single
vertices along true borders (cap plane, axis planes), so the vote now moves borders onto the triangle grid rather than
removing flicker. Off: flipped 1, crossing 6, bad 2.31 vs on: 2, 22, 2.50 (0.08). Dissolve joined 60 two-corner patches
before the fix, 9 after (real seams); off it leaves 116 patches, bad 3.31 vs 103, 2.50.
