# Field-aligned quads: overnight plan

Status: **finished** (see the morning report at the end); the method is the Quad Mesh node's default. The run rules below
applied to that night only. Current quad work is Shape patches: `docs/shape-quads-plan.md`. Rules of the run: commit only,
no push, no release. Reference clone (read only, never
built or run): `<session scratchpad>/ref/instant-meshes`.

## How the night is run (read this first, also after a context compaction)

The main session is a **manager**, running unattended. It does not write the code: it starts agents, compares what they
report with this plan (and checks it: diff, test output, pictures), and sends unfinished work back to them until the
plan is complete. It asks the user nothing and does not stop after one milestone: finishing a milestone means starting
the next one. There is no stop time to wait for: when the whole plan is done (or every remaining item is recorded as
failed with numbers), write the morning report and end. Never set a timer that waits for a clock time. While an agent
runs, a background timer is only a watchdog against a hung agent. One code-writing agent at a time.

## Goal

A second method in the Quad Mesh node: port the core of Instant Meshes (Jakob et al. 2015) to Rust, in-process, and
guide its direction field with the primitives and intersection curves of the SDF file. Input stays an SDF file and an
edge length; output stays a mesh that OutMesh writes with `quads: true`. The existing patch mesher stays as it is.

Done means: Vase02 and the other test shapes give a closed, manifold, mostly-quad mesh at the asked edge length, with
loops that visibly follow the primitives, selectable in the app, and before/after pictures waiting in the morning.

Out of scope: QuadriFlow's integer/flip stage, hex output, boundaries and creases of open input meshes, GUI features
beyond the node panel, changes to the patch mesher.

## What a field method changes

The whole surface is meshed densely first, so shapes the patch mesher cannot cover (repeats, mirrors, prisms) are no
longer holes; they only go unguided. The cost: loops follow the primitives approximately, with some irregular vertices.

## Design

New module `src/quadfield.rs` (split into `quadfield/{hierarchy,field,extract,guide}.rs` if it passes ~1500 lines).

1. **Input mesh**: `sdf_mesh::raw_mesh_from_file`-style surface nets, cell about edge/3 (resolution capped to keep
   memory sane; report when the cap bites), normals from the SDF gradient. Per layer if layers are meshed separately,
   else the union in file coordinates. If surface-nets slivers disturb the field, try the evening-out in `remesh.rs`.
2. **Hierarchy**: vertex areas, greedy pairing by normal similarity and area ratio, graph colouring.
3. **Orientation field** (4-way, extrinsic), coarse to fine, with weighted constraints.
4. **Position field** (extrinsic, 4-way), coarse to fine.
5. **Extraction**: edge collapse by position offsets, cleanup of thin triangles and diagonals, face tracing, hole
   filling. Pure-quad mode subdivides once, so it solves at **2x** the user's edge; quad-dominant solves at 1x. The
   edge the user sets is the edge they get (measured, not assumed).
6. **Snap** output vertices onto the exact SDF with the projection `sdf_quads` already has, orient faces by the field.
7. **Guides** (`guide.rs`), per dense vertex, in file coordinates (layer rotation applied to directions):
   - Owner: the primitive whose own `node_distance` is closest to zero. Weight fades out across its blend width, so
     blends are left free.
   - Box: the axes of the nearest face. Cylinder: its axis. Tube: the curve tangent. Sphere: around its pole axis,
     weight zero near the poles. Sign and quarter turns do not matter (4-way field).
   - Intersection curves: where two primitive surfaces are both within about an edge of the total surface, direction
     `normalize(cross(grad_a, grad_b))` at high weight.
   - Orientation constraints only. Position constraints (pin a loop onto the curve) are milestone 5.

Determinism: seeded RNG, colour-by-colour Gauss-Seidel where each vertex writes only itself (rayon), no hash-order
dependence. Same input, same mesh. Cancel (`stop()`/`CANCEL`) and progress as the current mesher does them.

## Licence

Instant Meshes is BSD-3-Clause style plus a clause granting its authors rights to enhancements one publishes or sends
them. The port keeps their copyright notice in the file header and in a new `THIRD-PARTY.md`.

## Test set and gates

