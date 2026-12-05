# Quad meshing of SDF assemblies: where it stands

Code: `src/sdf_quads.rs` (the spike), `src/polymesh.rs` (quad pairing and polygon OBJ), `Primitive` and `LayerField::primitives`
in `src/sdf_model.rs`. Run it on a file with

    GEODE_SDF=file.sdf GEODE_QUAD_EDGE=0.1 GEODE_QUAD_OUT=hull.obj cargo test quad_spike_a_file -- --ignored --nocapture

`GEODE_QUAD_PATCHES` writes the patches alone, `GEODE_QUAD_REF` the surface nets reference, `GEODE_QUAD_DEBUG=1` prints
loops, gaps and why a fill was refused.

## Method

1. **Patches.** Each box, cylinder and sphere gets an even grid (boxes: face grids; cylinders: rings on the side and rings
   shrinking to a point on each cap; spheres: rings around the axis of a coaxial cylinder, else a cube-sphere). Radial
   repeats and mirrors are expanded into copies. Each grid point moves onto the shape's own surface.
2. **Keep.** A corner is kept when the whole's surface is within a local tolerance of it (a blend moves the surface by up
   to a quarter of its width, an emboss or deboss by its depth, only near that shape) and this shape's own surface is the
   closest at that point. A face is kept when all its corners are; kept corners are projected onto the whole's surface;
   faces the projection folds or crushes are dropped.
3. **Gaps.** What is left are gaps about a quad wide along every join. Coaxial border rings that face each other get quad
   strips (`ring_strip`); other loops that face each other are bridged into one polygon, triangulated by least area
   facing out, refined pass by pass to the quad size with each new corner projected, relaxed, and paired into quads.
   Fills are refused when too big or when they have a long edge.

## Results (edge 0.15, `examples/SDFs`)

Rook and Mug close with no open or bad edges (97 to 99 percent of the reference area, 85 to 90 percent quads). Vase closes
except for the hole's interior and the base seam. Pawn has a few overlaps where the head sphere meets the collar.

## Vase02 (edge 0.06)

The silhouette, the flare, the ridge bands, the windows and the handle come out, but about 200 edges are open, 150
triangles are thin, and about 190 faces point into the shape (the fill near the flare and the windows). Missing or weak:

- **Handle.** Splines now get a tube grid (rings along the curve, hemispherical ends) and it is exact; the junction with the
  body is filled like any other gap, and is rough.
- **Windows.** Pockets cut from the sphere leave staircase holes in its rings; the fills there are wrinkled. Cutting the
  rings cleanly around a pocket, or giving each pocket its own ring construction, would fix them.
- **The flare** (deboss with blend 0.445) has no surface of its own; the ring strips cover it only when the loops on both
  sides are clean rings, and the windows break the rings.
- **Emboss and deboss depth** (0.012) is below the quad size: the ridge and groove are projected, not modelled.
- Linear repeats, prism and polygon brushes are not covered.

## Tried and dropped

- **Filling gaps from a surface nets mesh** (`GEODE_QUAD_FILL=surface`, `fill_from_surface`): keep the mesh triangles no
  covered face lies under, merge their border corners into the covered border's corners or put them on its edges. The border
  never conforms: hundreds of open edges and overlaps on every file. Left in the code, off by default.
- **Pairing loops greedily** instead of grouping them: breaks Rook, whose windows need loops taken together.
- **Strips between two loops of any shape** (`loop_strip`): works only when the loops run round together; the loops that
  face each other across the flare or the windows are partial matches, so it declines them.

## What the windows taught

In isolation the eight window pockets close perfectly (two loops each, quad strips between them, no open edges). In Vase02
the pockets straddle the seam between the body's rings and the funnel: each pocket's rim loop (10 to 12 points) faces a
stretch of one long seam loop (80 to 113 points), not a loop of its own. Closing that needs a strip between a closed loop
and a chain of another, i.e. a zipper that works on facing edges rather than whole loops.

## Tried: advancing-front zipper (`GEODE_QUAD_FILL=zipper`, `zip_gaps`)

