# Quad meshing of SDF assemblies: where it stands

Code: `src/sdf_quads.rs` (the spike), `src/polymesh.rs` (quad pairing and polygon OBJ), `Primitive` and `LayerField::primitives`
in `src/sdf_model.rs`. Run it on a file with

    NOISER_SDF=file.sdf NOISER_QUAD_EDGE=0.1 NOISER_QUAD_OUT=hull.obj cargo test quad_spike_a_file -- --ignored --nocapture

`NOISER_QUAD_PATCHES` writes the patches alone, `NOISER_QUAD_REF` the surface nets reference, `NOISER_QUAD_DEBUG=1` prints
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

- **Filling gaps from a surface nets mesh** (`NOISER_QUAD_FILL=surface`, `fill_from_surface`): keep the mesh triangles no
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

## Ideas not yet tried

- **Advancing-front zipper on a set of directed border edges.** Repeatedly take two facing border edges and add a quad (or an
  edge and a nearby corner and add a triangle), replacing the two edges by the two new ones; loops merge and split as they
  go; what is left are small holes. This is the structure the pairs-of-loops code is missing.

- Snap the boundary corners of two patches onto the seam curve and merge their polylines (T-corners become triangles or
  pentagons) instead of filling a strip between them.
- Fill a gap from the dual contouring mesh and conform its border to the patches.
- Grids aligned to every coaxial shape, not only spheres on a cylinder's axis; per-shape ring counts that match at joins.