Shapes: `examples/SDFs` Rook, Mug, Pawn, Vase (edge 0.15 and 0.075); library Vase02 (0.04, 0.03, 0.02), StoneLantern,
Cube, Sphere, Bearing, HexNutComplex. Library files are read only; output goes to the scratchpad.

One ignored test prints, per shape: faces, share of quads, irregular vertices (valence not 4), open edges,
non-manifold edges, inconsistent edges, max and mean |sdf| at vertices and face middles (in edges), mean edge length
against the asked one, alignment (mean angle between edges and the guide, modulo 90 degrees), seconds.

Gates: 0 open and 0 non-manifold edges; mean edge within 20% of asked; alignment clearly better guided than unguided;
at least 90% quads in quad-dominant mode; Vase02 at 0.02 under 60 s.

## Milestones

| # | Work | Passes when | Time box |
|---|------|-------------|----------|
| 0 | Read the Instant Meshes source properly (the parts so far only summarised: the optimiser schedule, `extract.h` defaults, constants) | notes in this file | 45 min |
| 1 | Hierarchy and orientation field; unit tests on plane, cylinder, sphere; picture of the field | smooth field, few singularities | 1.5 h |
| 2 | Position field and extraction, unguided | quad meshes of sphere, cube, Vase | 2.5 h |
| 3 | Guides, metrics test, tuning of weights | alignment gate | 2 h |
| 4 | Node integration: `method` on `QuadMeshParams` (serde default, old graphs load), panel, agent_cli doc, cache key, progress, cancel, in-app screenshot | runs in the app | 1 h |
| 5 | If time: position pins on intersection curves, then cleanup of odd faces, then speed | metrics improve, else reverted | rest |

Make `field` the default method only if it beats the patch mesher on the gates for Vase02; otherwise patches stay the
default and the choice is left to the user.

## Decisions made in advance

- A gate fails after its time box: record it with numbers in this file, keep the best version, move on.
- Too many odd faces after extraction: targeted edge collapse and flip cleanup. No QuadriFlow integer stage.
- Instant Meshes looks wrong somewhere (e.g. position constraint propagation uses `cq - v`, a direction minus a
  point): fix it, and note it.
- Quad-dominant or pure quad: support both; default whichever scores better on irregular vertices and alignment.
- Nothing destructive, no driver or system changes, no new crates unless one saves real work (note it).
- The C++ original is not built or run.

## Working rules

Run only the tests of the changed area. Build only into `target/release`; if `geode.exe` is in use, use `cargo check`
and `cargo test`, and never kill it by name. No PowerShell `Set-Content`. Commit at each milestone (attribution line
as given). Update this file before any pause. Check usage regularly; near 85-90% of the window, commit and sleep in
the background until it resets. Advisor before each milestone's design choices and before calling it done. A picture
per milestone, sent to the user. Long runs get an estimate and a timer.

## Source notes (milestone 0)

Defaults (main.cpp, batch.cpp): extrinsic, rosy 4, posy 4, pure quad unless `--dominant`, 2 smoothing and reprojection
steps, no crease angle, non-deterministic. Input is subdivided until its edges are under half the output edge. Uniform
adjacency weights (1), summed when links merge on coarser levels.

- Hierarchy (`hierarchy.cpp`): directed links sorted **descending** by `dot(n_i, n_k) * larger/smaller area`, greedy
  pairs, coarse vertex area weighted; up to MAX_DEPTH 25 levels or one vertex. Greedy colouring in a random order.
  Q random tangent and O random (within one scale) on every level.
- Schedule (`field.cpp`, `Optimizer::run`): all of Q, then all of O. Coarsest to finest, 6 iterations per level, each a
  colour-by-colour sweep; after the sixth the result is copied to the next finer level (Q projected onto the tangent
  plane, O onto the tangent plane through the vertex). The "frozen" integer variables only matter for the GUI.
- Orientation smoothing: running weighted average over neighbours with the total starting at 0 (the first neighbour
  replaces the old value); the constraint is blended in with its weight after the neighbours.
- Position smoothing: same running average of the compatible lattice points (found around `middle_point`, epsilon
  1e-4), projected on the tangent plane, then rounded to the lattice point nearest the vertex.