Works on the set of directed border edges: two facing edges get a quad, an edge facing only a corner gets a triangle, the
two new edges seal against border edges or become the border. It gives clean topology (few triangles, none thin,
consistent orientation) but stops early: Rook 169, Mug 54, Vase 72 and Vase02 about 800 border edges stay open, because it
only zips edges that face each other within reach and the leftovers need the least-area fill. Not the default. Combining it
(zip first, then least-area fill of what is left, then the thin-triangle passes) is the obvious next experiment.

## Tried: welding the seams (`GEODE_QUAD_FILL=weld`, `weld_seams`), 2026-12-02

Approach 1 from the handoff, in a first form. Ring strips first (as the default does), then each border corner that faces a
border edge across a gap (unmeshed sides pointing at each other, same sheet: the normals agree) moves halfway to it, corners
that then meet within 0.3 edge are merged, a corner that meets the inside of an edge is put into that edge (the face gets a
corner more), and the rest goes through the normal fill. Up to 4 rounds (`GEODE_WELD_ROUNDS`).

| File | Default | Weld |
|---|---|---|
| Vase02 (0.06) | 1613 q, 569 t, 207 open, 148 thin, 77 turned in, 0 bad edges | 984 q + 166 pentagons and up, 228 t, 124 open, 28 thin, 147 turned in, 30 edges used 3+ times, 67 edges run the same way twice |
| Rook | 1311 q, 220 t, 0 open | 1066 q, 164 t, **28 open**, 3 edges used 3+ times: 0 |
| Mug | 1006 q, 110 t, 0 open | 941 q, 98 t, 0 open |

What it shows: the seams do close by moving and merging (far fewer triangles, thin triangles and open edges on Vase02, and
the stitched seams are quads and a few pentagons instead of a refined filler), but it is not yet clean. It makes Rook leave
28 open edges that the default closes, and on Vase02 it leaves non-manifold edges (a corner merged where three patches meet)
and inconsistent orientation. Not the default, so Rook and Mug keep their results.

Learned while tuning it:

- A "same sheet" test by the depth of the middle of the segment between the two corners fails at convex corners (a chord
  across a 90 degree edge is 0.35 of its length deep) and cannot tell a thin wall from a corner; the normals agreeing
  (dot above 0.3) does the job.
- Running more rounds (8) or a stricter test made Rook worse: corners that find no partner keep drifting.
- Merging is where the damage is: a pair merged on one side of a three-way meeting pinches the faces there. Next: merge only
  corners whose faces are on different patches, skip a merge that would make an edge used three times, and split pentagons
  and up into quads and triangles after the weld.

## Tried: paving rows and zipping (`GEODE_QUAD_FILL=pave`), 2026-12-02

The weld moved corners of patches that were already fine and mangled them (the render shows crumpled triangles in places
the patches had covered cleanly), so this one moves nothing that is there:

