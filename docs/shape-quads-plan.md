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