- Constraints: propagated pairwise, weights clamped to 1. The position part has `co -= n.dot(cq - v) * n` (should be
  `co - v`). Position constraints are not ported yet (milestone 5), so the bug does not arise.
- Extraction (`extract.h`/`.cpp`): `extract_graph(remove_spurious_vertices, remove_unnecessary_edges, snap_vertices =
  true)`, `extract_faces(fill_holes = true, pure_quad = true, smooth_iterations = 2)`. Links with a lattice difference
  over 1 or diagonal are ignored; difference 0 collapses, in ascending error order, unless the two clusters are already
  joined by an edge. Spurious cut: collapses <= average / 10. Vertex position weight `exp(-9 |o - v|^2 / scale^2)`.
  Thin-triangle threshold 0.3 * scale. Every edge with two triangles on it (a diagonal) is removed, squarest first.
  Faces are walked by size (the code passes the unswapped loop variable: 3, 4, ... 8); a traced triangle becomes three
  degenerate quads; holes of 7 or more corners are left open.
- `ext/dset` is an empty submodule in the clone; the collapse is ported as a sequential union-find.

Where the port differs: quads are traced first; loops through a vertex twice are split; holes of any size are filled
(cut into quads, then the usual pure-quad split); quad-dominant keeps triangles and cuts pentagons instead of centroid
fans; propagated constraint weights are the mean of the pair; the coarse levels' Q is the finer Q averaged before the
position solve; reprojection is onto the SDF instead of a BVH.

## Progress log


- M0 done: source notes above.
- M1 done: hierarchy, colouring, orientation field with constraints in `src/quadfield.rs`. Unit tests: plane 0
  singularities, cylinder at most 4, sphere index sum 8 over at most 16 faces, constrained plane within 1 degree.
- M2 done: position field, extraction, pure-quad option, SDF snapping, `quadfield::mesh_file` (arguments of
  `sdf_quads::mesh_file` plus `pure`; returns triangles for OutMesh to pair). Spike test
  `cargo test --release field_spike_a_file -- --ignored --nocapture` (GEODE_SDF, GEODE_QUAD_EDGE, GEODE_QUAD_PURE,
  GEODE_QUAD_OUT, GEODE_QUAD_PNG). Measured after OutMesh pairing; all rows 0 open, 0 non-manifold, 0 inconsistent.

  | shape, edge | mode | faces | quads | irregular | mean edge / asked | sag max / mean (edges) | s |
  |---|---|---|---|---|---|---|---|
  | Sphere 0.04 | dominant / pure | 2028 / 2038 | 96.1 / 99.8% | 5.9 / 3.4% | 0.99 / 0.98 | 0.03 / 0.02 | 0.1 |
  | Cube 0.04 | dominant / pure | 5414 / 5328 | 100 / 100% | 0.2 / 0.2% | 1.00 / 1.01 | 0.38 / 0.014 | 0.2 |
  | Vase 0.04 | dominant / pure | 18166 / 18178 | 97.7 / 99.8% | 3.6 / 2.5% | 1.00 / 0.99 | 0.43 / 0.012 | 2.4 |
  | Vase 0.15 | dominant / pure | 1329 / 1291 | 93.4 / 98.3% | 9.9 / 7.9% | 0.98 / 0.98 | 0.67 / 0.048 | 0.1 |
  | Vase02 0.04 | dominant / pure | 3308 / 3398 | 91.1 / 95.5% | 14.1 / 11.5% | 0.99 / 0.97 | 0.59 / 0.057 | 0.4 |
  | Vase02 0.02 | dominant / pure | 13391 / 13296 | 95.6 / 98.2% | 7.5 / 6.1% | 0.99 / 0.98 | 0.61 / 0.038 | 2.5 |

  Known: creases are rounded or cut (no position pins yet, M5); pure mode is not 100% quads after OutMesh, since it
  keeps a bent quad as two triangles; layers are meshed separately, so overlapping layers interpenetrate.