1. Ring strips, as in the default.
2. Rounds of: `zip_gaps` with a short reach (2.2 edges: quads between border edges that face each other one row apart, a
   triangle where an edge faces a corner), then `pave_row`: every border corner that faces a border edge across a gap wider
   than that grows a new corner into the gap (a row's height, onto the surface), and each border edge whose two ends grew gets
   a quad. The rows continue the patches' own grids and fronts from both sides meet in the middle, where the zipper joins them.
3. Border loops of up to 8 corners are closed by least-area triangles paired into quads (`fill_small_loops`, `GEODE_SMALL_LOOP`).
4. `GEODE_PAVE_ONLY=1` stops there and skips the default fill, which only added triangles on Vase02.
5. Optional: `GEODE_SLIT=k` welds what is left after that with `weld_seams` at reach k edges. It halves the open edges on
   Vase02 but adds pentagons and crumples the windows, so it is off.

Vase02 at 0.06, pave only: about 1630 quads, 240 triangles (default 1613 and 569), thin triangles 26 (148). The flare and the
neck, which the default left open as a wide band, close into clean rings of quads that follow the neck's circumference; the
handle stays whole. Still wrong: about 460 open edges (the upper windows and slits along the neck), the windows are crumpled,
about 110 faces face in (the top rim, which the patches' own quads already had), 18 edges used 3+ times.

Rook and Mug are **not** clean in this mode (Rook about 100 open edges, Mug 5): the zipper bridges places the default fill
closes better. With `GEODE_NOZIP=1 GEODE_SLIT=0` (rows only, then the default fill) they stay closed with 0 bad edges, but
Vase02 then gains nothing (the rows need the zipper to meet). Merging corners in `weld_seams` no longer makes an edge used
three times (it checks the edge counts), and an inserted corner is skipped when it would overuse an edge.

Next: the windows (the pocket rims and the staircase holes in the sphere face each other along a curve that is not a ring), and
choosing per file between the default fill and this by which leaves fewer open and inward faces.

## Tried: trimming the grids along the intersection curves (`GEODE_QUAD_CLIP=1`), 2026-12-02: the best so far

Suggested by the user: start from the intersection lines and fill afterwards. Instead of dropping every cell whose corners are
not all visible (which leaves a staircase border and a band along every join), each primitive's grid is cut along the curve
where its own surface meets the others':

- `margin(i, p)` is how far a point of shape `i`'s surface is on the visible side: the least own distance of the other shapes
  (an added shape is seen outside the others; a subtracted one inside the material and outside the other carvers). Zero on the
  curve. (Not used when an intersect shape exists; those files keep the old rule.)
- A cell with some corners visible and some buried is cut where each edge crosses the curve (bisection on the margin, the point
  held on the shape's own surface). A crossing within 0.2 of an edge's end moves that corner onto the curve instead of cutting
  a sliver. The cut cells become triangles and pentagons, and the boundary of every patch is the curve itself.
- Every corner is then projected onto the whole surface as before, so a blend is covered by the stretched cells of both sides
  and nothing is left to fill along a join.
- Both sides of a seam now lie on one curve, so `weld_seams` (reach 0.6 edge, snap 0.35) only merges corners and inserts one
  into the other side's edge; the moves are tiny and along the curve, which is why this does not mangle patches the way the
  weld across a gap did.
- What is left goes through the default fill. Two changes there: a fill is refused when the surface is not under it (a hole
  through the shape, the mean distance of the filler's triangles from the surface over 0.6 edge, 0.25 for a big lone loop), and
  a big lone loop is no longer refused for size alone (Rook's crown has two).

| File (edge) | Before | With `GEODE_QUAD_CLIP=1` |
|---|---|---|
| Rook 0.15 | 1311 q, 220 t, 0 open | 1147 q, 157 t, 0 open, 8 faces turned in |
| Mug 0.15 | 1006 q, 110 t, 0 open | 996 q, 88 t, 0 open |
| Pawn 0.15 | 550 q, 124 t, 6 open, 8 overused, 38 inconsistent, 39 hidden | 528 q, 94 t, **0 bad edges, 0 hidden** |
| Vase 0.15 | 1314 q, 173 t, about 25 open | 1229 q, 116 t, **0 bad edges** |
| Vase02 0.06 | 1613 q, 569 t, 207 open, 148 thin | 1440 q, 332 t, 112 pentagons, 139 open, 45 overused, 80 thin, 98% of the reference area |

On Vase02 the neck and flare are now one continuous surface of the patches themselves (no band, no filler), the eight windows
and the slots keep their shape, and the handle is whole except at its two ends. What is still wrong: the handle's junction with
the body and with the neck (the tube's cells are cut or dropped there and the fill is rough: that is where most of the 139 open
and 45 overused edges are), 112 pentagons (cells cut at a seam that were not paired), and 80 thin triangles.

Next: look at why the tube's patch loses cells near the junctions (validity test against the whole's surface, or the margin
against a blended neighbour), split pentagons into quads and triangles after the weld, and then make this the default (the
Rook, Mug, Pawn and Vase checks all pass with it).

### Double the resolution (2026-12-02, after the trimmed grids)

Suggested by the user: build at half the edge length and reduce afterwards if needed. With `GEODE_QUAD_CLIP=1` the finer
mesh is better in every file: the cut cells and the seams are a smaller share of the surface, so the triangles fall from
about 12 to 5 percent and the surfaces are crisp. Nothing reduces it yet (a quad coarsening would remove every other edge
ring; the cut cells at the seams make that hard).

| File | Edge | Quads | Triangles | Open | Used 3+ times |
|---|---|---|---|---|---|
| Rook | 0.15 / 0.075 | 1144 / 4821 | 157 / 255 | 0 / 72 | 0 / 0 |
| Mug | 0.15 / 0.075 | 996 / 4043 | 88 / 155 | 0 / 39 | 0 / 0 |
| Pawn | 0.15 / 0.075 | 528 / 2236 | 94 / 199 | 0 / 24 | 0 / 0 |
| Vase | 0.15 / 0.075 | 1229 / 5157 | 116 / 246 | 0 / 0 | 0 / 0 |
| Vase02 | 0.06 / 0.03 | 1428 / 5550 | 276 / 423 | 62 / 333 | 48 / 47 |

The few open edges at the finer size are mid-size loops (20 to 50 corners) that the fill still refuses (a crown's notches, a
group of loops whose fill has an edge over six quads long).

Changes made along the way: `border_loops` is deterministic now (the result used to change from run to run with the hash
order, 332 against 604 triangles on Vase02); small loops (up to 8 corners, `GEODE_SMALL_LOOP`) are closed on their own right
after the seams, before the fill groups loops that face each other (open edges 138 to 45, triangles 334 to 269, thin 77 to
30), skipping a loop whose chord is already an edge; `bridge_strip` (`GEODE_QUAD_BRIDGE=1`, off) bridges any two loops that
lie side by side by dynamic programming over the rungs, with rows for a wide gap, as a fallback to `loop_strip`: it made no
difference on these files yet.

What is left on Vase02 is the handle: the wall around each end of the tube is cut into a hole whose border faces the tube's
cut end, and the fill makes a fan of triangles between them (a collar of fins); and about 48 edges used three times and 50 that
run the same way twice around the tops of the lower window pockets (at y 0.03, radius 0.45), which come from the patches
themselves (two faces of one box's wall run an edge the same way there), not from the weld or the fill.

### The projection snap (2026-12-02)

Spotted by the user on the handle: wall corners next to the handle jumped onto the handle or the far wall when they were
projected onto the surface. The cause is the projection itself: the plain projection (up to eight full Newton steps along the
gradient) next to a thin shell can land on the other side of it; 312 corners of the neck's wall near the handle moved by up to
0.23, one of them from z +0.06 to z -0.09, across the neck. With trimmed grids each corner is now also moved in small steps
(`project_near`, at most a quarter of an edge each, giving up beyond twice the larger of the tolerance and the edge), and where
that lands more than 0.05 (or 0.3 edge) from the plain projection the small-step result is used. Vase02 at 0.03 goes from 423 to 323
triangles, thin ones from 71 to 19, faces turned in from 50 to 13; at 0.06 the handle is whole with its arch and its lower end.

Things tried for the handle that did not help (so they are not in the code): moving a corner along its own shape's normal when
the nearest-surface move is sideways (misfires at every rim, such as the funnel's top cap); dropping faces the projection
stretches (carves the flare out); deciding burial from what the rest of the assembly makes without the shape (a deboss or an
emboss acts on the shape too, so the area grows to 111 to 126 percent); calling a point visible when the whole's surface is
within the tolerance (patches overlap, 113 to 115 percent). What does explain half the tube being clipped: the handle's two ends
are inside the neck's own cylinder, which a deboss carves away, so the burial test (own surfaces of the other shapes) clips tube
cells that are really in the open. Not solved.

What is still wrong on the fine Vase02 is a web of long triangles between the handle's arch and the neck, and about 40 edges used
three times around the lower window pockets' tops.

### The web at the handle (2026-12-02, later)

Cause found: the long triangles between the handle's arch and the neck are not a fill. They are cells of the neck's own
cylinder wall that sit beside the tube (the cylinder's own surface is where the handle leaves the wall, 0.34 out) and are
kept because the whole's surface is within the tolerance there. The deboss carves the neck in to 0.2, so three corners of such a
cell project in to the waist and the fourth lands on the tube: a quad 0.17 long (listed by `GEODE_QUAD_MOVE`-style prints in the
history of this file; in the mesh as 88 faces with an edge over 0.1 at edge 0.03). Options, all off by default:

- `GEODE_EDGE_STRETCH=k`: drop a face when an edge is more than k times longer after the projection (and 0.5 edge). At
  k = 3 and edge 0.03 the web is gone and the arch and the wall around it are clean, but the flare loses cells too (its
  cells stretch the same way) and a band round the neck is left open.
- `GEODE_SNAP_DROP=1`: drop a face when a corner's projection lands closer to another added shape's own surface than to its
  own (and moved more than 0.3 edge). It leaves the flare alone. Vase02 at 0.06: 0 edges used three times and 0 that run the
  same way twice (was 42 and 44), thin 23 (37), triangles 228 (265), but 91 percent of the area and 52 open edges: the faces
  beside the tube are left to the fill, which does not close them.
- `GEODE_FILL_INWARD=f` (refuse a fill whose triangles face in over the share f), `GEODE_FILL_WORST=w` (refuse one that
  floats w edges from the surface), `GEODE_FILL_RING=n` (refuse one with a polygon over n corners): with edge stretch 3 at
  0.03 the fill otherwise caps the handle's lower end with 283 triangles that face into the body; `GEODE_FILL_RING=200` stops
  that and leaves the end open.
- `GEODE_ORIENT_EACH=1`: turn each face by the surface's outward direction instead of propagating through the mesh. Faces
  turned in drop (13 to 11 at 0.03) but edges that run the same way twice go from 40 to 131, so neither is right; the
  propagation flips whole pieces when the mesh is not one manifold (905 faces turned in at 0.03 with the snap drop).
- `GEODE_QUAD_BRIDGE=1` now takes gaps up to 12 edges wide and bridges the handle's lower end, but puts faces inside the
  body (105 percent of the area, 119 hidden), so it needs a check that the strip lies on the surface.

Where it stands: with the defaults Vase02 has the handle and a web; with edge stretch 3 and the ring cap it has a clean handle and
open bands. What is missing is a way to cover the fillets and bands that those options leave open with quads that follow the
rings of the neck: a bridge that checks the strip lies on the surface, between the funnel's lower ring and the neck.

### Automatic choice (`GEODE_QUAD_AUTO=1`), 2026-12-02

The neck bands are closed by the paving rows and zipping (`GEODE_QUAD_FILL=pave`) on top of the trimmed grids and the
options for the handle; the band between the funnel's lower ring and the neck, 0.24 tall (8 rows at edge 0.03), comes out as
rings of quads that follow the neck. Paving is worse than the usual fill on Rook and Mug at 0.15 (12 and 6 open edges), so
`GEODE_QUAD_AUTO=1` runs both and keeps the one with the lower defect count (`defects`: twice the open edges, five times the
edges used three times, twice the edges run the same way twice and the faces hidden, once the faces turned in, half the thin
triangles). It also turns on the trimmed grids, the edge stretch limit 3 and the fill ring cap 200, and closes what is still
open, not too big and lying on the surface (up to 80 corners) at the end.

| File | Edge | Quads | Triangles | Open | Used 3+ times | Chosen |
|---|---|---|---|---|---|---|
| Rook | 0.15 / 0.075 | 1144 / 4817 | 157 / 221 | 0 / 44 | 0 / 2 | usual / usual |
| Mug | 0.15 / 0.075 | 996 / 4046 | 88 / 148 | 0 / 0 | 0 / 0 | usual / paving |
| Pawn | 0.15 / 0.075 | 528 / 2236 | 94 / 207 | 0 / 0 | 0 / 0 | either / either |
| Vase | 0.15 / 0.075 | 1229 / 5157 | 116 / 246 | 0 / 0 | 0 / 0 | either / either |
| Vase02 | 0.06 / 0.03 | 1431 / 5560 | 281 / 293 | 44 / 165 | 42 / 38 | usual / paving |

Vase02 at 0.03: the vase is one continuous surface (funnel, neck, body, the windows, the handle with its arch). What is left is
the two ends of the handle (about 165 open edges, ragged fins) and about 38 edges used three times around the tops of the
lower window pockets.

### The handle's inner side (2026-12-02, after the user's note)

The user saw the inner side of the handle torn and said the vertices should look for the surface in both directions and take
the closest, not the first one in one direction (which can be the next surface over). Two changes, both in the automatic mode:

- `project_safe`: the projection moves in small steps of the distance read at the point along the **unit** gradient, instead of
  full Newton steps (which divide by the gradient's length; in a blend that is not 1 and a step can overshoot to the far
  wall). Open edges on Vase02 at 0.03 go from 165 to 63.
- Strip faces that float are left out (`GEODE_STRIP_OFF`, half an edge in the automatic mode). That was the web across the
  handle's opening: the ring strip round the neck is built as a full circle, and where the handle leaves the neck the strip
  crossed the opening. In the field the opening is almost zero (the blend of the deboss makes it under 0.05 deep over a gap
  0.14 wide), so the tolerance checks on the fill do not see that it is empty; the strip's faces' middles do (64 of 376 hidden).

I also tried what the user described literally, a search along the shape's own normal both ways to the closer crossing
(`GEODE_BOTH=1`): it is worse on Vase02 (the flare's cells then stretch, 632 triangles, 375 open edges), so it stays off.

Result of the automatic mode now: Rook, Mug, Pawn and Vase close with 0 open edges and 0 bad edges at both sizes (Rook at 0.075
too, which had 44 open). Vase02 at 0.03: 5475 quads, 337 triangles, 90 open edges, 51 edges used three times, the handle whole
with its opening clear. What is left: a narrow slit along each side of the tube where it meets the neck, the ragged ends of the
handle, and the three-face edges at the tops of the lower window pockets.

### The slits beside the tube (2026-12-02)

After paving two border loops of 17 and 18 corners were left, one along each side of the tube where it meets the neck (a
slit a few edges wide). The last-resort fill (loops up to 80 corners, `fill_loops_on_surface`) refused them because the fill
lay more than half an edge off the surface: the slit is on the fillet from the wall to the tube, so a flat fill of it sits up to
about 0.7 edge off. The limit is 0.8 edge now (`GEODE_LEFTOVER_OFF`). Vase02 at 0.03: open edges 90 to 55, area 97 to 99
percent, and the wall around the tube is continuous; the other files are unchanged (0 open and 0 bad edges at both sizes).

What is left on Vase02 at 0.03: the ragged ends of the handle (fins where it meets the neck at the top and the body at the
bottom), 51 edges used three times around the tops of the lower window pockets, and 55 open edges, mostly at the handle's ends.

### Intersect shapes and groups: the stone lantern (2026-12-02)

`StoneLantern.sdf` (three layers: a roof, a body, legs) uses intersect shapes and groups, which the trimmed grids refused (they
fell back to the old rule and made a mess of the legs: 2703 quads and 1635 triangles). The burial test (`margin`) now follows
the tree: at each level the siblings combine in order, so a node is seen outside the material the earlier siblings make
(that material is built sharply, in order: add takes the smaller distance, subtract the larger of its negative, intersect the
larger), clear of the added and subtracted siblings after it and inside the intersecting ones after it; a subtracting or
intersecting node is seen inside that material instead. A group is one node at its level (`LayerField::node_modes`,
`node_distance` of the group's path), so a cube intersecting inside the legs' group clips only that group. Each layer is one
assembly; `GEODE_ASSEMBLY=n` picks it in the test.

At edge 0.08, run with `GEODE_QUAD_AUTO=1`, about 12 seconds in all:

| Layer | Quads | Triangles | Open edges | Used 3+ times |
|---|---|---|---|---|
| Roof | 2416 | 140 | 64 | 0 |
| Body | 3408 | 125 | 55 | 0 |
| Legs | 7800 | 812 | 104 | 42 |

The three together read as the lantern: the finial, the roof slab, the body with its round window, the collar, the dome and
arch with the four feet and the bar between them. Missing: the roof's four curved corners (the carve with a radial repeat), because
shapes with repeats or mirrors have no grid of their own (they are covered only by the other shapes' cells being projected onto
the carved surface). The legs have 189 thin triangles. The simple files and Vase02 are unchanged to within noise (Vase02 at 0.03:
5518 quads, 368 triangles, 98 open edges against 5486, 346 and 55 before).

### In the app (2026-12-02)

Since 2026-12-03 this is the node's `Patches` method; the default is field-aligned (`docs/field-aligned-quads-plan.md`).

A **Quad Mesh** node in the Mesh graph's add menu (`NodeKind::QuadMesh`, `sdf_quads::QuadMeshParams`): no inputs, a mesh output.
Its panel has the `.sdf` file (Browse), the layer (when the file has several) and the **edge length** of the quads in the file's
units. Every visible layer (or the one picked) is meshed with the automatic mode (`sdf_quads::mesh_file`) in its assembly's frame
and placed by the layer's own placement. The result goes down the graph as triangles (a quad is two, a polygon of five or more is
fanned), each turned to face where the field rises, so a Mesh output with `quads: true` pairs them back and writes the quads.
It has the preview eye like Remesh. The field view (the ray marched picture beside the mesh) is hidden in a graph without a
Remesh node. `examples/Specs/Quad-vase.spec.json` builds a graph for it (Vase.sdf, edge 0.1: 2900 quads and 200 triangles, 0.4 s;
Vase02 at 0.04: 3387 quads and 760 triangles, 4.6 s).

(An earlier version of this was a mesher choice on the Remesh node, which needs a field in and only worked with a Load SDF
straight on it; it was taken out for this node.) Not covered: shapes with repeats or mirrors (no grid of their own), a UV unwrap
straight from the result has not been tried, and the handle of Vase02 has holes where the tube meets the neck (a viewer paints
the inside of the far wall red through them).

The pave and weld experiments above are superseded by this, and stay in the code off by default.

## Ideas not yet tried

- Snap the boundary corners of two patches onto the seam curve and merge their polylines (T-corners become triangles or
  pentagons) instead of filling a strip between them.
- Fill a gap from the dual contouring mesh and conform its border to the patches.
- Grids aligned to every coaxial shape, not only spheres on a cylinder's axis; per-shape ring counts that match at joins.

## Status and handoff (2026-12-02)

Out of date: the quad code is now the Quad Mesh node, and the work has moved to its Shape patches method. See "Current
state" in `docs/shape-quads-plan.md`. What follows is the state of the first spike.

The goal (Vase02: mostly quads, edge loops following the SDF shapes, no thin, hidden or flipped triangles) is **not met**.
Everything is committed and pushed; the quad code is a standalone spike (`src/sdf_quads.rs`, test `quad_spike_a_file`) and is
not wired into a Mesh graph node. Mesh preview work (`src/mesh_gpu.rs`, preview eye on Remesh/Subdivide/Displace) is done and
separate from this.

Default path, edge 0.15 unless noted:

| File | Quads | Triangles | Open edges | Notes |
|---|---|---|---|---|
| Rook | 1311 | 220 | 0 | clean, 99% of reference area |
| Mug | 1006 | 110 | 0 | clean, 97% |
| Pawn | 550 | 124 | 6 | 8 overused, 38 inconsistent, 39 hidden (head sphere / collar) |
| Vase | about 1314 | 173 | about 25 | hole interior and base seam rough |
| Vase02 (0.06) | 1613 | 570 | about 200 | about 150 thin, about 78 inward, about 10 hidden, 94% area |

Why Vase02 is stuck: gap filling pairs whole loops, but the window rims face only part of a long seam loop, and the flare is
a wide gap with no surface of its own. That is structural, not a threshold. Next step I would take: build the seam into the
patches (both patches put boundary corners on the same seam curve, merge matching corners, put the rest on the other patch's
edges), instead of filling a strip afterwards. Other open items: chain-to-loop zipper for partial facing, Pawn folds, shallow
emboss/deboss as edge loops, linear repeats and prism/polygon brushes, a Mesh-graph node, optional external AutoRemesher node.

Before committing any change to the spike, re-check Rook, Mug, Pawn and Vase (Rook and Mug must stay closed with 0 bad edges).
The zipper and surface-fill experiments stay in the code, off by default (`GEODE_QUAD_FILL=zipper|surface`).
