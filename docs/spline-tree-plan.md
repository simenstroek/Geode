# Spline Tree node (night-1209 stretch goal 9): plan

The user's brief is in `docs/night-1209-plan.md`, section 9. This file covers the smallest useful version: one Mesh
Graph node, **Spline Tree**. It grows a tree from a seed and a preset, and outputs the tree as a field: spline tubes joined
by smooth unions, with bark noise and a flow value.

## What it does

- **Input 0:** position (default: world position), the same as Load SDF.
- **Output 0:** distance. Negative inside; the tubes are joined by smooth unions, and bark noise is added.
- **Output 1:** flow, the value the user asked for. I read the brief like this: flow is the length along the tree from the
  base, divided by the trunk's length.
  - The trunk goes from 0 at the base to 1 at its tip.
  - A branch starts at the value its parent has at the branch point and keeps rising at the same rate. So the noise
    stretches the same amount everywhere, which is the point of the output.
  - Roots start at 0 at the base and go negative: -(length along the root) / (trunk length).
  - Where tubes blend into each other, the flow is blended with the same weight as the smooth union, so the noise
    coordinate has no seam at the joints. Off the surface, flow is the value of the nearest tube.
  - If the user wants every tip to end at exactly 1, that is a later switch.
- **Use in a graph:** `Position + 0.05 * flow` goes into a noise graph's position, which stretches the noise along the
  branches. `SplineTree -> Remesh -> OutMesh` makes the mesh.
- **Not Quad Mesh in this version.** Quad Mesh reads an `.sdf` file itself, and `sdf_quads.rs` belongs to phase 3.
  Writing the tree out as an `.sdf` (spline nodes the Composer can edit) is a possible later step.

## Data model (`src/spline_tree.rs`, new)

`SplineTreeParams` (serde default, saved whole in the graph):
- `preset`: a `TreePreset` enum (Custom, Ash, Aspen, Oak, Pine, Willow, Bush, Cactus), so `--schema` lists the presets.
- `seed`.
- Placement, as on Load SDF: `fit`, `size`, `offset`, `z_up`.
- `blend`: the smooth-union width, as a fraction of the thinner tube's radius at the joint.
- `bark`: amplitude, as a fraction of the local radius.
- `bark_scale`: the noise frequency.
- `roots`, `trunk`, and `branches: Vec<Level>` (up to 4 branch levels).

