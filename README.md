# Geode

Geode is a toolkit for math-based 3D content production, built around **signed distance fields (SDFs) and density fields**. In it, a shape, a noise, a terrain and a mesh are all the same thing: a function from a point in space to a value. You build those functions as graphs and compositions, combine them (add, blend, displace, warp), and only turn them into triangles, UVs and texture maps at the very end, at whatever resolution you ask for. Resolution never limits detail, because the field stays a function and exports sample it.

Everything is evaluated on the GPU (Rust, egui, wgpu).

![The SDF Composer with the move gizmo on a robot's head, and the library drawer with the example shapes](docs/screenshots/composer.png)
![The Mesh graph tab: an SDF shape plus a noise graph, remeshed](docs/screenshots/mesh-graph.png)

> **Status: early and moving fast.** Windows only for now (a Vulkan or DX12 GPU is required).
> Releases are builds of whatever state the project is in at the time; see
> [Releases](../../releases) and the notes there.

## What is in it

Four workspaces, switched from the menu bar (the mesh export panel lives inside the Noise graph workspace).

### Noise graph

A node graph that produces a density field. Noises (Perlin, Simplex, Worley, blue/white), patterns (grid, bricks, checker, stripes, dimples, gyroid, fractals, Truchet, honeycomb), math, remap, mix, curves, position and warp nodes, and a **Load SDF** node that brings a `.sdf` shape in as a field. It is shown as a raymarched 3D view and a 2D slice.

- Tiling by construction: one tile is the unit cube, and every node is checked and flagged when it breaks tiling.
- Exports: 2D/3D image grids (PNG 8/16 bit, EXR), OpenVDB, raw floats, shader code (`geode_density(p)` as HLSL, GLSL or WGSL), and a portable `.geode` math-function file.
- The graph can also displace a mesh file directly (the Mesh panel, single files or batches), see [Batch displacement](#batch-displacement).

![The Noise graph tab with a Warped cells graph](docs/screenshots/noise-graph.png)

### SDF Composer

Build a shape from SDF primitives (sphere, cube, cylinder, prism, polygon) and splines (a tube through control points, each with its own thickness) in a tree of groups: add, subtract, intersect, cut seams and blend, with rounding, bevel, thickness, taper, repeats and mirrors per shape. A ray-marched GPU viewport with a move/rotate/scale gizmo; a selected spline shows its points, whose dot moves a point and whose ring sizes it. It reads and writes SDF Modeler's `.sdf` files (0.6.x, splines included), exports the result as an OBJ or PLY mesh, and can show a reference mesh to model on top of. See [`docs/sdf-modeler-notes.md`](docs/sdf-modeler-notes.md).

### Mesh graph

A second node graph for the whole game-mesh pipeline, where the nodes pass fields, meshes and images.

- **Fields:** *Load Mesh* turns a mesh file into a signed distance field, *Load SDF* and *Noise Graph* nodes bring in Composer shapes and noise graphs, and math nodes combine them.
- **Mesh:** *Remesh* turns a field into an adaptive triangle mesh (about 1,000 to 100,000 triangles, lying on the exact surface); *Subdivide* adds triangles (midpoint, Loop, or only the edges longer than a limit) and *Displace* moves a mesh's vertices by a field (a number along the normals, or a vector field's vector); *Auto UVs* unwraps it (xatlas, or one island per Quad Mesh patch, or a straight-down projection for terrain chunks); *Transfer UVs* carries UVs from another mesh.
- **Quads:** *Quad Mesh* turns a Composer `.sdf` file into a mostly-quad mesh whose loops follow the shapes by default with *Shape patches*: the surface is cut into patches along its creases, and a searched filler lays a quad grid in each (see [`docs/quad-filler-plan.md`](docs/quad-filler-plan.md) for what it still gets wrong). A field-aligned method (a port of Instant Meshes) is still selectable.
- **Maps:** *Bake* samples normal (tangent space), occlusion, curvature, height, thickness, position or custom maps straight from the field onto the UVs, with no high-poly mesh in between. Channel split/combine and levels nodes work on the maps, and a field (a mask, say) can be wired straight into a channel.
- **Output and automation:** OBJ, PLY and GLB meshes, 16-bit PNG maps, batch runs over a folder of meshes, per-mesh seeds, and *UDIM pack* to gather a batch into one UDIM tileset.

Design notes and measurements: [`docs/game-mesh-plan.md`](docs/game-mesh-plan.md).

![A low-poly rock and the same rock displaced by a Geode graph](docs/mesh-example.png)

### Mesh panel (displace a mesh file)

In the Noise graph tab's side panel: import a low-resolution OBJ, PLY, STL, glTF or FBX and it is shaped live by your graph. *Export displaced mesh* writes a high-resolution OBJ or PLY, or a game-ready one with the same remesh, UV and bake steps as the Mesh graph. A displacement mask can vary the strength per part of the mesh (axis ramp, facing, occlusion, thickness, curvature, vertex colours).

### Landscape

A terrain workspace where a noise graph is the height function. Masks are painted on a map view and read in the graph with a Mask node; Slope and Noise Graph nodes pick where detail layers apply. Then:

- Erosion on a 512 to 4096 working grid: `Erosion | Water` (GPU pipe model and slides), `Wind`, `Droplet`, `Stream Power` and `Thermal` (type to search the node menu), with optional Hardness, Mask, Rain and Sediment inputs, and erosion presets (`.erosion` files in the library's Erosion Presets folder). Strata (layered rock as a hardness map), Flow (sink filling and drainage) and Coast (waves, cliffs and beaches at the water level) are nodes of their own. See [`docs/erosion-modes.md`](docs/erosion-modes.md).
- *Export heightmap for Unreal*: a 16-bit 4033 x 4033 PNG plus a sidecar `.json` with the location and scale to enter in Unreal's Landscape import (Unreal can make that landscape Nanite itself).
- *Open as Nanite chunks in the Mesh graph*: the heightmap goes into a Mesh graph that cuts it into Nanite chunks, where shapes, caves and noise can be added before it is meshed.
- *Learned Terrain*: a small neural network (the `ml` folder's `gen_terrain.nmlw`) that turns a rough height field into a plausible mountain landscape; erosion nodes finish it.
- Terrain is saved as a `.landscape` project.

Plan and status: [`docs/landscape-plan.md`](docs/landscape-plan.md).

**Terrain with 3D shapes (new, rough edges):** in the Mesh graph, *Load Mesh* given a Landscape heightmap PNG is the ground. *Scatter on Terrain* plants copies of a Composer shape across it by a rule (spacing, density, size, slope, height; each kind with its own noise graph), *Remesh* cuts the result into chunks that match at their borders, and `tools/unreal_import_terrain.py` brings the chunks into Unreal as Nanite meshes with a terrain material. The whole path is in [`docs/terrain-workflow.md`](docs/terrain-workflow.md). *Scatter on Surface* does the same on any shape's surface (barnacles on a rock), where a mask built from nodes allows: the surface's Normal for tops only, another SDF for inside a shape, Position for a gradient.

![The Landscape tab: a terrain from a noise graph with Learned Terrain and erosion, painted masks, and the library drawer](docs/screenshots/landscape.png)

## How the pieces fit

```
field  ->  mesh  ->  UVs  ->  maps  ->  engine
```

1. **Field.** A noise graph, a Composer shape, a mesh file (as its signed distance) or a terrain. Fields combine freely and are compiled into one GPU shader.
2. **Mesh.** Remesh extracts an adaptive triangle mesh from the field, at a triangle count you choose.
3. **UVs.** Generated (Auto UVs) or transferred from a source mesh, with levels of detail sharing a layout.
4. **Maps.** Normal, occlusion, curvature and others are baked from the field itself.
5. **Engine.** OBJ/PLY/GLB, 16-bit PNG maps, UDIM tilesets, Unreal heightmaps and Nanite chunks. For shaders and other tools, the field itself can be exported as code or as a `.geode` file instead.

## Running it

Download `geode-windows-x64.zip` from the latest release, unzip it and run `geode.exe`. To open a graph straight away: `geode.exe name.noisegraph`; `.meshgraph` files open the same way. Keep the `ml` folder next to `geode.exe`: it holds the model file the Learned Terrain node reads (`gen_terrain.nmlw`; made by `tools/ml/export_weights.py`, not kept in the repository, so a release zip has to include it). The zip also carries `AGENTS.md`, `tools/mcp` and `workflows` (the agent guide, its MCP server and the subject workflows), so an agent with only the download finds them.

The `examples` folder in the repository is a ready-made library: ten shapes for the SDF Composer (`SDFs`), ten noise graphs (`Noises`) and a mesh graph that roughens a vase with one of them (`Mesh Graphs`), each with the picture the library drawer shows. Point Preferences > File paths at it (or copy it) and press Tab. The mesh graph's paths are relative, so keep the three folders together.

![The library drawer in the Noise graph tab, showing the example noises](docs/screenshots/library.png)

## Headless and batch

`geode.exe` is a windowed program that shells do not wait for. `tools/geode-batch.cmd` (shipped as `geode-batch.cmd`) runs `geode.exe --headless`, waits and returns its exit code. Progress goes to the console and to a log file in the output folder; the exit code is 1 if anything failed. Without the .cmd, use `Start-Process -Wait -PassThru` in PowerShell.

### Batch displacement

```
geode-batch.cmd graph.noisegraph --batch-out DIR --batch-dir SRC
```

Options include `--amount`, `--amount-var`, `--tile`, `--size`, `--seed`, `--seed-mode same|increment|random`, `--res`, `--grid-res`, `--format obj|ply`, `--cull`, `--mask KIND`, `--combine MODE`, `--object-units`, `--manifest meshes.json` for per-mesh settings, `--set 3.scale=8` to override a node setting, and `--param name=value` for settings exposed in Edit > Exposed parameters. Game-mesh steps from the command line: `--remesh 20000 --uv --bake normal,occlusion --bake-size 2048`, and `--report` prints triangle quality, distance from the true surface and UV coverage. Nothing is overwritten.

### Mesh graph runs

```
geode.exe --headless --mesh-graph file.meshgraph
```

Add `--batch-dir SRC` (or `--batch-file`) to run the graph once per mesh file: a Load Mesh node whose path is `{batch}` reads that file, and `{name}` in an output node's name becomes the file's name. `--timings` puts the elapsed time on each log line, to see which stage is slow.

### Other startup flags

`--mesh FILE`, `--template NAME`, `--reference FILE`, `--landscape-tab`, `--mesh-tab`, `--export-shader out.hlsl` and a few more for scripting and screenshots; see `src/main.rs`.

## File formats

| | |
|---|---|
| `.noisegraph` | Noise graph |
| `.meshgraph` | Mesh graph (embeds a copy of each noise graph it uses) |
| `.landscape` | Landscape project (graph, settings, masks) |
| `.sdf` | SDF Composer shape, SDF Modeler compatible |
| `.geode` | A graph as a portable math function with test vectors, specified in [`docs/geode-format.md`](docs/geode-format.md); [`tools/geode_reference.py`](tools/geode_reference.py) is a reference sampler |
| Mesh in | OBJ, PLY, STL, glTF, FBX, and `.sdf` |
| Mesh out | OBJ, PLY, GLB |
| Images | PNG (8/16 bit), EXR (32 bit) |
| Volumes | OpenVDB, raw 32-bit floats |
| Shaders | HLSL, GLSL, WGSL |

## Controls

| | |
|---|---|
| Node graph | Middle-drag pans, scroll zooms, left-drag on empty space box-selects, right-click adds a node (type to search; Math is one entry until you type, then `Math | Maximum`, `Math | Clamp` and the other operators are found by name; the arrow keys walk the list, Enter picks). A *Named reroute* takes its name as you place it, and the menu then lists it to read it anywhere; double-click it to rename it. Hold a key and click empty canvas to place a node: 1 Value, 3 Vector, M Multiply, A Add, S Subtract, D Divide, C Clamp, L Lerp, R Remap, P Position, U Curve, N Perlin noise. In the Mesh graph a selected *Position* node has handles in the view (W move, E rotate, R scale), a grid and a cube of one unit |
| | Drag from a pin to connect; drag a connected input away to disconnect; drop a wire on empty space to pick a node for it |
| | The wire-values button (top right) labels every float and vector wire with its sampled range, in the Noise graph, the Landscape and the Mesh graph (there it is sampled over the meshes' box, on its own thread, and a big graph takes a while: each wire compiles as a field) |
| | Delete or X removes the selection, Ctrl+D duplicates, Ctrl+C / Ctrl+V copy and paste, M mutes (tap it; M held with a click places a Multiply), C puts a comment frame around two or more selected nodes (tap it), F / Home frame, Ctrl+A selects all, Ctrl+S / Ctrl+O save and open (all remappable in Preferences > Keybinds, including the hold-and-click node keys) |
| 3D view | Drag orbits, scroll zooms |
| Slice view | Scroll moves the slice; hovering shows the value under the pointer |
| SDF Composer | Drag orbits, Shift-drag or right-drag pans, scroll zooms; W / E / R pick move, rotate, scale; R again shows a bounding box (drag a face's dot to resize that way, a corner to resize in proportion); T picks the array tool (pull a plus to add copies, its dot sets the spacing; T again switches linear and radial); F frames everything, C the selection; Ctrl+D duplicates, Ctrl+G groups; S adds a shape or sets the selected ones' form, A aligns the selection to the green (last picked) one, Z operation and blend, D details, Space all menus; hold Q and move the pointer to transform, V turns snapping on or off (Ctrl coarse, Shift fine while dragging), Alt-drag on a handle copies; H hides or shows the selection, Shift+H shows everything in the layer; I shows only the active layer, and all as before when pressed again |
| Library | Tab opens the drawer; drag a card into the view; double-click opens it |

Help > Keyboard shortcuts lists the rest. Edit > Preferences holds the interface scale, keybinds, performance defaults, file paths and style. Setting a library folder under Preferences > File paths makes Open/Save dialogs and bake/export output start in matching subfolders. While you drag (orbit, a slider, a gizmo) and the picture changes, the Noise graph preview, the Composer viewport and the Mesh graph field view draw at half resolution and sharpen when you stop; Preferences > Performance turns this off. The gauge button beside the lighting button sets that view's render resolution and ray steps. Help > Profiler shows where each frame's time goes on the UI thread (`--profile` opens it at start; `--bench SECONDS FILE` writes the same table to a file after a run and closes, with `--bench-busy` to redraw continuously and `--bench-warmup SECONDS` to skip start-up). Rolling backups are kept, and a panic is written to `crash.log` in `%APPDATA%\Geode\data`; please attach it to bug reports.

## Building from source

A recent stable Rust toolchain is needed.

```
cargo run --release
cargo test          # unit tests, plus GPU tests that skip when there is no adapter
```

## License

Geode is free software under the GNU General Public License, version 3 or (at your option) any later version: see [LICENSE](LICENSE). Code and assets from other projects keep their own licences, listed in [THIRD-PARTY.md](THIRD-PARTY.md).

## Docs and roadmap

- [`PLAN.md`](PLAN.md): architecture, decisions and measured rules that still shape the work.
- [`docs/landscape-plan.md`](docs/landscape-plan.md): the Landscape workspace, erosion, chunks, what is still open.
- [`docs/game-mesh-plan.md`](docs/game-mesh-plan.md): remesh, UVs and baking.
- [`docs/geode-format.md`](docs/geode-format.md): the `.geode` file format.
- [`docs/shape-quads-plan.md`](docs/shape-quads-plan.md) [`docs/quad-filler-plan.md`](docs/quad-filler-plan.md), [`docs/topotests-plan.md`](docs/topotests-plan.md), [`docs/filler-lessons.md`](docs/filler-lessons.md) and [`docs/field-aligned-quads-plan.md`](docs/field-aligned-quads-plan.md): quad meshing.
- [`docs/sdf-modeler-notes.md`](docs/sdf-modeler-notes.md): how SDF Modeler's `.sdf` files map to distance fields.
- [`docs/pattern-nodes-plan.md`](docs/pattern-nodes-plan.md): the plan for more pattern nodes.

Ideas: colours in the Load SDF node and exported meshes, a Load Landscape node and adaptive terrain meshing, more pattern nodes, Linux and macOS builds.

## For scripts and agents

Everything runs from the command line without the app: `geode --schema` (node kinds and settings), `--build spec.json out.meshgraph`
(a graph from a short name-based spec), `--validate`, `--measure` (the volume and area of a `.sdf`'s layers), `--describe`, `--headless --mesh-graph` (run) and `--preview` (a PNG of a noise
graph, `.sdf` or mesh). See [AGENTS.md](AGENTS.md), the specs in `examples/Specs/`, and the MCP server in `tools/mcp/`.
