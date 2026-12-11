# Geode: design notes that still shape the work

Geode builds 3D content from fields: noise, SDF shapes, terrain and meshes are all functions from a point to a value,
evaluated on the GPU and turned into pixels, meshes and maps only at export. This file keeps the decisions and measured
rules that affect future work. History and experiments live in git and in the documents below.

Where to look:
- Agent instructions: [`AGENTS.md`](AGENTS.md).
- Quad meshing: [`docs/shape-quads-plan.md`](docs/shape-quads-plan.md) ("Current state"), [`docs/quad-filler-plan.md`](docs/quad-filler-plan.md)
  (filler, patch layout, symmetry; latest numbers at the top of its Log), [`docs/topotests-plan.md`](docs/topotests-plan.md)
  (harness), [`docs/filler-lessons.md`](docs/filler-lessons.md) (what human solves do).
- Game meshes and the Mesh graph: [`docs/game-mesh-plan.md`](docs/game-mesh-plan.md). Symmetry: [`docs/symmetry-mode.md`](docs/symmetry-mode.md).
- Landscape: [`docs/landscape-plan.md`](docs/landscape-plan.md), [`docs/erosion-modes.md`](docs/erosion-modes.md),
  [`docs/terrain-maps-plan.md`](docs/terrain-maps-plan.md), [`docs/terrain-workflow.md`](docs/terrain-workflow.md),
  [`docs/ml-terrain-results.md`](docs/ml-terrain-results.md) (Learned Terrain; Learned Detail was removed).
- Noise: [`docs/pattern-nodes-plan.md`](docs/pattern-nodes-plan.md). File format: [`docs/geode-format.md`](docs/geode-format.md).
  SDF Modeler files: [`docs/sdf-modeler-notes.md`](docs/sdf-modeler-notes.md).

## Architecture

```
graph (serde model) -> IR (flat op list, versioned) -> WGSL codegen -> GPU: raymarch / slice / export compute
                              \-> .geode file (math-function export) -> samplers in other software
```

- **One evaluator: the GPU.** The graph compiles to one WGSL `field(p)` (and `normal(p)`); the raymarch, the 2D slice and
  every export call it. Parameters live in a uniform buffer, so a slider does not recompile; only a topology change does.
  There is no CPU noise implementation (test vectors come from GPU readback); no headless CPU export.
- **The IR is the file format.** `.geode` is a JSON op list with a version and a written spec per op, including the exact
  hash (pcg3d). A sampler that follows `docs/geode-format.md` reproduces the result and checks itself against the test
  vectors embedded in each file. `tools/geode_reference.py` is an independent implementation of the noise ops.
- **Samplers.** The file stays host-neutral. Where a host or an op cannot do it, fall back to a texture bake (Geode's
  image, VDB and slice-grid exports). The Blender importer was dropped (2026-12-07): it was upkeep and compatibility
  checking against a growing noise library. A reader for another tool should be written when needed, against the spec.
- **Tiling** is a per-node analysis by propagation: a node does not tile if it is inherently non-tiling, its scale or
  lacunarity is not whole, or any input does not tile. Non-tiling nodes are outlined with the reason. One tile is one unit
  of noise space; a noise's scale is whole cells per tile.
- **SDF plus displacement:** `d(p) = base_sdf(p) - amount * noise(p)`. Displacement breaks the Lipschitz bound, so the
  raymarcher scales its step; the step-safety setting is the cheap form. The base shape is a swappable slot outside the
  graph (primitive, or a sampled mesh distance grid); noise lives in object space with its own tile size.
- **Subgraphs** (not built) are to be inlined before codegen, so the shader and `.geode` need no change. Ports are
  addressed as (node, input index).
- **One path samples the field on a grid** (the z-slab compute of texture export); the VDB writer, the mesher and the
  texture export share it. OpenVDB has no mature Rust writer, so Geode has its own minimal one (one float grid).
- The node editor is custom (`src/editor.rs`); no node-graph crate supported the egui version in use.

## Rules from measurements (keep following them)

- **Shader compile time matters as much as run time.** Every call site of `field()` is a full inlined copy of the graph
  (about 0.15 s of driver compile each). New WGSL goes in a gated library, emitted only when a graph needs it, unless every
  graph needs it (`mesh_mask.wgsl`, `patterns.wgsl`, `worley_general.wgsl`). Adding unused code to `noise.wgsl` doubled
  pipeline builds (0.82 s to 1.67 s). Benchmark after touching shaders: `GEODE_BENCH_BUST=1 cargo test --release bench_preview -- --ignored --nocapture`
  (cold build now about 0.6 s, solid 3D about 8 ms).
- **Control flow in the march loop:** an early `return` inside it made the solid view 60% slower; the open-mesh check is a
  flag tested after the loop. Solid and cloud are separate fragment entry points and the pipelines build on parallel threads.
- **Noise inner loops:** no integer `%` per neighbour (wrap the base cell once), no loops over local arrays (they spill),
  hash only what is needed. The default Worley keeps its classic loop; the general one costs 5 to 10%.
- **Keep pcg3d as the hash.** Blender's Jenkins hash cost 2 to 4.6 times the preview speed.
- **Overlay timings depend on GPU clocks:** after a pause the first frames read 3 to 5 times slower than the benchmark.
- **Cloud mode costs about 10 times solid** (128 steps, each with shadow taps, full graph calls).
- **GPU tests take a shared lock** (`gpu()` in `src/gpu_tests.rs`); creating several Vulkan devices in parallel hung the suite.
- **Warnings go below the controls** in the details panel; one above a slider shifted it mid-drag and ended the drag.
- **Every value input has a reset-to-default button** (`row` and `reset` helpers in `main.rs`). Interface icons are
  Material Symbols as white SVGs in `assets/ui_icons` (licences in the folder).

