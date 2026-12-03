# Quads from shape patches: unattended plan (approved 2026-12-03)

## Goal
An SDF Composer file goes in; a closed, all-quad mesh comes out that follows the shapes' own edges, as a method of the
Quad Mesh node in Noiser.

## Where we are (2026-12-03)
Spike in `src/quadfield/tests.rs` (`patch_layout_of_a_file`) and `src/quadfield/fill.rs`. Checkpoint committed at approval.

| | Vase02 | StoneLantern |
|---|---|---|
| Patches filled | 494 / 504 | 499 / 514 |
| Mean corner error from 90 deg | 18.6 | 19.0 |
| Bad quads (corner < 30 or > 150) | 9.8% | 9.4% |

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

**M4 Into Noiser.** The code leaves the test file; a "Shape patches" method on the Quad Mesh node for SDF input, with a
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
- The box taking over 5 minutes was the QuadWild export's decimation step (NOISER_LAYOUT_DECIMATE), not the fill path:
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

## Manager rules (read again after any compaction)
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
