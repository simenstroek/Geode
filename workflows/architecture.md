# Architecture

Buildings, bridges, walls and towns: separate built parts, at human scale. Read `AGENTS.md` first; this adds to it.

## Plan before modelling

- **Scale.** 1 unit = 1 m. Put 1.8 m people (a capsule and a head) in a `Scale` layer: at a door, on a roof or terrace, on a
  balcony. Check against them: doors 2.1 m or more, steps 15-20 cm high and 28-32 cm deep, rails and parapets about 1 m,
  windows from about 0.9 m above the floor, storeys 3-3.5 m. Ornament repeated at human size over a big building costs hundreds of
  shapes: use `repeat`, or carry it with noise, or leave it out; never draw it oversized to save shapes.
- **Layers are materials.** Decide them before the first shape, because each layer gets its own noise and a `sub` only cuts its own
  layer. A typical set: `Floor` (ground, paving), `Masonry` (socles, steps, copings, columns, stone props), `Plaster` (rendered
  walls), `Tile` (glazed or painted panels, domes), `Wood` (doors, shutters, beams, fences, furniture), `Metal` (finials, lamps,
  railings), `Water`, `Planting` (clipped, solid shapes), `Scale`.
- **Openings across layers.** Cut the opening in the wall's layer, then put the door leaf or shutter in its own layer inside the
  recess; a tiled frame is a slab in the tile layer with the same opening cut from it.
- **One plinth or floor per building** makes the parts read as a building on a site, and gives the edge where wear collects.

## Shapes

- Walls are boxes; arches are a box plus a lens (two cylinders intersected) for pointed arches, a box plus a cylinder for round
  ones, a circle wider than the opening and set higher for horseshoe arches. Make helpers (door, window, arch, parapet, wall)
  in the spec script so every house uses the same well-checked parts.
- Domes, onions, finials, urns, pots: the `lathe` brush. Ribs or melon lobes: thin `sub` slabs with a radial `repeat`.
- Rows (merlons, corbels, balusters, stars, slats): one shape with a linear `repeat`. Stacked rows stepping outward read as muqarnas
  or corbelling.
- A deep porch or vault behind a portal needs a roof over it: a block above the roofline carved by the same arch, or the sky shows
  through.
- Thin walls, rails and slats vanish at a coarse Remesh; keep rails at least about 6 cm thick, or keep them out of the meshed set.

## Textures (fit off, real units)

- **Stone and brick** on the parts that would be stone: socles, steps, copings, columns, lower storeys, retaining walls. A 3D
  `Bricks` pattern (`mode2d: false`) reads on faces in every direction; blocks about 0.5 x 0.25 x 0.5 m, joints 2-3 cm deep.
- **Plaster and adobe**: a faint trowel unevenness (1-2 cm, about 0.5 m across), edge wear from Surface Measure curvature times a
  clamped simplex (3-5 cm deep, patches about 30 cm), and wear concentrated low on the walls with a height mask (the bottom metre).
  Too much everywhere reads as rubble; check it in a close-up at a door.
- **Paving**: slabs 0.4-0.6 m, joints about 1.5 cm.
- **Glazed tile**: smooth; at most a few millimetres of lattice. **Wood**: grain stretched along the boards, a few millimetres.
- Vary houses in a group by colour, footprint, roofline and opening shape, not only by props.

## Checking

- Look at the whole (iso, colour and grey), then close-ups of each building at `--zoom` 2-3, then one human-scale close-up at a door
  (`--zoom` 6 or more). Judge the silhouette, the proportions against the people, whether the style reads, and whether the textures
  read at the size they are meant to.
