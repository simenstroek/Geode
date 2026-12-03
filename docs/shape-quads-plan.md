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