## Per-node cache (decided 2026-11-17, `src/cache.rs`)

Resolution-independent detail is a core feature, so graphs stay procedural. A node can cache: its upstream graph is baked
into one tile of a 3D texture (R32Float, repeat wrap, sampled with a cubic B-spline from 8 trilinear fetches) and
downstream nodes read it. Off by default; float-valued tiling Noise and Math nodes only; resolution Auto (about 4 texels per
finest cell, 16 to 512) or fixed 32 to 1024; at most 8 caches (shader slots); caches do not nest; the panel shows MB.
**Export ignores every cache.** Nodes feeding only caches get a green outline (`Graph::cache_covered`). Without the
FLOAT32_FILTERABLE feature caches sample blocky.

## Mesh pipeline: known limits

(Design and measurements: `docs/game-mesh-plan.md`; files `mesh.rs`, `meshsdf.rs`, `meshexport.rs`, `surface.rs`, `remesh.rs`.)
- Mesh to distance grid uses a BVH and the generalized winding number for the sign; open sheets fall back to angle-weighted
  vertex normals. The preview grid is coarse (256 for open meshes by default); coloured meshes cost 16 bytes per voxel.
- Surface nets rounds sharp edges by about a voxel and leaves a few non-manifold edges (34 in 308k on a real rock). A dual
  contouring mesher is the upgrade if sharp edges matter.
- Overlapping closed parts keep their internal faces in the distance, which can open thin internal cavities under large
  displacement; cleaning the mesh first avoids it.
- Displacement masks (position, normal, occlusion, thickness, curvature, vertex colour) derive from the base distance only,
  never from the displaced field, so a mask cannot feed back on itself. Floating parts are culled by area relative to the
  largest part. Thin open sheets (leaves) do not suit the volume field.
- The remesher follows the exact field and degrades at very large amplitudes. Many tiny UV islands remain on bumpy meshes.

## Crash recovery (`src/backup.rs`)

Each instance has a session folder in `%APPDATA%\Geode\data\sessions\` with a lock file it holds and the last 10 backups
(at most one per second, only while the graph differs from the last saved state). A clean exit deletes the folder; after a
crash the lock is free, and the next start offers the newest crashed backup (Restore or Discard).

## Decisions that still hold

| Topic | Decision |
|---|---|
| Worley | One node: F1, F2, F2-F1, Cell value, Cell edges; Fractal option; jitter and metric settings. |
| Distortion | As Blender's Noise Texture: the input is offset by a noise vector times distortion before the fBm loop. |
| Hash and tiling | pcg3d on the wrapped integer cell; octaves use `seed + octave`. Simplex uses psrdnoise's BCC lattice. Blue noise is a lookup in `assets/bluenoise.bin` (tiles only when the scale is a multiple of 4). |
| 3D export | Slice grid, OpenVDB, raw 32-bit floats; 2D PNG and EXR. |
| Resolution | No hard cap: export runs in z-slabs; the dialog estimates size and warns above about 2 GB. |
| Seed | One global seed; a noise node may override it. |
| Hardware | A wgpu GPU is required; no CPU fallback. |
| Code | Clone and builds in `E:\_Noiser`, source on github.com/simenstroek/Geode (GPL-3.0-or-later). |

## Not built, and where it stands

- Subgraphs (collapse a selection to a node, a prefab library).
- Curve node handles and a drawn curve widget (points and interpolation modes exist).
- Even-cells Voronoi (needs neighbours' points per candidate, about seven times the work; Worley jitter 0.5 to 0.7 is the cheap
  approximation).
- A format spec for blue noise (defined by `noise.wgsl` and `src/bluenoise.rs`); patterns and normal are specified in
  the document but only checked by GPU tests, not by an independent implementation.
- Dual contouring, an environment map, a nicer terrain preview, a live preview of a mesh graph's field.
- Not checked by hand in the running app (tests and screenshots only): unsaved-changes prompts, Ctrl+S, O and N, preferences
  and interface scale, file drops, dropping a wire on a Separate node.
- **Neck cuts for ragged patches (to pick up later; `GEODE_NECK`, `src/quadfield/patches/neck.rs`, off by default).** Idea:
  judge a patch by its border against its area (P²/4πA) instead of its corner count, and cut ragged patches at their
  narrowest neck. On the finished patches the ratio does flag trouble (the top 20% by ratio held 85% of TopoChallenge's bad
  quads, 58% StoneLantern, 48% Boat01; `GEODE_PATCH_SHAPE=file.csv` logs it per patch). But as a replacement for the
  axis-plane split, on 2026-12-11 (bad quads, TopoChallenge / StoneLantern / Boat01): today 1.6 / 1.6 / 10.4%, split off
  2.2 / 1.5 / 9.9%, necks at ratio 2.5 (27 / 71 / 18 cuts) 2.2 / 1.7 / 10.5%, at ratio 3 or 4 no cuts at all: at the cut
  stage the wide ragged patches sit at 2.5 to 3 and everything more ragged is a thin sliver. Open: measure after folding and
  merging rather than before, tell thin from ragged by mean width, and why the axis split helps TopoChallenge but not the
  other two.
