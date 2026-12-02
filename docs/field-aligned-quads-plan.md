# Field-aligned quads: overnight plan

Status: **approved 2026-12-03, in progress.** Commit only, no push, no release. Reference clone (read only, never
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

Run only the tests of the changed area. Build only into `target/release`; if `noiser.exe` is in use, use `cargo check`
and `cargo test`, and never kill it by name. No PowerShell `Set-Content`. Commit at each milestone (attribution line
as given). Update this file before any pause. Check usage regularly; near 85-90% of the window, commit and sleep in
the background until it resets. Advisor before each milestone's design choices and before calling it done. A picture
per milestone, sent to the user. Long runs get an estimate and a timer.

## Progress log