- Rest of the set (unguided, after M2). Rook, Mug, Pawn, Vase at 0.075: closed manifold, 95 to 98% quads dominant, mean
  edge 0.99 to 1.00. At 0.15 also closed, Mug has 25 (dominant) / 55 (pure) faces turned in, none at 0.075. HexNutComplex
  0.04 to 0.15 closed (0.15 pure: edge 0.80 of asked, 83% quads). Bearing: closed at 0.04 and 0.075 (0.075 pure: 73%
  quads, 81 turned in, thin parts); **fails at 0.15 dominant with 1 non-manifold edge** (62% quads, edge far too long for
  the part). StoneLantern 0.15: closed, but |sdf| max 4.4 edges and 142 turned in, probably because its three layers
  overlap and are meshed separately (not checked further). Vase02 0.04: 8 / 23 turned in.
  `field_picture_of_a_file` draws the orientation field (M1): Vase02, 100 singular dense triangles of the 200-sample mesh.
- Gate fixes after M2. StoneLantern: not a frame mix (each layer alone reads |sdf| 0.000, 0 turned, 0 defects); the
  overlapping layers left buried surfaces. `quadfield::mesh_file` now meshes **one union of the visible layers in file
  coordinates** (design item 1; the patch mesher still meshes per layer): 0.15 dominant / pure now |sdf| 0.000, turned
  0 / 8 (was 142 / 169). Bearing 0.15 non-manifold edge: a doublet (two quads around a valence-2 vertex) whose diagonals
  coincide; doublets are merged and a quad with both diagonals taken is fanned: 0 / 0. Mug 0.15 turned: reprojection to
  the opposite side of a thin wall is now rejected: 25/55 -> 26/28; the rest is edge longer than the wall (0 at 0.075).
  Vase02 0.04 turned went 8/23 -> 2/13.
- M3 done: `src/quadfield/guide.rs` (owner by `node_distance`, box / cylinder / sphere / tube directions, intersection
  tangents where two shapes are within 0.7 edge; weights 0.02 surface, 0.2 curve; sphere caps free), `mesh_file` takes
  `guided`. Metric in the spike: weighted mean angle modulo 90 to the guide over edges with strength >= 0.5 (random
  22.5), and the same on intersection curves. It is measured against the guide that drives, and it sees no shape the
  guide does not cover (prisms, polygons, linear repeats, emboss/deboss: HexNutComplex has 0% coverage, gate not
  judgeable there). Quad-dominant, unguided -> guided: alignment (degrees) / on curves / irregular vertices %:

  | shape, edge | alignment | curves | irregular |
  |---|---|---|---|
  | RotBox 0.15 (scratchpad) | 1.05 -> 0.57 | - | 1.1 -> 0.6 |
  | BoxCyl 0.15 (scratchpad) | 2.46 -> 2.21 | 9.98 -> 9.79 | 3.6 -> 3.1 |
  | Cube 0.04 | 0.28 -> 0.32 | - | 0.2 -> 0.2 |
  | Rook 0.15 | 6.45 -> 6.21 | 6.07 -> 5.91 | 10.4 -> 10.4 |
  | Rook 0.075 | 5.38 -> 4.27 | 4.92 -> 4.36 | 4.9 -> 5.4 |
  | HexNutComplex 0.075 | no guide | - | 11.7 -> 11.7 |
  | StoneLantern 0.15 | 11.67 -> 8.92 | 11.64 -> 8.36 | 15.2 -> 15.6 |
  | Mug 0.075 | 4.28 -> 3.32 | 6.00 -> 5.22 | 3.1 -> 3.5 |
  | Pawn 0.075 | 6.64 -> 5.61 | 8.71 -> 8.16 | 6.9 -> 7.6 |
  | Vase 0.075 | 9.94 -> 3.64 | 3.98 -> 2.66 | 5.8 -> 6.0 |
  | Vase02 0.04 | 9.38 -> 8.05 | 13.10 -> 9.31 | 13.9 -> 14.3 |
  | Vase02 0.02 | 7.31 -> 5.83 | 10.11 -> 7.22 | 7.4 -> 7.3 |
  | Sphere 0.04 | 25.35 -> 6.91 | - | 5.9 -> 6.2 |
  | Bearing 0.04 | 7.98 -> 7.44 | 12.21 -> 11.23 | 10.8 -> 11.3 |

  Guided, all closed manifold, at least 90% quads (dominant), Vase02 0.02 in 2.7 s; turned faces: StoneLantern 4,
  Vase02 3 / 2 (0.04 / 0.02), others 0. Gate: clearly better on Sphere, Vase, StoneLantern, Vase02 curves; small on
  Rook, Mug, Pawn, Bearing; boxes were already aligned unguided. Pictures: the difference is modest; Vase02's belly
  pockets are not visibly cleaner and Rook gets small triangle clusters at its window corners.
  Pure mode guided has fewer irregular vertices on most shapes (Vase02 0.02 5.9 vs 7.3) but aligns somewhat worse
  (7.10 vs 5.83) and turns a few more faces: default left for M4.
