# Erosion modes

The Landscape graph's Erosion node is a family. The node menu offers `Erosion | Water`, `Wind`, `Droplet`,
`Stream Power` and `Thermal` as one entry (`Erosion`) until something is typed, like `Math | Divide`. Strata, Flow and
Coast are nodes of their own; underneath they are Erosion nodes too (`ErosionKind`), like Blur and the learned nodes, so
they share caching, ordering and the maps they leave. Each newer mode keeps its settings in a struct of its own inside
the node (`thermal`, `droplet`, `stream`, `strata`, `flow_fill`, `coast`), and every row's setting key is its path in
the node's JSON (`droplet/density`), which the multi-node editing relies on.

## Pins

Input pins are one fixed list, and a mode has a prefix of it, so changing the mode of a node keeps the wires to pins both
modes have and drops the others:

| Pin | Water | Wind | Droplet | Stream Power | Thermal | Coast | Strata, Flow |
|---|---|---|---|---|---|---|---|
| Height | yes | yes | yes | yes | yes | yes | yes |
| Hardness | yes | yes | yes | yes | yes | yes | |
| Mask | yes | yes | yes | yes | yes | yes | |
| Rain | yes | | yes | yes | | | |
| Sediment | yes | | | | | | |

- **Hardness** (0 soft to 1 hard): the water mode dissolves hard ground down to 5% as fast and lets it stand up to 30
  degrees steeper than the angle of repose; wind lifts 90% less from it; droplets and stream power take a tenth of the
  cutting. A hard cliff face in the Thermal mode stands at `hard_repose_deg`. Loose sediment on hard ground erodes as
  easily as soft ground.
- **Mask** (0 to 1): scales how much erosion, deposition and sliding a cell takes. A pair of cells that exchange material
  (slides) use the smaller of the two, so no material is created.
- **Rain**: a multiplier per cell on the water (Water), on where droplets are born (Droplet) or on the drainage area
  (Stream Power).
- **Sediment**: loose ground already lying on the surface, in the height units (it is part of the height). It erodes
  first, and what the water lays down joins it, so the Sediment output of one erosion feeds the next.

Outputs of the five modes: Height, Flow, Deposition, Wear (0..1 maps; deposition and wear come from the height before and
after) and Sediment (the loose ground left, in the height units). Strata gives one Hardness map; Flow gives Height (sinks
filled), Flow and Water (the lakes); Coast gives Height, Deposition, Wear and Water (the sea's depth). The first four
outputs of an old node are where they always were.

With nothing connected to the new pins every mode computes what it did before they existed: the recorded results of the
default water, wind and thermal runs are checked to 1e-4 (`landscape_erosion`, `default_*_gives_the_recorded_heights`).

## Modes

- **Water**: the pipe model of Mei, Decaudin and Hu (2007) on the GPU, then slides. The two sediment buffers share one
  binding, so the material buffer fits within the 8 storage buffers every GPU has.
- **Wind**: saltation (lift, hop, settle) with a shadow behind higher ground, then slides.
- **Droplet** (`landscape_droplet`): particle erosion after Lague and Beyer, on the CPU, sequential and deterministic from
  the seed. The count is droplets per cell (default 0.1, one for every ten cells), so a setting does the same at every
  resolution. On a 512 x 512 mountain of 400 m relief the default changes the terrain by -19 m at the 1st and +27 m at
  the 99th percentile; at about 1 per cell it cuts through the base. 200 thousand droplets of 60 steps at 1024 x 1024 take
  1.7 s.
- **Stream Power** (`landscape_stream`, with `landscape_flow`): the implicit scheme of Braun and Willett (2013) as used by
  Cordonnier et al. (2016). Per step: uplift, priority-flood sink filling, steepest-descent receivers, the area drained
  (in m²), the implicit update `h = (h + F h_r) / (1 + F)` with `F = K A^m / L`, and hillslope diffusion. The border is
  the outlet and keeps its height. The erodibility K is per step, per m² of area to the power m, so the same K cuts deeper
  on coarser cells; the default (0.2) carves about 20 m valleys at 1 km, 40 m at 2 km and 100 m or more at 4 km. 40
  steps take 0.66 s at 512, 3.1 s at 1024 and 16 s at 2048 (`reroute_interval` 4 cuts that to a third).
- **Thermal**: only slides, at the repose angle for soft ground and a steeper one for hard.
- **Strata** (`landscape_strata`): layers by height, tilted by the dip, bent by noise; hard where the phase inside a layer
  is below `hard_share`.
- **Flow** (`landscape_flow`): priority-flood with epsilon (Barnes et al. 2014), multiple flow direction (Freeman) with
  `focus` as the exponent. 1024 x 1024 takes 0.1 s.
- **Coast** (`landscape_coast`): the sea is the cells at or below the Landscape's water level that connect to the border;
  waves cut the exposed shore (16 rays, so headlands retreat faster than coves) and lay the material down on the shelf,
  which then relaxes to the beach slope. Only material the waves laid down slides, so the relaxing does not dissolve cliffs.
  Volume is conserved. It reads the water level of the Landscape settings (in the heights' metres, like the other
  erosion thresholds, so turning "fit the height range" on makes it unpredictable too).

## Panels

Every row of the Landscape-graph panels is a label column and a field that fills the rest of the row (`props::param`,
`param_row`, `param_bool`, `param_choice`), so all fields have the same width, and every parameter has a tooltip.
