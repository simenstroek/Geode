# Geode for agents

Geode is a toolkit for making 3D content from signed distance fields: SDF shapes (Composer), noise graphs, terrains
(Landscape), and mesh graphs that combine them and write Nanite-ready meshes and texture maps. Everything is a file, and
everything below works without opening the app.

This guide holds what is true for Geode and for modelling any subject. **Subject workflows** (architecture, geology, ...) live in
`workflows/`, listed in `workflows/README.md` (or the MCP tool `geode_workflows`). When the task matches one, offer it to the user
and use it only if they accept; a workflow adds to this guide and never overrides it.

## The loop

1. **Find out what exists:** `geode --schema` prints every node kind (settings with defaults, input/output counts, what it does),
   the enum values, and the file formats, as JSON. Read it instead of guessing setting names.
2. **Write a graph as a spec**, a short name-based JSON, and build it:
   `geode --build spec.json out.meshgraph` (or `.noisegraph`). Settings you leave out keep their defaults; unknown kinds, unknown
   settings, bad ports and mismatched pin types are rejected with a message naming the problem. The result is validated.
3. **Check it:** `geode --validate FILE` (`.noisegraph`, `.meshgraph`, `.sdf`, `.landscape`): unconnected required inputs, missing
   files, cycles, a missing output node. Exit code 1 on errors.
4. **Run it:** `geode --headless --mesh-graph FILE.meshgraph` writes the meshes and images (log next to the file as `FILE.log`).
   A `.noisegraph` is run in batches with `--headless GRAPH --batch-out DIR --batch-file MESH` (see `--help` text on error).