- M3 verdict: alignment gate **partly met**. Where unguided was expected to be off: StoneLantern clearly better, Rook
  modest (0.075) or flat (0.15); Cube, RotBox, BoxCyl were already aligned unguided (the extrinsic field follows box
  creases); HexNutComplex has no reading, but its unguided picture shows loops already following the hex sides. The
  Sphere number only shows the field follows the chosen pole axis. Share of edges the metric covers (strength >= 0.5):
  RotBox 94, BoxCyl 93, Cube 100, Rook 95-97, StoneLantern 76, Mug 98, Pawn 93, Vase 83, Vase02 48-49, Sphere 76,
  Bearing 34%. Putting loops on rims (Vase02 pockets) needs position pins (M5); direction constraints cannot.
  Bearing at 0.15 still fails the quad gate (62 / 40% quads, 46 / 65 turned): edge longer than the part's features.
- M4 done: `method` (FieldAligned, the default, or Patches) and `pure` (default false) on `QuadMeshParams`. **Old graphs and
  `examples/Specs/Quad-vase.spec.json` have no `method`, so they now mesh field-aligned.** Dominant is the default: the
  recorded numbers split (pure has fewer irregular vertices and more quads; dominant aligns better, e.g. Vase02 0.02 5.8
  against 7.1 degrees, and turns fewer faces in, which the viewer paints red). Panel and agent_cli describe both. The
  cache key already hashes the whole node as JSON. Progress per stage, level and grid slice; Stop returns within 30 ms in
  the solves and extraction and 160 ms while sampling the grid (ignored test `cancel_stops_at_every_stage`, Vase02 0.02).
  Limits: 250 000 expected quads; where the 500-sample grid leaves under 2 cells per solved edge it is now an error naming
  the shortest edge (Vase02 0.005 dominant had 30% irregular vertices and 455 turned faces; shortest is 0.0075, pure
  0.0037); an edge so long that no face is left says so. In the app, Vase02 0.02: field-aligned 13406 faces, 95.5% quads,
  0 open / 0 non-manifold / 0 inconsistent edges, 2.8 s, no red; patches 13569 faces, 89.1%, 679 / 123 / 418, 15.3 s.
- M5 (a) pins: **tried, left out.** Crease lines (found on the distance itself, `quadfield/crease.rs`) as position and
  orientation constraints, first child's line on coarse levels (the reference averages them and projects with `cq - v`).
  Vase02 0.02, snap alone / snap with pins: irregular 7.6 / 8.7%, mean sag 0.017 / 0.023 edges, alignment 5.6 / 6.2,
  9.4 s against 3.2 s; a narrower, weaker pin (reach 0.25, weight 0.3) 8.5% / 0.023 / 6.1. Corners on the top rim were
  no better. Pictures looked slightly smoother on the far top lip with full pins. The version with pins is only in the
  night's scratchpad (m5/quadfield-with-pins.rs), not in git.
- M5 (a) kept instead: **output corners next to a crease are put onto it** and evened along it. Vase02 0.02 dominant,
  before -> after: face-middle sag max 0.46 -> 0.24 edges, mean 0.027 -> 0.017, angle on curves 7.22 -> 6.56 (6.64 after the follow-up below).
