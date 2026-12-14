# Agent review, 2026-12-14

Two command-line sessions with Geode 0.38.1. One built an Escher-like lighthouse: a five-layer `.sdf`, four noise graphs, and a mesh graph that displaces it, masks it by colour and bakes albedo, roughness, normal and occlusion. Another agent built a hermit crab in a teapot (its notes are summarised below). This file lists what got in the way, what is already fixed on branch `sdf-spec-layers`, and what is left.

## Fixed on `sdf-spec-layers`

| Problem | Fix |
|---|---|
| A `.sdf` spec could hold only one layer. | `"layers": [{"name", "shapes", ...layer keys}]` builds a file with several layers (test `layers_become_layers_of_one_file`). |
| `"points": 8` on a polygon was taken as spline points and rejected. Both agents hit this. | A number in `points` is the polygon's side count. |
| `--highlight` looked only in the first layer. | It searches every layer. |
| A `.meshgraph` could not be previewed headless. You had to mesh, unwrap and bake (7–10 min) to see a displacement or a mask. | `--preview G.meshgraph out.png` ray-marches the field, as the Mesh graph tab's field view does: 2–20 s. `--node NAME` picks the field, and `--tint NAME` colours the surface by any node's value and prints its range on the surface. |
| The noise graph preview has no scale. | The printed note gives the slice's minimum and maximum. |
| A textured result could not be looked at without an external app. | `--preview mesh.obj --texture map.png` draws a baked map on the mesh through its UVs. |
| The mesh preview's front and side panels were mirror images. The front looked from the opposite side to the `.sdf` preview's front. | Front looks from −Y (+Z for `--up y`, as in the `.sdf` preview) and side from +X, neither mirrored. |
| `--build` dropped spec node names, so a built graph showed `Math58` and `ColorSelect4`. | Spec names become node labels, shown in the app. `--describe` prints them back, and `--tint`/`--node` accept them. |
| `AGENTS.md` gaps: see the list below. | Updated: previews before meshing; noise ranges; the NoiseGraph sign; fit units; colour masks and the grey of cut faces; custom bake maps; Remesh vs Displace for fine detail; the cost of `Normal`. |

## The traps, most costly first

1. **A `NoiseGraph` node in a mesh graph returns −amplitude × density.** This is the displacement convention, and correct for roughening a shape. Used as a mask or a colour, it turned every 0..1 texture into 0..−1, which a bake clamps to 0. Both agents lost the most time here. The other agent's "F2 − F1 of two Worley nodes goes negative" is this sign, plus the next point; it is not a seed bug.
2. **Noise is signed −1..1, and Worley features are scaled differently.** Plain Worley gives F1 as `2·F1 − 1` and F2 as `2·F2/1.4 − 1`. Nothing in `--schema` said so. `normalize: true` exists, but you have to know to look for it.
3. **Meshing to find mistakes.** Every check cost a full Remesh + Auto UV + Bake, because the field could not be seen headless. This is now fixed.
4. **Fine displacement starves Adaptive Remesh.** With bricks and rock noise everywhere, Remesh chose a coarser grid: 304k triangles of the 500k asked for, and rails, posts and steps vanished. Meshing the clean shape, displacing the vertices and baking the detail into the normal map solved it.
5. **The `Normal` node is expensive inside a field:** 23 s against 2 s for a preview, and 278 s against 10 s for a Displace. Nothing warns about it.
6. **Cut faces take the cutter's colour, and unset colours are grey.** Grey is close to most light materials, so `ColorSelect` masks leaked onto every carved surface.

## Software: what is left, in the order I would do it

1. **A colour bake channel.** `Bake` could take a vector field (LoadSdf output 1, or any colour) and write an RGB map. Today an albedo takes `Separate`, three custom maps and `ImageCombine`, as the other agent also found. The same goes for `--tint` with a vector node: draw it as RGB.
    **Status: Fixed in d0d2cc5 (Bake `color` input writes one RGB map; verified identical to the three-map albedo) and d0bda59 (`--tint` draws a colour node as RGB).**
2. **Make the NoiseGraph sign explicit.** A setting `use: displacement | value` on the node, defaulting to displacement for old graphs, with the schema doc saying what each returns. Or at least a `--validate` warning when a NoiseGraph's output feeds `ColorSelect`, `Mix` factors or a Bake custom input with a positive amplitude.
    **Status: Fixed in d0d2cc5 (`use` Displacement | Value; `--validate` warns on direct wires into ColorSelect, Mix factor, Bake inputs). Open: the warning checks direct wires only.**