`Level` holds the per-level controls, my own scheme (ez-tree is MIT; its ideas are used, not its code or names verbatim):
- `count` (children per parent, or the number of roots)
- `start` (where along the parent the children begin, 0..1)
- `length`, `length_rand` (a branch's length is a fraction of its parent's)
- `radius` (a fraction of the parent's radius at the fork), `taper` (tip radius / base radius)
- `angle`, `angle_rand` (degrees from the parent's direction)
- `gnarl` (a random bend per control point, in degrees)
- `points` (control points per spline, 3..8)
- `pull` (+ up toward the light, - down: the willow's droop; for roots, down into the ground)

Choosing a preset in the dropdown overwrites every setting except seed and placement, the way Erosion presets work.
Editing a setting afterwards keeps the label, and old graphs keep their saved settings when the preset table is retuned
later.

## Generation (CPU, deterministic)

Each branch gets its own random generator, seeded from a hash of (seed, level, parent index, child index). A splitmix
generator is enough; `landscape_droplet::Rng` can be made `pub(crate)`. Because of the per-branch seeds, changing the
level-3 count does not reshuffle the trunk.

1. **Trunk:** `points` control points going up. Each step turns by `gnarl` and is pulled by `pull`. The radius tapers from
   `radius` to `radius * taper`.
2. **Branches:** each level places `count` children evenly between `start` and the parent's tip, going round the parent
   by the golden angle (137.5 degrees) with jitter. Each child:
   - leaves at `angle ± angle_rand` from the parent's tangent at that point;
   - gets length `length * parent length * (1 ± length_rand)`;
   - gets base radius `radius * parent radius there`, never more than 0.9 of it;
   - starts just inside the parent, so the joint blends.
3. **Roots:** they start on the trunk a little above the base, splay outward and down, and taper to almost nothing. This
   is the flare of the user's Willow01, where the roots run up into the trunk.
4. **Splines:** each one is a list of rows (x, y, z, radius), as `sdf_model::spline_rows` produces. The rows become
   Bezier segments through `sdf_model::bezier_segments` (made `pub(crate)`), with the "precise" behaviour and curvature 1.
   Each control point also carries its flow value, interpolated linearly in t within a segment.
5. **Limit:** the whole tree is capped at 4000 segments, with a message if a preset's settings go over it.

## Fast evaluation

- **Shared spline maths.** `sdf_model::segment_distance` is split into `segment_closest(s, p) -> (d, t)`. The composer
  keeps calling it through `segment_distance`, and its output is unchanged.
  - The WGSL copy `tree_segment` does the same sampling: 16 coarse samples, then 12 golden-section steps, minimum radius
    0.01. It reads the segments from the parameter buffer `P`.
  - It is a small copy because the composer's `spline_segment` reads the composer's `shapes` layout and gives no t. A
    test keeps the CPU and GPU versions equal.
- **Uniform grid over the tree's box,** about 32 cells on the longest side. Each cell lists the segments that can change
  the result anywhere in the cell. The test for one segment:
  - The polynomial smooth union leaves the running result exactly as it is once a tube is at least (running result +
    its blend) away.
  - The cell's upper bound U is the smallest of (a segment's distance from the cell centre + half the cell's diagonal).
  - A segment goes on a cell's list when its lower bound in the cell, the distance from the cell box to its bound sphere,
    is below U + 2 * the largest blend. That is twice the margin, because the running result can still be high when a
    far tube comes before a near one.
  - The lists keep the global segment order, because chained smooth unions depend on order.
  - Outside the grid's box, the field is the distance to the box: a lower bound, which Remesh and the view accept.
- **Where the data lives.** It goes in `P`, not in shader constants, so changing the seed or a slider does not recompile
  the shader.
  - The node's own slot holds a fixed header: data start, segment count, grid origin, cell size, cell counts, and the
    bark and blend values.
  - `compile_inner` appends the segments, the cell starts and the cell lists after the grid headers, so every caller of
    `codegen::compile*` gets them: field view, runs, export, shader export.
  - The shader text depends only on the header slot.
  - The generated tree is cached by a hash of its settings, the way `sdf_node::load` caches. The total must stay below
    `MASK_BASE`, where the terrain maps start (1M floats); the 4000-segment cap keeps it well under that.
- **Evaluation of one point.** Find the point's cell, walk its list, and keep (d, flow, radius) through the smooth union
  with weight h. Then add the bark: `bark * radius * fbm(p * bark_scale)`, 3 octaves of `perlin` from `noise.wgsl`. The
  amplitude follows the local radius, so twigs keep their bark and do not get holes.
- **Mirror on the CPU.** `SplineTree::sample(p) -> (d, flow)` does the same in Rust (without the bark), for the tests and
  the bounds.

## Files that change

- **New:** `src/spline_tree.rs`: the params, presets, generation, grid, CPU sample, WGSL text, `props` UI, and tests.
- `src/sdf_model.rs`: `bezier_segments` becomes `pub(crate)`, and `segment_closest` is added (same results).
- `src/graph.rs`: the `NodeKind::SplineTree` variant, input count 1, output count 2, tiling `Broken`, `UNBOUNDED`.
- `src/codegen.rs`:
  - add SplineTree to `splits`, so the outputs are `.x` (distance) and `.y` (flow) of one vector, as Surface Measure does;
  - the header and the appended data;
  - the expression and the WGSL.
- `src/meshgraph.rs`: the field-node list near line 388; `field()` adds the tree's box to `objects` and to the
  `require_mesh` check.
- `src/editor.rs`: the palette entry "Spline Tree", the node title (the preset's name), the port names (Position;
  Distance, Flow), the colour, the split-output colour line.
- `src/props.rs`: dispatch to `spline_tree::props`.
- `src/agent_cli.rs`: the catalogue entry with a description (its test fails without it) and the exhaustive list near
  line 814.
- `src/geode_file.rs`: the mesh-node list.
- `src/main.rs`: `mod spline_tree`.

## Tests (`cargo test --release spline_tree` only)

- **Same seed, same tree:** byte-equal segments; another seed gives a different tree. Changing level 3's count leaves
  the trunk the same.
- **Every preset builds** within the segment cap, has a box, and the trunk's base is inside the field.
- **Grid against brute force:** at 2000 random points where |d| < 0.1 * tree height, the grid result equals the
  unaccelerated union over all segments (to 1e-6). Far points are a lower bound. If this fails, the list margin is too
  small.
- **Flow:** 0 at the trunk base, about 1 at the trunk tip, negative at a root's tip, and continuous across a fork (no jump
  between points 1e-3 apart).
- **GPU equals CPU:** a graph of SplineTree -> OutDensity, evaluated on the GPU, gives the CPU sample to 1e-3 (bark 0),
  for both outputs.
- **`segment_closest`:** `sdf_model`'s spline tests still pass (`cargo test --release sdf_model`).
- **Schema:** the `agent_cli` catalogue test (`cargo test --release agent_cli`).

## Pictures (one per preset)

For each preset:
1. Write a spec: SplineTree (`preset`, seed 1) -> Remesh (about 150k triangles) -> OutMesh `.obj`.
2. `geode --build` it into `target/scratch/tree/`, then `geode --headless --mesh-graph`.
3. `geode --preview tree_<preset>.obj tree_<preset>.png --up y`.

Willow is also previewed next to the user's `Willow01.sdf`. Its proportions are the guide: trunk radius about 0.3 and
height about 2.5, roots tapering to about 0.03, branches 0.055 down to 0.02, blend about 7% of the radius.

What each preset should look like:
- **Ash:** a straight trunk, opposite-ish branches going up at 40-50 degrees, 3 levels.
- **Aspen:** a tall thin trunk, short branches only in the top third.
- **Oak:** a short thick trunk, wide gnarled limbs near horizontal, 3 levels.
- **Pine:** one straight trunk to the tip, many short level-1 branches angled slightly down, getting shorter toward the
  top.
- **Willow:** a short thick trunk, long branches arching up, then level 2 hanging (strong negative pull).
- **Bush:** almost no trunk, many stems from the base, 2 levels.
- **Cactus:** a thick trunk, 2-4 arms leaving at 80-90 degrees and turning up (strong positive pull), no taper, no
  level 2.

Each picture is checked by eye for joints with no visible seam, no floating pieces, and bark that does not tear the twigs.
A last picture shows a noise driven by `Position + k * flow`, to show the stretch along the branches.

## Order of work (one commit per step)

1. The `sdf_model` refactor.
2. Generation, presets and the CPU sample, with their tests.
3. The grid and the WGSL, codegen and node registration, the GPU test.
4. The UI.
5. Pictures, then a log line in the night plan.

## As built (2026-12-09)

These differ from the plan above:
- **Far cells.** A grid cell whose lower bound is more than one cell above zero stores only that lower bound, with no list.
- **Outside the box.** The field is the distance to the box plus a margin (5% of the tree's size, plus the blend and the
  bark), so a small noise added in the graph does not raise a surface at the box's sides.
- **List margin.** The rule is `lower < U + 3 * kmax`; with it, the grid equals the plain union of all segments to 1e-6
  near the surface.
- **First segment on the GPU.** The shader takes the first listed segment as it is. Blending it with 1e30 lost it to
  rounding, and whole cells read 0.
- **Presets from specs.** A spec that names a `preset` gets that preset's settings for everything it leaves out
  (`agent_cli::complete`).

## As built, night-1210 (2026-12-09)

Added on branch `night-1210` (details in `docs/night-1210-plan.md`, "State at the end"):
- **Shape input (port 1).** Baked on the GPU into a grid round the tree (`GridBake` in `cache.grids`, keyed by the shape cone and the box; 0.8 s for a boulder, 4.4 s for a 7-octave island), sampled on the CPU with trilinear distance and central-difference gradient. The shape is not compiled into the tree's shader; the tree and the shape stay separate outputs (union them in the graph).
- **Roots on the shape:** follow the surface one radius off, drape (`root_drape`), split (`root_splits`), drift into grooves (`root_grooves`), bend no tighter than 4 radii, end when circling, too thin or leaving the bake; the base stands on the surface. Without a shape: the old tree, roots now end in a point.
- **Level controls** `angle_tip` and `whorl`; 5 branch levels; `twig_radius` (default 0.005 x size): thinner twigs keep that radius to their tip, twigs shorter than 6 radii are dropped; at the segment cap every parent gets an even share; grid lists use the widest blend from each segment on (about half as long).
- **Presets** retuned to the photo references (800-1600 segments); `tools/tree_compare.py` renders side silhouettes next to the photos.
- **Ivy preset:** vines from starts spread along the foot of the shape, climbing (bias `climb`), `wander`, `branching`, radius and length as fractions of the size; they end at overhangs, tops, the box and each other; no shape: they creep over the ground. Flow works as for trees.
- **Speed:** Remesh 150k, whole run: 44-50 s per tree preset (Cactus 17 s), ivy on a rock 63 s.
- **Not done:** roots avoiding each other, curvature-biased root placement, ivy leaves, Quad Mesh on a tree, field-view frame times.