- M5 (b): folded faces are eased (corners to the middle of their neighbours, 3 rounds). Turned faces, dominant: Vase02
  0.02 2 -> 0, 0.04 3 -> 4, StoneLantern 4 -> 1; pure: Rook 0.15 6 -> 0, StoneLantern 5 -> 2. Triangle clusters are
  **not** cleaned: 13381 extracted faces on Vase02 0.02 leave OutMesh with 678 triangles, of which about 126 are bent
  quads it will not re-pair; the rest are the field's own triangles.
- M5 (c): dense-grid blocks far from the surface are not sampled. Byte-identical meshes on every library and example
  file under the quad limit (edge 0.06) and the test set. Vase02: 0.02 3.3 -> 1.9 s, 0.01 14.8 -> 7.1 s.

- M5 follow-up. Snapping alone had cost quads (StoneLantern 0.15 dominant 90.5 -> 89.6%, under the gate; Vase02 irregular
  up 0.3 to 0.5 points): a corner now stays off its crease where the move would make OutMesh split a quad (90.0%).
  Easing had made Bearing 0.15 worse (turned 30 -> 63): it is now kept only when fewer faces are turned afterwards.
- M5 (b), tried and reverted: a triangle, quad, triangle row merged into two quads. Dominant gained at most 0.5 points of
  quads, with more turned faces (Vase02 0.02 0 -> 3, StoneLantern 1 -> 4); pure got worse (Vase 0.075 turned 0 -> 13).

- Review follow-up: **squashed faces** are now measured (a corner within 0.2 edge of a side it is not on, or under 0.2
  edge squared of area; the spike prints `collapsed`). Snapping had added some (pure Vase02 0.02: 45 without, 81 with;
  Bearing 0.04 dominant 25 / 34). The mesh is now finished twice, without and with creases, and a corner goes back
  wherever the creases leave a face squashed, turned or split (`keep_shapes`). Without snapping -> now, dominant: Vase02
  0.02 132 -> 115, 0.04 54 -> 39, StoneLantern 59 -> 53, Bearing 25 -> 19, Rook 0.075 38 -> 37; every dominant row is at
  or below. Pure: every row at or below except Rook 0.075 16 -> 17 and HexNutComplex 8 -> 9 (one small, well-shaped
  triangle each). Many squashed faces exist without snapping and are not addressed. Vase02 0.02 takes 2.3 s (was 2.0).
- Review follow-up: the dark line round Vase02's belly is **not** a lost step. In a cross-section against the SDF both
  edges of the ledge have their own loop on the true crease (149 / 151 corners, riser 0.64 to 0.71 edge wide); without
  snapping the outer crease has no corner at all and the ledge is chamfered. The riser faces down and the picture camera
  sees it almost edge-on. The OBJ's vertex normals are averaged across such hard edges, so smooth shading there will
  look soft or banded; that is not changed.

- Last round. **Why Vase02 has a guide on under half its surface:** the whole neck and top lip, and much of the
  shoulder, belong to the main cylinder and sphere but lie 1 to 4 edges off them (moved there by deboss, emboss and
  rounding), so the distance fade switches the guide off (faces: 37% none, 15% weak). Nothing is complicated or wrongly
  owned. Tried: keep the guide (strength 0.7) where the surface still runs the shape's way (box face parallel within 14
  degrees, or normal square to the turn round a cylinder or sphere). **Reverted: it fails the gate.** Old -> tried,
  dominant, cover / irregular / turned: Vase02 0.02 48 -> 83%, 7.2 -> 7.3, 0 -> 0; Vase02 0.04 50 -> 84%, 13.9 -> 15.4,
  3 -> 3; StoneLantern 76 -> 85%, 15.5 -> 15.9, 0 -> 0; Pawn 93 -> 96%, 7.6 -> 8.7; BoxCyl 3.1 -> 4.4. Weaker and
  narrower versions did not get StoneLantern below 16.3%. It is in `docs/quadfield-held-guides.patch` (`git apply`),
  because it does fix the far lip (below).