3. **Value ranges in `--schema`:** for each noise kind and feature, and each pattern output. Also list the noise `feature` enum, which is missing. Port names for inputs and outputs too (the other agent's item 6).
    **Status: Fixed in 7ef2d02 (ranges, Worley `feature` list, pattern outputs, input and output port names).**
4. **Write the headless log as it goes.** `--timings` prints lines to stdout, but the `.log` file only appears at the end, so a 10-minute run shows nothing in the meantime.
    **Status: Fixed in 7ef2d02 (the headless log is written line by line).**
5. **Warn when Remesh lands far under its budget** (235k of 350k, 304k of 500k). It is the sign that the grid went coarse and thin parts may be gone. Say so in the log.
    **Status: Fixed in 7ef2d02 (the note is in the log when Remesh lands under 70% of budget). Open: it has not fired in a real run; the lighthouse at 150k (field with displacement) reached 103% of budget, so the case is untested end to end.**
6. **Make the image names readable:** `<name>_<label>.png` gives `lighthouse_albedo_Combined.png` and `teapot_crab_normal_normal_base.png`. Either drop the label when the OutImage has a name, or document it in the schema.
    **Status: Fixed in 7ef2d02 (a named OutImage writes `<name>.png`; documented in the schema and `AGENTS.md`).**
7. **Colour in the `.sdf` preview** (the other agent's item 5). The shapes' colours drive masks but cannot be checked. `--preview G.meshgraph --tint` with a ColorSelect node covers this now; a colour mode in the `.sdf` preview would be quicker.
    **Status: Fixed in d0bda59 (`--preview X.sdf --color`). Open: it shows the owning shape's colour, not the blend.**
8. **`--describe` of a multi-layer `.sdf`** prints only the first layer. It should print `layers`, now that the spec can build them.
    **Status: Fixed in 511d8a1 (`--describe` prints every layer; describe, build, describe is identical). Open: layers that shared one assembly come back as separate assemblies (same look).**
9. **Ship `AGENTS.md` and `tools/mcp` in the release zip**, so an agent with only the download finds them (the other agent's point).
    **Status: Fixed in 3519d50: `AGENTS.md` and `tools/mcp` added to the release routine (README, and the zip list in the maintainer's release notes). No release was made.**
10. **Auto UV time:** 144–175 s for 235–265k triangles is the largest single stage. Worth profiling later.
    **Status: Open: not done in this run (phase H, left for time). Not profiled.**

## The other agent's notes, checked

| Note | Verdict |
|---|---|
| 1. Two Worley nodes disagree in a mesh graph | Not a seed bug: the NoiseGraph sign plus the F1/F2 scaling (traps 1 and 2). **Fixed with R2/R3 (d0d2cc5, 7ef2d02).** |
| 2. Polygon sides cannot be set | Fixed. |
| 3. Value ranges undocumented | Documented in `AGENTS.md`; the schema still needs it (software item 3). **Fixed in 7ef2d02 (R3).** |
| 4. Noise preview has no scale | Fixed: the note prints the range. |
| 5. `.sdf` previews are grey | Open (software item 7); `--tint` on a ColorSelect works around it. **Fixed in d0bda59 (R7).** |
| 6. No colour map from a shape | Possible with custom bake maps, now documented in `AGENTS.md`; a direct channel is software item 1. **Fixed in d0d2cc5 (R1).** |
| `LoadSdf` `fit: true` rescales | Documented (units in the 0..1 box). |
| Doubled image names | **Fixed in 7ef2d02 (R6).** |
| Release has no `AGENTS.md`/MCP | **Fixed in 3519d50 (R9).** |
| ScatterSurface first run 60–70 s without progress | Not checked here. **Open: not checked in this run.** |
| Triangles facing against the field | Seen here too: 10k of 265k (displaced field meshed), 7.8k of 243k (clean shape meshed). Not tracked down. **Open: not tracked down (phase H not reached). A 150k remesh of the displaced lighthouse shows 2603 of 155k.** |

## Second build: a mosque with sci-fi elements

Layered `.sdf`, noise textures and ray-marched checks, viewed in the mesh graph only (no mesh, as the user asked), on a bigger shape:
91 shapes in four layers, with groups nested inside groups (pointed arches: a box plus the overlap of two cylinders), splines
used as turned profiles (domes, caps), and radial and linear repeats. New problems:

11. **The field preview of a big shape plus colour masks does not finish.** `--preview G.meshgraph --node field`, where
    the field is the shape plus displacement gated by `ColorSelect` masks, ran past 5 minutes using 22 GB of memory, or
    failed with `map march buffer: BufferAsyncError` (the GPU job killed for running too long). This is on Vulkan, which
    `headless_gpu` already prefers; it is not a D3D compiler problem. Each layer alone takes about 10 s; the whole file
    takes minutes. The likely cause: every `ColorSelect` runs the shape interpreter (`surface_color`) again inside the march
    loop. **The right way here was layers, not masks** (the user's point): one `LoadSdf` per layer, each with its own noise,
    joined by Min. That previews the whole mosque in 22 s and needs no masks at all. `AGENTS.md` now says so. Still worth
    fixing for organic shapes, where masks are the tool: read the colour once per point and share it between the
    `ColorSelect` nodes, or apply the masked displacement only near the hit.
    Side note: `preview_noise` (the `.noisegraph` preview) makes its own default wgpu instance, so it runs on DX12 on
    Windows, unlike everything else. It should call `headless_gpu`.
    **Status: Fixed in 5c16a98: the colour was already read once per point; the cost was the shapes as `var<private>` arrays. The colour-mask mosque now previews in 20 s (it never finished before).**
12. **The 3D honeycomb (body-centred) pattern is slow in any shader that also reads the shape's colour.** On its own, as a
    tint, it took 2 s; as displacement or multiplied by a mask it never finished. It is the obvious way to get the
    octagon-and-square tiling, so agents will reach for it. Workaround: crossing `Stripes` lines in five directions.
    The schema could mark the neighbour-search patterns as expensive.
    **Status: Fixed in 5c16a98: honeycomb now costs about the same as bricks next to a colour read.**
13. **The mesh graph preview defaults to Z-up**, so a Y-up `.sdf` (the spec's own convention) is previewed from below
    unless `--up y` is given. `LoadSdf` knows its file is Y-up (`z_up: false`); the preview should follow it.
    **Status: Fixed in d0bda59 (the preview takes its up axis from the graph's `LoadSdf`; `--up` overrides).**
14. **There is no colour view of the albedo before baking.** `--tint` shows one scalar as a ramp; the albedo is three
    nodes. A `--tint r,g,b` taking three nodes would show the real colours.
    **Status: Fixed in d0bda59 (`--tint NODE:PORT` for a colour, `--tint r,g,b` for three nodes). Note: `r,g,b` compiles three shaders (54 s against 13 s at 256).**
15. **`mirror` on a group did nothing** (one minaret instead of four); on a single shape it works. Either support it on
    groups or reject it in `sdf_spec`.
    **Status: Fixed in 511d8a1 (a mirrored group becomes mirrored copies).**
16. **`repeat` on a shape placed with `from`/`to` did not repeat** (one halo strut instead of three).
    **Status: Fixed in 511d8a1 (repeat on a `from`/`to` cylinder makes copies about the parent's axis; a radial repeat with a radius above 0 is an error).**
17. **The spec cannot set a node's preview `cache`.** It is stored in the file and ignored by export, so a spec key would
    cost nothing. Here it would not have helped (item 11 was slow even with the masks cached).
    **Status: Fixed in 7ef2d02 (a spec node may say `"cache": n`).**
18. **A spline cannot make a pointed turned shape.** A spline is a chain of spheres, so its widest sphere covers anything
    narrow above it: an onion dome profile came out as a ball, and a widening corbel as a sphere. A real lathe brush (a
    profile turned around Y) would make domes, finials and balusters one shape each. Workaround: an ellipsoid bulb
    smooth-blended (blend about 0.9) into a tall thin ellipsoid tip.
    **Status: Fixed in a3eceb6, ba6c6ff, e35c180 (the `lathe` brush: monotone cubic profile, exact distance, about 5x a sphere per sample, in the spec and the Composer). Open: the quad mesher's Shape patches skips lathes; picking and +/- of lathe points in the Composer not clicked.**
19. **The GPU device was lost at about 213 shapes across four `LoadSdf` nodes** (`map march buffer: BufferAsyncError`,
    even on a small march). Removing any group of about four shapes fixed it, so it is a size limit, not a bad shape.
    Every `LoadSdf` embeds its layer's shapes as `var<private>` arrays (`sdf_node::embed`), which each GPU thread may
    copy; four copies of a big scene go past what the driver allows. Fix: put the shapes and ops in one storage buffer
    shared by all the `LoadSdf` nodes. Workaround here: merlons as linear repeats (one shape per run, centred on `at`), down
    to 181 shapes.
    **Status: Fixed in 5c16a98 (shapes and ops are read from the parameter buffer): 213 shapes preview in 23 s.**
20. **Fixed: the march now runs in bands of rows** (`MeshEvaluator::march`, 16k pixels per GPU job), so a heavy field
    cannot outlast the driver's time limit in one dispatch. A check in
    `the_field_view_shows_a_scattered_terrain_from_any_side_and_no_copies_past_its_edge` confirms the bands join.
    **Status: Fixed in eded834.**
