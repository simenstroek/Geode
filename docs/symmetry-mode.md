# Symmetry mode of the meshing nodes

Branch exp-sym, 2026-12-05. Code: `src/symmetry.rs` (the shared mechanism and its tests), hooks in `src/meshgraph.rs` (Remesh and
Quad Mesh), `src/quadfield.rs` and `src/quadfield/patches.rs` (Field-aligned, Shape patches), `src/sdf_quads.rs` (the panel only).

## Step 1: inventory of everything that makes a mesh

Nodes of the Mesh graph (`NodeKind` in `src/graph.rs`, evaluated in `Runner::value` in `src/meshgraph.rs`):

| Node / mode | Makes a mesh from | Symmetry |
| --- | --- | --- |
| **Remesh**, mesher Adaptive | a field (GPU extraction, then adaptive isotropic remeshing) | done |
| Remesh, Surface nets | a field | done |
| Remesh, Marching tetrahedra | a field | done |
| Remesh, Dual contouring | a field (oversampled, then `decimate`d) | done |
| Remesh, Dual contouring quads | a field | done |
| Remesh on a terrain (Load Mesh with a heightmap or `.landscape`) | chunks cut from one lattice | not sound: the node says so and stops. A terrain is a height field with no cap to cut and no plane it is symmetric about; the chunks are cut from one lattice, so a half has no meaning. |
| **Quad Mesh**, Field-aligned | an `.sdf` file | done |
| Quad Mesh, Patches | an `.sdf` file | not sound, disabled in the panel and refused at run time: this method leaves holes of its own (6 open edges on the whole WaterBasin) and the cut makes more (an open half: 4 open edges and edges on four faces on a box with a cylinder, 124 open edges on the WaterBasin quarter). It only closed on a plain box. |
| Quad Mesh, Shape patches | an `.sdf` file | done |
| Quad Mesh, Shape patches, "show patches only" (the layout preview) | an `.sdf` file | done (the layout is mirrored with its lines) |
| Subdivide | a mesh | disabled in the panel, with a tooltip: it refines a finished mesh, which is symmetric exactly when its input is, and cannot be cut at a plane without knowing it is symmetric. |
| Displace | a mesh and a field | disabled: moves the vertices of a finished mesh by a field that is not known to be symmetric; the symmetry belongs on the Remesh or Quad Mesh before it. |
| Auto UVs | a mesh | disabled: mirrored islands would overlap in the 0 to 1 square, which baked textures cannot use; unwrap after the mirrored mesh. |
| Transfer UVs | two meshes | disabled: copies UVs vertex by vertex, nothing is meshed. |
| Load Mesh, Bake, Out Mesh, Out Image | read or write, no meshing | no setting |

Mesh producers outside the graph (not changed):

- Composer: "Export mesh..." (`composer.rs` `export_mesh` through `sdf_mesh::raw_mesh_from_file`).
- Noise graph tab: "Export displaced mesh" (`meshexport.rs` `Job`, with its own remesh and UV settings), and the CLI `--remesh`
  (`headless.rs`), which runs the same `Job`.
- `decimate.rs`, `surface.rs` (surface nets, dual contouring, marching tetrahedra) are the algorithms under the above, not nodes.

The Composer and Noise tab exports are sound targets for the same mechanism (they mesh a field through `meshexport::Job`, which
is what Remesh uses) but were not done: they sit in the viewer and export code that other work touches, and they need their own
UI. `Remesh::field_cut` is the piece to reuse.

## Step 2: the mechanism

A node setting `symmetry` (`SymmetryParams`, in `Remesh` and `QuadMeshParams`, `serde(default)`, so old graphs load as None):

- `mode`: None, X, Y, Z, XY, XZ, YZ, XYZ. Several axes mesh a quarter or an eighth.
- `offset`: where each mirror plane crosses its axis. Default 0 on every axis: **the origin of the field (Remesh: the world;
  Quad Mesh: the file's own coordinates, after the layer's placement)**. A shape symmetric about another plane sets the offset.
  The panel shows one offset per chosen axis.

Choices that matter:

- **The positive side is kept** (coordinate at or above the plane) and the negative side is its mirror image. A shape that is
  not symmetric is not detected: its positive half is mirrored.
- **Quad Mesh refuses a rotated layer** (the planes are in the file's axes; rotate the shapes inside the assembly instead).
  Position and scale of a layer are handled, also a negative scale.

The steps (all in `symmetry.rs`):

1. **Cut.** Remesh: `Runner::field_cut` wires `max(field, plane - coordinate)` into a copy of the graph and cuts the search box
   of the meshers to the kept side (with a margin of 6% so grids close the cap). The cap sits 0.09% of the shape's size inside
   the kept side for the grid meshers (a cap exactly on a symmetric shape's sample planes made dual contouring fold at some
   sizes); the border is snapped back onto the plane. **Adaptive meshes 10% past the plane instead and the triangles are cut at
   the plane** (`mirror_triangles_clipped`): with a cap, its sharp rim made the adaptive remesher pack tiny triangles along
   every mirror seam (seen in the preview). Quad Mesh: `half_file` gives every layer a copy
   of its assembly with an Intersect box added per plane, whose face is the plane and which hugs the shapes' bounds (a huge box
   would stretch every grid). So the quad methods see the cap as an ordinary face of an ordinary box and mesh it.