5. **Look at the result:** `geode --preview FILE OUT.png [--size N] [--up y]` renders a `.noisegraph` (a slice, stretched black to
   white; the printed note gives the real value range), a `.sdf` (front, side, top and a 3/4 iso view, sphere-traced, with an axis
   gizmo and a scale bar; `--color` shows the shapes' colours instead of grey; `--view iso,front` picks panels, `--highlight NAME` tints one shape or group orange, in any layer; on a `.sdf` or `.meshgraph`, `--focus x,y,z --zoom Z` closes in on a point), a
   `.meshgraph` (its field ray marched as the Mesh graph tab's field view draws it, in seconds and before any meshing: `--node NAME`
   draws another field node, `--tint NODE[:PORT]` colours the surface by a node's value, blue 0, green 0.5, red 1, black below 0, magenta
   above 1, and prints its range on the surface; a colour node (a vector, e.g. `LoadSdf:1`) is drawn as RGB, and `--tint r,g,b` takes
   three scalar nodes as red, green and blue; the up axis comes from the graph's `LoadSdf` (`z_up`), `--up` overrides) or a mesh (`.obj`, `.ply`, `.glb`: front, side, top; `--texture MAP.png` draws a baked
   colour map on it through its UVs). Then read the PNG. Do this after every step that changes geometry; the numbers lie, the picture
   does not.
   **Work in the previews, mesh last.** Shape in the `.sdf` preview, then displacement, masks and textures in the `.meshgraph`
   preview (`--tint` every mask and texture term: a range of 0 to 0 or -1 to 0 is a mistake you would otherwise find after a
   ten-minute bake). Run Remesh, Auto UVs and Bake once the look is settled.
6. **Read an existing graph:** `geode --describe FILE` prints it as the same spec format (nodes named kind+id), so you can edit it
   and `--build` it back.

The spec: `{"nodes": {"name": <node>}, "edges": [["from", "to", input_port], ["from", "to", input_port, output_port]]}`. A node is
`"Separate"` or `{"Noise": {"scale": 4.0}}`. Examples that build and run are in `examples/Specs/` (a test builds them all).
Relative file paths in nodes are relative to the folder of the graph file you build into, so build into the folder the paths
expect (examples/Specs builds beside `../SDFs` and `../Noises`).

## Making a shape: `.sdf` from a spec

`geode --schema` has a `sdf` section (brushes, modes, every parameter with its default, presets, conventions). The `.sdf` format is
SDF Modeler's (files from it load and draw as before); the spec is sugar that expands to ordinary shape, group and spline nodes. The
**lathe** brush is Geode's own: SDF Modeler cannot open a file that uses one.
`geode --build shapes.json out.sdf`, `geode --describe out.sdf` (back to a spec), `geode --validate out.sdf` (bounds, shapes buried
inside others, pieces that float apart), `geode --measure a.sdf b.sdf` (a line of JSON per file: bounds, and per layer `volume`, `area`,
`net_volume` and `center`; the last two leave out the space a smaller layer also fills; within a few percent. `symmetry`, per file and
per layer, is the `mode` to give Remesh or Quad Mesh with offset 0; it looks at the shape, not the colours. `roll` is
how it does as a wheel: the best `axis`, the axle's `center`, `radius`, and `smoothness`, 1 for a circle and 0.71 for a square).

    {"shapes": [
      {"name": "body", "brush": "sphere", "at": [0, 1, 0], "size": [2, 1, 1], "color": "#cc1020"},
      {"preset": "wheel", "at": [1, 0.5, 0.4], "radius": 0.5},
      {"brush": "cylinder", "from": [0, 1, 0], "to": [1, 2, 0], "radius": 0.05, "round": 1, "mirror": "z"}]}

- Y is up; `size` is the full extent; **spec angles are degrees** (the file stores radians). Cylinder, prism and polygon run along their
  local Y: use `axis` (x|y|z), or `from`/`to` + `radius` to put one between two points (round 1: a capsule between sphere centres).
- **Turned shapes (domes, onions, finials, vases): the `lathe` brush**, `{"brush": "lathe", "at": [0, mid, 0], "profile": [[radius, height], ...]}`:
  a profile (heights increasing, 2 to 22 points) turned around the local Y, the radius running through the points as a smooth curve that
  never overshoots; radius 0 at an end makes a point. Heights are relative to `at`, so put `at` at the profile's middle. Add a point or two
  at the widest part, or the curve goes flat there. The distance is to the true curve (smooth at any zoom); per sample about half a spline's cost. This replaces the old way, an ellipsoid
  plus a tip and a cut (a flat belt, no point), and spline chains for turned shapes.
- `mirror` and `repeat` work on groups too, as the group's own settings (the Composer shows Repetition and Symmetry on a group): the group is united with every repeat copy (at most 4096; odd linear copies are not flipped, unlike a shape's repeat). A group's mirror, like a shape's, keeps the group's side of the plane through its parent's origin (the positive side) and mirrors that, so what the group has past the plane (a base, a cut) is dropped, not refilled by its reflection; there is no mirror blend. Put the group's content on the positive side, or let it cross: only the positive part counts. `repeat` on a shape placed with `from`/`to` repeats it
  about the parent's axis. A spec asking for something the file cannot hold is an error, never silently dropped.
- It is an SDF modeler: a capsule is a cylinder with `round` 1, a torus is a rounded cylinder minus a cylinder with a `blend`, a tube is a
  cylinder minus a cylinder. Presets (`capsule`, `torus`, `tube`, `wheel`, `rounded_box`, `disc`) expand to those; add more in `sdf_spec.rs`.
- **Panel lines and joints: `mode: "seam"`.** The body stays whole and gets a groove exactly where the shape's surface crosses it, as deep as the `blend` (nothing at blend 0; `chamfer` makes it a V, half as deep), in the shape's colour (a darker tone reads best). It follows curved and bevelled bodies all the way round. A `seam` group draws the outline of its union (two boxes: a stepped plate line); a `repeat` whose gaps equal its shapes' width draws an even grid. Use it instead of thin `sub` boxes. Geode only: SDF Modeler does not know it.
- Shapes combine front to back, each with a `mode` (add, sub, intersect, seam, paint, ...) and a `blend`. `children` makes a group with its own
  frame, `points` a spline (a list), `mirror` ("z", "xz") builds one side only. Round everything a little. A polygon's side count is
  `points` as a number.
- **Colours are surfaces too.** A `sub` shape paints its own colour onto the surface it carves, and a shape without `color` is grey
  (0.8): give cuts the colour of what they cut, or masks made from colours (`ColorSelect`) pick up the cut faces.
- **Layers:** `{"layers": [{"name": "Rock", "shapes": [...]}, {"name": "Tower", "roughness": 0.7, "shapes": [...]}]}` (each entry takes the
  `layer` keys) makes one file with several layers; `LoadSdf`'s `layer` setting loads one of them.
- **Model in real units, with a scale reference.** Make 1 unit 1 m (or say in the spec's `about` what a unit is) and put a
  reference of known size in its own layer (`Scale`): a 1.8 m person (a capsule and a head) for anything people use or stand
  next to, or the real object's key dimension. Check every part against it, close up (`--focus`, `--zoom`). Small detail repeated
  over a large object takes hundreds of shapes: leave it out, or carry it with noise, rather than drawing it oversized.

## What a mesh graph does

The graph computes one field. `Math Add` of a shape field and a noise field roughens the shape; `SmoothMin` blends shapes;
`LoadSdf` and `Scatter` bring in `.sdf` shapes (Scatter plants copies on a terrain by density, size, slope and elevation, or in a
ring facing the middle; `ScatterSurface` plants them on any field's surface where its mask input, read at each copy, allows); **Displacement masks** are nodes: `SurfaceMeasure` (outputs curvature, occlusion, thickness of its input's surface, read at
the nearest surface point), `Normal` + `Separate` (which way the surface faces), and `LoadMesh` outputs 2 (position in the
mesh's bounds, 0 to 1) and 3 (vertex colour); `Remap` each into 0..1, combine with `Math`, multiply the noise by it and add to
the shape. Measure the shape, not the displaced field (`examples/Specs/Masked-mushroom.spec.json`). In the app the eye on a
field node colours the field view by its value. The Noise graph tab's mesh export opens as such a graph ("Open as mesh
graph"); `Remesh` turns the field into triangles (`LoadMesh` with `chunks: 4` and a heightmap makes a terrain in 4x4
Nanite chunks; the heightmap can be a `.landscape` project, exported when the graph runs, as the app's Load Landscape node); `AutoUv` (`planar: true` for terrain) unwraps; `Bake` makes normal/occlusion/curvature maps from a field; `OutMesh`
and `OutImage` write files. A graph needs at least one output node to do anything.

## Noise values, masks and texture maps

- **Noise is signed.** Every `Noise` kind and Worley feature gives -1..1 (plain Worley: F1 is `2 F1 - 1`, F2 is `2 F2 / 1.4 - 1`, so F2 - F1 of two
  nodes is not a crack width); `normalize: true` maps it to 0..1. Patterns: Bricks `output` `Shape` is -1 on a face, +1 in the joint.
- **A `NoiseGraph` node in a mesh graph has a `use`:** `Displacement` (the default) gives minus `amplitude` times the graph's density
  (positive pushes the surface out, because the field is a distance); `Value` gives `amplitude` times the density as it is, for masks,
  colours and shading terms (set `use: "Value"`, `amplitude: 1`). The old way, `amplitude: -1` on a displacement-use node, still works.
  `--validate` warns when a displacement-use NoiseGraph feeds a `ColorSelect`, a Mix factor or a Bake custom/colour input directly.
  Check with `--preview G.meshgraph out.png --tint NODE`: a texture reading 0 to 0, or -1 to 0, is this mistake.
- **Units: turn `fit` off on `LoadSdf` when texturing.** With `fit` (the default) the shape is squeezed into the 0..1 box (its
  longest side 0.8), so every noise scale and depth depends on how big the model is. With `fit: false` the field keeps the file's
  units (metres): a noise's `frequency` is cells per metre (times the noise graph's own counts), depths and amplitudes are in
  metres, and `Position`'s Y is the real height, so the same noise setup works on a 5 m and a 60 m model. Size each noise from the
  scale reference, not from what reads at preview size: joints that show from across the scene are far too big. (`fit` is for
  dropping a shape into a 0..1 tile, as a terrain or a Scatter does.)
- **Surface Measure in real units.** Its `unit: 0` means the size of the first loaded *mesh*; with only Load SDF nodes it falls
  back to 1 field unit, and the default `radius` (0.02) is then 2 cm. Set `unit: 1` and `radius` in metres, about the width of the
  effect you want (wider radius, softer and broader bands). Curvature (output 0) is then per metre, not 0..1: `--tint measure:0`
  first, `Remap` a window of it to 0..1 and clamp. Thickness (output 2) is in metres.
- **Edge wear.** Multiply a clamped noise (a `Remap` of a simplex like 0.5..0.75 to 0..1) by the curvature mask and add it to the
  shape for chipped edges. Measure the clean shape (not the displaced one), and Min the layers that share a material first, so
  one measure covers them all. Thin parts count as edges all over; raise the window's low end if they come out worn everywhere.
- **Height masks.** With `fit` off, `Position` into `Separate`, its output 1 (Y) into a `Remap` (spec edge
  `["sep", "remap", 0, 1]`: to input 0, from output 1), gives a mask by height above the ground, e.g. wear or damp only near the base.
- **Noise by scale, big first.** One fine noise over a large face reads as foam. Break the large form with a broad, low-frequency
  noise, add the material's own pattern at its real size, and only a little fine grain on top.
- **A noise per part: load the parts as layers.** Put each material in its own `.sdf` layer and give each a `LoadSdf` with
  `layer` set (fitting still uses the whole file, so the layers line up), its own noise, and join them with `Math` Min. This is
  the way for architecture and anything else made of separate parts: cheap, exact, and the field preview stays fast.
- **Masks from colours** are for blending noises across one continuous surface (organic shapes): `LoadSdf` output 1 (the
  shapes' colour) into `ColorSelect`, one per material; `Math` Add/Multiply combine them. Each `ColorSelect` runs the whole
  shape again at every sample, so a big shape with several of them can make the field preview take minutes.
  The facing of a wall: `Normal` + `Separate` works but costs several extra evaluations of the shape at every sample (a 10x slower
  field); where walls stand square around a known axis, `Position` - axis compared on x and z is the same and free.
- **Colour and other maps:** `Bake`'s `custom` is a list of map names; each takes a scalar field at input 2, 3, ... (clamped to 0..1,
  read on the surface), and the outputs are the `channels` first, then the custom maps, then the colour map. **An albedo: set `color`
  to a map name and wire a colour (vector 0..1) into the input after the custom ones**, e.g. a `Math` Multiply of `LoadSdf` output 1 and
  a shading term; one RGB map comes out as the last output. The old way (`Separate` the colour, multiply each channel, bake three
  custom maps, `ImageCombine`) still works. An `OutImage` with a `name` writes `<name>.png` exactly; with an empty name, the map's label.
- **Fine displacement and Remesh.** Noise everywhere makes Adaptive Remesh choose a coarser grid, and thin parts (rails, steps)
  vanish. Remesh the clean shape, `Displace` the mesh by the displacement alone (the field's sign: `amount: -1`), and bake the normal
  map from the displaced field, so narrow detail (joints, grain) lives in the maps.

## Quad meshes from `.sdf` files (current work)

The **Quad Mesh** node (`QuadMesh`, settings in `src/sdf_quads.rs`) reads an `.sdf` file itself (no field input) and has three
methods: **Field-aligned** (default, `docs/field-aligned-quads-plan.md`), **Patches** (`docs/quad-meshing-notes.md`) and
**Shape patches** (`ShapePatches`; `src/quadfield/patches.rs` cuts the surface into patches, `fill.rs` fills them). Shape
patches is where the work is now; read "Current state" at the top of `docs/shape-quads-plan.md` before changing it.

Remesh and Quad Mesh both take `symmetry` (`{"mode": "XZ", "offset": [0,0,0]}`, default None): the positive half (quarter, eighth) is meshed and mirrored, so the result is exactly symmetric and closed; see `docs/symmetry-mode.md` for how, and for what is not supported.

Shape patches settings (spec names, defaults): `edge` 0.1 (file units), `layer` "" (the visible ones), `show_patches` false
(stop at the patch layout; in the app the preview draws borders and shades patches that will fill badly), `cut_strips` true,
`fold_narrow` 2.5. The mesh keeps the edges between patches (`RawMesh::patch_edges`): Subdivide and Displace carry them, Auto UVs with `patches` true makes each patch an island (see `src/uvpatch.rs`).

Run it on a file from the repo root, without a graph (prints a `SCORE` line; `GEODE_QUAD_PNG=prefix` also writes pictures):

    GEODE_SDF=file.sdf GEODE_LAYOUT_EDGE=0.1 cargo test --release patch_layout_of_a_file -- --ignored --nocapture

Also read: `GEODE_LAYOUT_STRIPS=0`, `GEODE_LAYOUT_THIN=2.5`, `GEODE_RES=420`. Unit tests:
`cargo test --release quadfield` (the layout rules are in `split_tests`). `tools/shape_quads_scoreboard.py` runs a ten-file
set; for now the user judges only their own TopoChallenge model (in their library, not in the repo), mostly by looking at the
patch preview in the app.

## Batches without input meshes

`geode --headless --mesh-graph G.meshgraph --runs 10 [--seed 3] [--seed-mode increment|random|same]` runs the graph ten times
with the seed changing (increment is the default for several runs); in the app, **Run x N** does the same. Output names take smart
tags: `{name}` (the batch mesh's name, else the graph file's), `{graph}`, `{seed}`, `{index}` (run number, 01..), `{count}`,
`{timestamp}`, `{date}`, `{time}`. Without `{seed}`, `{index}` or `{timestamp}` every run overwrites the last (a warning says so).
A Noise Graph node's amplitude has the noise graph tab's sign: positive pushes the surface outward (in a Landscape graph,
where the output is a height, positive raises the terrain).

## The Landscape graph

A `.landscape` project is a graph over one tile (x and y across the terrain, 0 to 1) whose Density Output is the height, plus
`settings` (`seed`, `world_m`, `height_m`, `resolution` of the working grid, `fit`, `water_m`). `geode --build spec.json
out.landscape` takes the usual spec plus an optional `"settings"` object; `--preview P.landscape out.png` draws the map from above
and a 3D view side by side (Erosion nodes run, Layer colours painted); `--describe` shows graph and settings. Landscape nodes:
`Map` (a painted mask), `Heightmap` (a PNG/EXR image), `Stamp` (an `.sdf` pressed in from above: Add, Max or Cut), `Slope`,
`Select` (a range with soft edges), `Terrace`, `Craters`, `Erosion` (kind Water or Wind; outputs height, flow, deposition, wear),
**Blur** (`Erosion` with kind Blur, `blur_m`), **Learned Terrain** (`Erosion` with kind Generate: a new terrain of `detail_type` with the input only as a suggestion, `gen_strength` 0..1; made at about 4 m cells in blended tiles and resampled to the grid; follow it with Droplet or Thermal erosion for the fine detail; the old Learned Detail node was removed and an old graph's one loads as Droplet),
`Layer` (an output: a paint layer; exports write one normalised 8-bit weightmap each), `Noise Graph`.

* **Set `fit: false`.** With fit on, the whole terrain is rescaled to 0..`height_m` after your nodes, so heights and thresholds in
  Select/Stamp/Erosion/Layer (in height units: 1 = `height_m`; slopes in degrees; maps 0..1) no longer mean what they say.
  `--validate` warns about it.
* Heights are in units of `height_m`: a noise of amount 1 is the full height. Lift a terrain above 0 with a Math Add if water is on.
* `geode --headless --landscape-export P.landscape out.png` writes the heightmap, its sidecar and `out_<layer>.png` weightmaps.
  `geode --terrain-graph out.png chunks.meshgraph` writes the Mesh graph that cuts it into Nanite chunks (paint layers loaded and
  baked per chunk as `terrain_splat`), ready for `--headless --mesh-graph` and `tools/unreal_import_terrain.py` (its material blends
  the layers' colours by the splat map). In the Mesh graph, `Scatter` has `density_map` (a paint layer named in the terrain Load
  Mesh node's `maps`) and `TerrainLayer` reads a layer at a position.

## From shape to Unreal

SDF Composer (`.sdf`, made in the app) -> Landscape tab (heightmap, masks, water; `geode --headless --landscape-export P.landscape
OUT.png`) -> Mesh graph (terrain + `Scatter` + noise + `Remesh` in chunks + `Bake`) -> `tools/unreal_import_terrain.py` builds a
level (chunks, material, lights, water). `tools/demo/run_eiffel.sh` does all of it for the Eiffel/sphinx scene, and
`docs/terrain-workflow.md` explains each step and the pitfalls. `tools/unreal_shots.py` takes screenshots of the level.

## Things that cost time

- **Units.** A mesh graph's field is in the units of its first `LoadMesh` (`unit_cm`: 1 = centimetres, 100 = metres). Lengths on
  `Scatter` and `LoadSdf` are in those units: a 150 m sphinx is `15000` with `unit_cm` 1. The app shows metres next to the number.
- **Up.** Terrains and fields are Z-up; `.sdf` files are Y-up (set `z_up` on `LoadSdf`; `Scatter` handles it). OBJ files from the
  SDF side are Y-up: preview them with `--up y`.
- **Standing on terrain.** `LoadSdf` with `snap` stands the shape on the lowest ground under it, `snap_high` on the highest (a
  tower with legs either side of a river). Without one of them the offset is absolute.
- **Remesh budget.** `triangles` is per output: terrain chunks share it by the steepest chunk. Start small (50k) to find mistakes,
  then raise it. A 250k-triangle, 2048-map terrain exported in a few minutes on the dev machine.
- **GPU backend.** Vulkan is preferred; DX12 compiled the big shader for minutes. Do not force DX12.
- **Close-ups.** `--preview` of a `.sdf` or `.meshgraph` takes `--zoom Z` (magnification) and `--focus x,y,z`, a point in the
  `.sdf`'s own units (in a mesh graph, the first Load SDF's fit is applied for you): `--zoom 6` on a scene some 70 m across frames a
  person and the detail around them. The scale bar shrinks with the zoom.
- **Material maps.** In Unreal, Occlusion/Curvature/Objects maps are data, not colour: import them linear (the import script does).
- **Do not kill `geode.exe` by name.** The user may have the app open; find your own process by id.
- **Files are the interface.** Library root: the user's Geode library folder (SDFs, Noises, Terrains, Mesh Graphs); examples in
  `examples/`. The user curates their own examples by hand, so do not rewrite them; make new ones in a scratch folder.

## Reviewing a result

For a model meant to look good (not a test), a review loop helps: after a full pass, give the pictures (whole view in colour and
grey, close-ups, one at the scale reference) and the spec scripts to a fresh agent acting as an art director, ask for at most five
concrete suggestions judged against the brief, apply the ones that fit, render again, and repeat with a new reviewer each round
(three rounds is a good default). Say in the report which suggestions were skipped and why.

## Working on the code

`cargo build --release` writes `target/release/geode.exe` (one build folder, one exe). **Do not run the whole test suite**
(`cargo test --release` with no filter): it takes several minutes at best and has run past 20; it is not needed to check a
change. Run only the tests for the area you changed, by name filter (`cargo test --release agent_cli`,
`cargo test --release landscape`, `cargo test --release gpu_terrain`); GPU tests need an adapter. Known failure, not yet
fixed: `gpu_tests::radial_positions_and_displacement_outputs`. Node kinds live in
`src/graph.rs` (`NodeKind`); adding one means adding it to `catalogue()` in `src/agent_cli.rs` too (a test fails until you do).
`PLAN.md` and `docs/` hold the design notes; `docs/geode-format.md` is the `.geode` math-function format.

## MCP

`tools/mcp/geode_mcp.py` is a small stdio MCP server over the commands above (schema, describe, build, validate, preview, terrain graph, run
mesh graph, landscape export); build, describe, validate and preview take `.sdf` files too, and preview returns the picture
(with `focus`/`zoom`, and `node`/`tint`/`color`). `geode_workflows` lists the subject workflows and reads one; each is also an MCP
prompt (`workflow-<name>`), so a user can pick it from their client. `GEODE_WORKFLOWS` points it at another workflows folder. It needs only Python 3 and a built `geode.exe`; set `GEODE_EXE` if it is not at
`target/release/geode.exe`. Register it with `claude mcp add geode -- python tools/mcp/geode_mcp.py`.