- **Top lip measured** (mean (worst) distance from the true crease, sampled each degree, to the nearest mesh edge, in
  edges of 0.02; near side is the picture camera's):

  | rim | side | before M5 | committed | with the patch |
  |---|---|---|---|---|
  | outer top | near | 0.27 (0.62) | 0.06 (0.48) | 0.08 (0.55) |
  | outer top | far | 0.28 (0.72) | 0.14 (0.73) | 0.05 (0.37) |
  | inner top | near | 0.25 (0.52) | 0.04 (0.50) | 0.03 (0.38) |
  | inner top | far | 0.22 (0.36) | 0.02 (0.18) | 0.01 (0.17) |
  | ledge below | near | 0.22 (0.37) | 0.08 (0.18) | 0.07 (0.10) |
  | ledge below | far | 0.20 (0.39) | 0.08 (0.18) | 0.09 (0.22) |

  Committed, the outer rim is still uneven round the axis: 30-degree sectors range from 0.005 to 0.31 (worst between
  60 and 90 degrees); with the patch 0.006 to 0.22.
- Panel seen in the app for both methods (`--select 0`): text and settings render, "quads only" greyed for Patches.
- Crease-aware OBJ normals: not done. `PolyMesh::write_obj` is shared with every quad output and writes one normal per
  vertex; per-corner normals would change Remesh exports too.

## Morning report

**Works.** The Quad Mesh node has `method` (Field-aligned, default; Patches) and "quads only". Vase02 0.02 in the app:
field-aligned 0 open / non-manifold / inconsistent edges, 95.6% quads, 2.3 s, no red; patches 679 / 123 / 418, 89.1%,
15 s, red bands. All test shapes are closed and manifold in both modes, mean edge 0.96 to 1.01 of asked, at least 90.0%
quads dominant on the test table (StoneLantern 0.15, 90.5%; Bearing 0.15 fails, below). Progress, Stop (under 0.2 s) and limit messages work.

Final numbers, dominant, guided (quads %, irregular %, turned, alignment degrees, on curves, sag max / mean in edges, s):

| shape, edge | quads | irr | turned | align | curves | sag | s |
|---|---|---|---|---|---|---|---|
| Vase02 0.02 | 95.5 | 7.2 | 0 | 5.66 | 6.69 | 0.25 / 0.018 | 2.3 |
| Vase02 0.04 | 91.2 | 13.9 | 3 | 7.76 | 8.56 | 0.39 / 0.040 | 0.6 |
| Vase 0.075 | 96.5 | 6.0 | 0 | 3.61 | 2.57 | 0.28 / 0.019 | 0.6 |
| Rook 0.075 | 96.8 | 5.4 | 0 | 4.10 | 3.70 | 0.40 / 0.024 | 0.4 |
| Mug 0.075 | 98.0 | 3.5 | 0 | 3.22 | 3.99 | 0.34 / 0.023 | 0.3 |
| Cube 0.04 | 99.9 | 0.2 | 0 | 0.32 | - | 0.43 / 0.014 | 0.2 |
| StoneLantern 0.15 | 90.5 | 15.5 | 0 | 8.94 | 8.39 | 0.39 / 0.044 | 0.8 |
| Bearing 0.04 | 93.4 | 11.5 | 0 | 6.96 | 10.91 | 0.35 / 0.036 | 0.2 |

**Fails or is weak.**
- **To decide: `docs/quadfield-held-guides.patch`** makes Vase02's far lip visibly smooth but costs up to 1.5 points of
  irregular vertices on other rows, so the gate kept it out.
- **Vase02's top lip is still scalloped at the back, and window rims are still uneven.** Better than before, not solved.
  Snapping only moves corners that are already near the crease; where the loop drifts half an edge off, it stays off.
  The lip also has creases about one edge apart (y 0.934 and 0.943 at edge 0.02). Even at 0.01 the far outer rim is
  slightly wavy. A real fix needs a loop that is forced along the rim through extraction, which the position pins did
  not achieve. The held-guide patch comes closest; lip numbers above.
- Loop alignment gate: still only partly met (M3).
- Triangle clusters at window corners remain.
- Bearing at 0.15 (edge longer than its features) still fails: dominant 60.7% quads, 31 turned; pure 38.0%, 71 (before
  M5: 60.7%, 30 and 36.4%, 73). Closed and manifold.
- Edges under 0.4% of the shape's longest side are refused in dominant mode (500-sample grid).
- The block skip assumes the field changes at most twice as fast as a true distance.
- OBJ vertex normals are averaged across hard edges.