2. **Mesh the half**, cap included. Remesh asks for `triangles / 2^planes` times 1.3 per plane (1.5 for Adaptive; the caps or the
   margin are dropped later), so the result lands near `triangles`; it is "about": 0.7 to 1.6 times in the tests.
3. **Take the cap away.** Remesh (not Adaptive), Field-aligned: faces lying in the plane (all points within 0.15 of an edge length,
   facing along it, or slivers) and the faces that touch them, face along the plane and stay within 0.6 edge of it. Shape
   patches: the patches that lie in the plane (most of their faces do), by the patch labels the pipeline already has. A face
   that is left with all its points on the open border is part of the cap too (repeated).
4. **Weld.** The points of the open border are snapped onto the plane. The mirror image of every other point is appended, and
   every face of the half is appended mirrored with **reversed winding**. A point on the plane is its own mirror image: one
   point, not two. Points already on the plane (within 5e-7) are shared too, and, for the meshers that make triangles or plain
   quads (Remesh, Field-aligned; not Shape patches), points that end up in the same place on a plane are merged.
5. **Quad borders.** For Shape patches the border arcs along the plane are the border of the cap patch, so both sides get the
   same points by construction: the borders carried with the mesh (`borders`, for the preview) are filtered and mirrored along
   with it. Field-aligned keeps its quads (the node then stores them, as Shape patches does, so the writer does not pair
   triangles differently on each side).
6. The result is checked (open edges, edges on three or more faces, edges run the same way twice; Remesh and Field-aligned log it). Shape patches fails with a
   message if the mirrored mesh is not closed, as it does for its own failures.

Shape patches meshes the half a hair (0.09% of the shape's size) inside the plane: a cap exactly on a sample plane of its
marching cubes proxy of a symmetric shape comes out degenerate (six times the quads, folds). The border is snapped back.

## What was measured (tests in `symmetry.rs`, `cargo test --release symmetry`)

`tests/shape_quads/boxcyl.sdf` (a box with a cylinder on top, symmetric about X and Z), `box.sdf`, and
`WaterBasin.sdf` from the library (symmetric about X and Z through the origin; the test skips without the G: drive):

- Remesh with Adaptive, Surface nets, Marching tetrahedra, Dual contouring and Dual contouring quads, XZ: open edges 0, edges on
  3+ faces 0, wound twice 0, every point's mirror image in X and Z within 1e-6, no two points within 1e-6 on a plane.
  Also at seven sizes from 700 to 6000 triangles (the grid meshers' grids meet the plane differently at each), with the plane at
  an offset of 0.3 (the file's layer moved 0.3, for Remesh and Quad Mesh), with Y and XYZ on a box, and on WaterBasin
  (Adaptive, Surface nets, Dual contouring). Triangle count: 2.8k to 6.5k for 4000 asked.
- Quad Mesh, Field-aligned, XZ: boxcyl and WaterBasin, same checks, 664 quads of 676 faces on boxcyl through the node and the OBJ
  writer (OBJ to six digits, so the check there is 2e-6).
- Quad Mesh, Shape patches, X and XZ: boxcyl and WaterBasin: closed, symmetric, no point twice on a plane, borders are quad
  edges. Through the node: 468 quads, all quads.
- Quad Mesh, Shape patches and Field-aligned also with an offset plane and with Y and XYZ on a box, and the "show patches only"
  layout with XZ.
- Patches: see the table; it is not offered.
- Old graphs without the field load with None, and None runs the old code path (`Remesh` is untouched when no plane is
  chosen).

Speed, honestly (WaterBasin, 6000 triangles asked, XZ, second run of each so the shader compile is out; the quality report
still compiles the uncut field, so the saving would be a little larger without it):

| Mesher | whole | XZ | triangles whole / XZ |
| --- | --- | --- | --- |
| Adaptive | 3.4 s | 1.9 s | 5902 / 6700 |
| Dual contouring | 8.0 s | 5.1 s | 6000 / 9672 |
| Surface nets | 0.05 s | 0.06 s | 6500 / 7872 |

- Remesh: about 1.8 times faster for Adaptive with XZ, and with more triangles out than the whole run gave (the count is "about").
  Surface nets is too fast to show anything.
- **Shape patches is not faster.** The half with its cap is 386 quads against 374 for the whole boxcyl at edge 0.1 (the cap alone
  is 124), and the mirrored result has 524 (X) or 468 (XZ), about 25 to 40% more than without symmetry, because every cut patch
  rounds its arcs up. What the mode gives there is exact symmetry and closure by construction, not speed. The same goes for the
  proxy and the cutting, which run on the half plus its cap. Field-aligned was not timed.
- Looked at (`--preview`): WaterBasin Shape patches XZ (252 quads meshed, 620 out) and Adaptive XZ read as one symmetric basin;
  the quad mesh shows the plane seams as patch borders.

## Limits worth knowing

- The shape must be symmetric; the node does not check. Choose the plane and the offset.
- A feature thinner than about 0.6 of an edge length lying in the plane (a thin plate centred on it) is taken for the cap.
- A cap that is not flat in the mesh (a Field-aligned corner a long way off the plane) can leave a sliver of cap behind; the
  closing check reports it.
- Shape patches, a fold in the half's own quads along the plane (the filler's flipped quads) can leave two points in one place;
  merging them would put an edge on four faces, so they stay (none showed up in the tests).
- Quad Mesh with a rotated layer, and the terrain Remesh, are refused with a message.
