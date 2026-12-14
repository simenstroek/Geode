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
2. **Make the NoiseGraph sign explicit.** A setting `use: displacement | value` on the node, defaulting to displacement for old graphs, with the schema doc saying what each returns. Or at least a `--validate` warning when a NoiseGraph's output feeds `ColorSelect`, `Mix` factors or a Bake custom input with a positive amplitude.
3. **Value ranges in `--schema`:** for each noise kind and feature, and each pattern output. Also list the noise `feature` enum, which is missing. Port names for inputs and outputs too (the other agent's item 6).
4. **Write the headless log as it goes.** `--timings` prints lines to stdout, but the `.log` file only appears at the end, so a 10-minute run shows nothing in the meantime.
5. **Warn when Remesh lands far under its budget** (235k of 350k, 304k of 500k). It is the sign that the grid went coarse and thin parts may be gone. Say so in the log.
6. **Make the image names readable:** `<name>_<label>.png` gives `lighthouse_albedo_Combined.png` and `teapot_crab_normal_normal_base.png`. Either drop the label when the OutImage has a name, or document it in the schema.
7. **Colour in the `.sdf` preview** (the other agent's item 5). The shapes' colours drive masks but cannot be checked. `--preview G.meshgraph --tint` with a ColorSelect node covers this now; a colour mode in the `.sdf` preview would be quicker.
8. **`--describe` of a multi-layer `.sdf`** prints only the first layer. It should print `layers`, now that the spec can build them.
9. **Ship `AGENTS.md` and `tools/mcp` in the release zip**, so an agent with only the download finds them (the other agent's point).
10. **Auto UV time:** 144–175 s for 235–265k triangles is the largest single stage. Worth profiling later.

## The other agent's notes, checked

| Note | Verdict |
|---|---|
| 1. Two Worley nodes disagree in a mesh graph | Not a seed bug: the NoiseGraph sign plus the F1/F2 scaling (traps 1 and 2). |
| 2. Polygon sides cannot be set | Fixed. |
| 3. Value ranges undocumented | Documented in `AGENTS.md`; the schema still needs it (software item 3). |
| 4. Noise preview has no scale | Fixed: the note prints the range. |
| 5. `.sdf` previews are grey | Open (software item 7); `--tint` on a ColorSelect works around it. |
| 6. No colour map from a shape | Possible with custom bake maps, now documented in `AGENTS.md`; a direct channel is software item 1. |
| `LoadSdf` `fit: true` rescales | Documented (units in the 0..1 box). |
| Doubled image names | Open (software item 6). |
| Release has no `AGENTS.md`/MCP | Open (software item 9). |
| ScatterSurface first run 60–70 s without progress | Not checked here. |
| Triangles facing against the field | Seen here too: 10k of 265k (displaced field meshed), 7.8k of 243k (clean shape meshed). Not tracked down. |
