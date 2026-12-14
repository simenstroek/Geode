# Geology

Rock faces, cliffs, river banks, boulders and outcrops, as shapes in a scene (not a heightmap terrain; for those see the
Landscape graph in `AGENTS.md`). Read `AGENTS.md` first; this adds to it.

## Shapes

- Block the mass out with a few large boxes and spheres smoothly blended (`blend` about 0.3-0.6 m) and a slight tilt or two;
  avoid one big box. Cut ledges and shelves with `sub` boxes, add fallen boulders and wedges as separate blended shapes.
- Where built work meets rock (a bridge abutment, a wall footing), a masonry retaining wall in its own layer makes the join read.
- Keep the rock in its own layer (`Banks`, `Rock`) so it gets its own noise.

## Textures (fit off, real units)

- **Big first.** A broad, low-frequency bulge (features about 10-12 m across, up to about 1 m in or out) breaks the boxes;
  without it, any fine noise reads as foam or cauliflower on a large face.
- **Strata.** Horizontal bands about 1 m apart (a stripes/lines pattern) give sedimentary layering; a few centimetres of depth
  reads as seams, more as ledges.
- **Fine grain last**, small (a few centimetres): ridged cells or fractal Perlin.
- A single 3D rock noise at one scale over the whole mass is the common failure: it looks like foam at preview size.

## Checking

- Grey views first: the rock should read as layered, weathered mass from across the scene, and as rock (not foam) in a close-up.
