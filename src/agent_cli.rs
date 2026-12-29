//! Command-line tools for scripts and agents: look up what nodes exist (`--schema`), read a graph as a short name-based spec
//! (`--describe`), write one from such a spec (`--build`), check a file (`--validate`) and look at a result without opening the
//! app (`--preview`). They need no window; only `--preview` of a .noisegraph needs a GPU.
//!
//! The spec is plain JSON: `{"nodes": {"name": <node>, ...}, "edges": [["from", "to", port], ...]}`. A node is written like in a
//! .noisegraph file (`"Separate"`, `{"Float": 2.0}`, `{"Noise": {"scale": 4}}`), and any setting left out keeps its default.
//! An edge is `[from, to, input port]`, or `[from, to, input port, output port]` for nodes with several outputs.

use crate::graph::{Edge, Graph, NodeKind};
use crate::graph_params::{CurveMode, MathOp, NoiseKind, PatternKind};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Every node kind: its name, one example with all settings at their defaults, and what it does. Keep in step with `NodeKind`
/// (a test checks that every variant is listed).
fn catalogue() -> Vec<(&'static str, NodeKind, &'static str)> {
    use NodeKind as K;
    vec![
        ("Float", K::Float(0.0), "A number. Output: the number."),
        ("Vec3", K::Vec3([0.0; 3]), "A vector. Output: the vector."),
        ("Math", K::Math { op: MathOp::ALL[0], a: 0.0, b: 0.0, c: 0.0 }, "Maths on inputs a, b (and c: the blend width for smooth min/max, the third operand for ternary ops). Unconnected inputs use the stored a, b, c. `op` is one of the MathOp values."),
        ("Remap", K::Remap { vals: [0.0, 0.0, 1.0, 0.0, 1.0], clamp: false }, "Maps input 0 from [from min, from max] to [to min, to max]. Inputs: value, from min, from max, to min, to max (defaults in `vals`)."),
        ("Separate", K::Separate, "Splits a vector into X, Y, Z (output ports 0, 1, 2)."),
        ("Combine", K::Combine { vals: [0.0; 3] }, "A vector from X, Y, Z inputs (defaults in `vals`)."),
        ("Random", K::Random { vals: [0.0, 1.0], seed: None }, "A random number between min and max, the same everywhere (from the global seed and the node id, or `seed`)."),
        ("Mix", K::Mix { vals: [0.5, 0.0, 1.0], clamp: true }, "Blends A into B by factor. Inputs: factor, A, B."),
        ("Curve", K::Curve { points: vec![[0.0, 0.0], [1.0, 1.0]], mode: CurveMode::Linear }, "A function of input 0 drawn through `points` [x, y]; `mode` is a CurveMode value."),
        ("Grid", K::Grid { counts: [4.0; 3], corners: false, cubic: true, amount: 1.0 }, "Distance to the nearest cell centre of a regular grid, scaled to -1..1. Input 0: position (default: world position)."),
        ("Pattern", K::Pattern(Default::default()), "A regular pattern (bricks, honeycomb, gyroid, ...); `kind` is a PatternKind value. Input 0: position."),
        ("Position", K::position(), "The world position, relative to `origin`, along axes turned by `rotation` (degrees about X, then Y, then Z), each axis multiplied by inputs X, Y, Z (`scale`, default 1; so 1 unit of the result is 1/scale long). Feed it to other nodes' position input."),
        ("Radial", K::Radial(Default::default()), "Position in cylindrical or spherical coordinates. Input 0: position."),
        ("Mask", K::Mask { name: "mask".into() }, "Landscape tab: the terrain map `name` (a painted mask today; shown as Map in the app), 0..1, at the position. Input 0: position."),
        ("Slope", K::Slope { scale: 1.0 }, "The slope in degrees of the input field over x and y."),
        ("Heightmap", K::Heightmap(Default::default()), "Landscape tab: an image (PNG or EXR) as terrain, read at the position (x and y across the terrain, 0 to 1), in the graph's units. A PNG the Landscape tab exported (with its .json beside it) returns in metres; another PNG is 0..1 of the height setting; `scale` and `offset` adjust it; relative paths are looked for next to the project. Shrunk to 2049 a side at most. Input 0: position."),
        ("Stamp", K::Stamp(Default::default()), "Landscape tab: an .sdf shape (`file`, relative to the project) pressed into the terrain height at input 0, seen from above (the shape's -Y; .sdf is Y-up). `size_m` is the widest side of its box in metres, `height_factor` stretches its height, `center` is its middle across the terrain (0..1), `rotation_deg` turns it. `mode`: Add (stands on the ground), Max (rises out of it where it covers), Cut (carves it). Caves and overhangs stay in the Mesh graph."),
        ("TerrainLayer", K::TerrainLayer { name: "rock".into() }, "Mesh graph: the terrain's paint layer `name` (a weightmap the Landscape tab wrote; list it in the terrain Load Mesh node's `maps`) at the position (field units), 0..1. Wire it to a Bake node's extra inputs to write per-chunk layer weights, or to Math nodes. Scatter's `density_map` takes the same name. Input 0: position."),
        ("Terrace", K::Terrace { steps: 8.0, sharpness: 4.0 }, "Steps input 0 (a height) into `steps` terraces per unit: flat treads, risers as sharp as `sharpness` (1 gentle, 10 nearly a staircase). Add noise before it for wobbly strata, or Mix it with the original height."),
        ("Craters", K::Craters(Default::default()), "Craters over the position (x and y across the terrain, 0..1): a bowl `depth` deep with a raised rim (`rim` of the depth) in each of `cells` x `cells` cells that has one (`density`), sizes between `size` (fractions of half a cell). Add the output to a height. Input 0: position."),
        ("Select", K::Select { lo: 0.0, hi: 1.0, soft: 0.1 }, "Landscape tab: 1 where input 0 lies between `lo` and `hi`, falling smoothly to 0 over `soft` beyond either end. Wire a height, a slope (degrees) or a map in; feeds a Layer."),
        ("Layer", K::Layer(Default::default()), "Landscape tab output: a paint layer named `name` (preview `color` as 0..1 RGB) whose weight is input 0 (0..1). Exports normalise all layers to sum to 1 per cell and write one 8-bit weightmap each."),
        ("Erosion", K::Erosion(Default::default()), "Landscape tab only: erosion of input 0 (the height) on the terrain's working grid. `kind`: Water (hydraulic and thermal), Wind (dunes), or Generate (a new terrain of type `detail_type`, one of alpine, desert, badlands, hills, volcanic, karst, coastal (real lidar) or craters, fantasy, rocky, icelandic (Gaea-made), the input only a suggestion: `gen_strength` 0..1, default 0.8: 0 gives the input back, 0.5..0.9 keeps its layout redrawn as faceted terrain, 1 keeps only its mean height and relief; `gen_steps` (16) and `gen_guidance` (2); made at about 4 m cells (256-cell tiles, blended, up to 16 km) and resampled to the grid, about a second per square km; follow it with Droplet or Thermal erosion for fine detail; the UI shows this kind as its own node, Learned Terrain). Blur (a Gaussian, `blur_m` its radius in metres: softens hard edges, the UI shows this kind as its own node, Blur). Droplet (particle erosion, sharp gullies: `droplet`: `density` droplets per cell (default 0.1), `lifetime`, `inertia`, `capacity`, `erode`, `deposit`, `evaporation`, `radius_m`). StreamPower (large-scale stream power incision with uplift, valleys and drainage basins over kilometres: `stream`: `iterations`, `uplift_m`, `erodibility`, `area_exp`, `slope_exp`, `diffusion`, `reroute_interval`). Thermal (only slides: `thermal`: `iterations`, `repose_deg`, `hard_repose_deg`). Strata (a hardness map 0..1 from layered rock: `strata`: `layer_m`, `hard_share`, `dip_deg`, `dip_dir_deg`, `warp_m`, `warp_scale_m`, `sharpness`; its one output is the map; the UI shows this kind as its own node, Strata). Flow (fills sinks and works out the drainage: `flow_fill`: `fill_sinks`, `min_lake_m`, `focus`; outputs 0: height with the sinks filled, 1: flow, 2: water, the lakes' depth, 0..1; its own node, Flow). Coast (waves cut cliffs at the Landscape's water level and lay down beaches and a shelf: `coast`: `iterations`, `wave_energy`, `surf_height_m`, `shelf_depth_m`, `beach_slope_deg`; outputs 0: height, 1: deposition, 2: wear, 3: water, the sea's depth; its own node, Coast). Water, Wind, Droplet, StreamPower and Thermal take optional inputs after the height, in this order: 1 Hardness (0 soft .. 1 hard rock: it resists and stands steeper), 2 Mask (0..1: where erosion acts), 3 Rain (a multiplier per cell: rain, birth of droplets or precipitation), 4 Sediment (Water only: loose ground in the height units, from another erosion's Sediment output; it washes away first); Wind, Thermal and Coast have Hardness and Mask only. Output 0: eroded height (input's units); 1: flow, 2: deposition, 3: wear (0..1); 4: sediment, the loose ground left (height units; the modes above). `auto` reruns it when the input changes (Strata and Flow always do)."),
        ("Reroute", K::Reroute, "A waypoint on a wire; passes its input on."),
        ("NamedReroute", K::NamedReroute { name: "name".into(), color: None }, "The named end of a wire; read it with NamedRerouteUse."),
        ("NamedRerouteUse", K::NamedRerouteUse { name: "name".into() }, "Reads the NamedReroute with the same name."),
        ("Normal", K::Normal { flip: false }, "Unit gradient of the input field (low to high unless flipped)."),
        ("Noise", K::Noise(crate::graph_params::NoiseParams::default()), "Noise (`kind` is a NoiseKind value). Input 0: position. Output 0: value, output 1: displacement vector. Extra inputs drive scale/octaves/etc."),
        ("OutDensity", K::OutDensity, "The end of a .noisegraph: input 0 is the density. Exactly one is needed."),
        ("OutNormal", K::OutNormal, "Rarely needed: a custom normal for a .noisegraph. Without it normals come from the density."),
        ("OutColor", K::OutColor, "Optional colour output of a .noisegraph: a vector, 0..1 per channel as an image stores it. Exported as an RGB texture and in .geode and shader files, and shown on the surface in the preview."),
        ("LoadMesh", K::LoadMesh(Default::default()), "Mesh graph: a mesh file, a Landscape heightmap PNG, or a `.landscape` project (exported to a heightmap when the graph runs; the app's Load Landscape node sets `landscape`) as a field. Output 0: the field, 1: the mesh, 2: the position in its bounds (0 to 1 on each axis), 3: its vertex colour ((0, 0, 1) without colours); 2 and 3 are read at the nearest surface point. `unit_cm` = centimetres per field unit."),
        ("LoadSdf", K::LoadSdf(Default::default()), "A .sdf composition (from the SDF Composer) as a field, placed with `offset`/`size`/`snap`/`z_up`/`stamp`; `layer` (a layer name, empty for all) keeps only that layer, where it sits. Input 0: position. Output 0: distance, output 1: the shapes' colour (vector, RGB 0..1, as the Composer shows it)."),
        ("SplineTree", K::SplineTree(Default::default()), "A tree grown from `seed` (no leaves): roots, trunk and up to 4 `branches` levels as spline tubes (the SDF Composer's splines) joined by smooth blends (`blend` x branch radius), with 3D bark noise (`bark` x local radius, `bark_scale`). `preset` (Ash, Aspen, Oak, Pine, Willow, Bush, Cactus, Ivy): a spec that names one gets that preset's settings for every setting it leaves out. Ivy (`ivy.on`) grows vines instead of a tree: `ivy.starts` stems from the foot of the Shape input climb its surface one stem radius off it (`ivy.climb` pull up, `ivy.wander` degrees of random turning), branch sideways (`ivy.branching` shoots per stem) and keep clear of each other, and stop at `ivy.length` (x size) or where the surface ends (an overhang, the top); `ivy.radius` stem radius (x size). They grow in a box `size` wide and tall (fit: centred on `offset`; not fitted: x, z -1..1, y 0..2); with no shape they creep over the ground (y 0). Flow: 0 at a start, rising along the stems. Per level (`roots`, `trunk`, `branches[i]`): `count`, `start`, `length`, `length_rand`, `radius`, `taper`, `angle`, `angle_rand`, `gnarl`, `points`, `pull`, `top_short`. Placed like LoadSdf (`fit`, `size`, `offset`, `z_up`; Y up). Input 0: position. Input 1 (optional): a Shape field (a rock, a ledge: LoadSdf, primitives, noise) that the roots wrap around, one radius off its surface, draping over edges; the trunk's base stands on its surface under the trunk (it is baked once on a grid round the tree; the tree's output does not include it: union them in the graph). On the shape roots go on down it up to (1 + `root_drape`) x their length, split into `root_splits` thinner strands, and `root_grooves` (-1..1) steers them into grooves and hollows (+) or along ridges (-). With a shape there is no ground floor for the roots: union a plane into the shape for that. Output 0: distance, output 1: flow (length along the tree from the base over the trunk length; roots negative): add flow x a small number to a Position for a noise that stretches along the branches. Mesh it with Remesh."),
        ("ColorSelect", K::ColorSelect { color: [1.0, 0.0, 0.0], threshold: 0.1, softness: 0.05 }, "A mask from a colour: input 0 a colour vector (LoadSdf output 1, or LoadMesh output 3). Output 1 within `threshold` (RGB distance) of `color`, fading to 0 over `softness`."),
        ("Scatter", K::Scatter(Default::default()), "Scatter on Terrain: copies of a .sdf shape planted across a terrain by density/size/slope/elevation, or in a ring. Inputs: 0 the terrain field, 1 optional displacement for the copies."),
        ("ScatterSurface", K::ScatterSurface(Default::default()), "Scatter on Surface: copies of a .sdf shape on the surface of any field (barnacles on a rock), in cubic cells of `cell`, standing along the surface normal (`align`) or upright. Inputs: 0 the surface field, 1 optional displacement for the copies, 2 optional mask 0..1 read where each copy would stand (e.g. Normal of the surface -> Math Dot with a Vec3 -> Select for tops only; a LoadSdf -> Select for inside a shape; Position for a gradient; Math Multiply to combine)."),
        ("SurfaceMeasure", K::SurfaceMeasure { unit: 0.0, radius: 0.02 }, "The surface of the input field (wire the Load Mesh field, not the displaced one), measured at its nearest point: output 0 mean curvature (positive where convex), 1 occlusion (1 open, towards 0 in creases), 2 thickness. `unit` field units are 1 (0: the radius of the first loaded mesh, as the Noise graph tab's mesh masks). `radius` (in units) is how far around curvature is measured: sharp edges read about 1 / radius (0: as fine as the field allows). Remap them into a displacement mask: Math Multiply the noise by the mask, then Subtract from the mesh field."),
        ("Blur", K::Blur { radius: 0.05 }, "Mesh graph: input 0 (a field) blurred, a Gaussian with `radius` field units as its standard deviation. The input is baked on a grid over the field's box and blurred there; needs a Load Mesh or Load SDF in the graph."),
        ("NoiseGraph", K::NoiseGraph(Default::default()), "A .noisegraph as a node. Output 1 is the colour of its OutColor (0..1, untouched by `amplitude` and `use`; an error when wired and the graph has none), for a Bake `color` input or an image input. Output 0 is its density. `use`: \"Displacement\" (default) gives minus `amplitude` x density in the mesh file's units, to add to a distance (positive density pushes the surface out); \"Value\" gives `amplitude` x density unchanged, for masks, Mix factors, ColorSelect-style masks, colours and Bake custom inputs (a 0..1 noise stays 0..1 at amplitude 1). `frequency` scales the position it reads. Input 0: position."),
        ("Remesh", K::Remesh { triangles: 100_000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, "Turns a field into a triangle mesh of about `triangles` triangles (default 5000). `mesher`: Adaptive (default; small even triangles where the surface bends), SurfaceNets, MarchingTets, DualContouring or DualContouringQuads (regular grids, faster; always closed for tets; sharp corners and creases for dual contouring; the Quads variant skips the simplifying so an OutMesh with `quads: true` writes all-quad OBJ). `auto_detail: true` scales `triangles` by the shape's complexity (measured on a coarse version without the fine noise; a sphere is 1, up to 4x more or 0.4x fewer), so each shape of a batch gets its own count. `symmetry`: `{\"mode\": \"X\", \"offset\": [0,0,0]}` (mode None, X, Y, Z, XY, XZ, YZ or XYZ) (default None) meshes only the positive half (quarter, eighth) of the field and mirrors it: exactly symmetric, closed, one point on each mirror plane, about as many triangles as asked; the field should be symmetric about the plane(s) (planes cross each axis at `offset`, in field units); not for terrain. Input 0: the field."),
        ("QuadMesh", K::QuadMesh(Default::default()), "An SDF file as a mesh of quads that follow its shapes (no inputs: `file` is read here, not a LoadSdf node). `edge` is the quads' edge length in the file's units; `layer` picks one layer by name (empty: the union of the visible ones). `method`: \"ShapePatches\" (default; the surface cut where shapes and faces meet and each piece filled with a grid; closed, quads with a few triangles, loops along the shapes' own edges; ignores `pure` and `patch_directions`; about a minute at 20k quads; fails with a message on a shape it cannot close; its faces reach an OutMesh wired directly to it; it marks the edges between patches, which Subdivide and Displace keep and AutoUv can use as islands) or \"FieldAligned\" (closed surface, mostly quads, loops guided by boxes, cylinders, spheres, splines and their intersection curves; corners next to a crease or rim are put onto it; `pure: true` splits everything into quads; `patch_directions`, default true, makes loops follow the older patch method's grids, cleaner at short edges). The older \"Patches\" method is off the list; a graph that has it still runs. Wire it to AutoUv or OutMesh (`quads: true` writes quads). Output 0: the mesh; output 1: the file's distance (the same layer, in the file's units, where the mesh is), a field for Bake, Displace and any field math, made without meshing."),
        ("AutoUv", K::AutoUv(Default::default()), "UVs for a mesh (input 0), by one of three methods chosen by two switches: neither set is Automatic (xatlas cuts the islands where the surface bends; `smoothing`, default 3, smooths the surface they are cut from, so use 0 on a clean quad mesh or anything with sharp edges; `absorb_tiny`; `relax`, default true, flattens each island again on the surface as it is and packs again, so smoothing does not bend them; `brute_force` is xatlas's own packing, used only with `relax` false), `patches: true` makes the patches of a QuadMesh with ShapePatches the islands (the mesh must still carry its patch borders: only QuadMesh, Subdivide and Displace keep them; it is an error otherwise; `join_patches`, default true, joins neighbouring patches that flatten together without overlap and within `max_stretch`, default 1.3, along a border that is at least `min_border` percent, default 10, of the boundary of each), and `planar: true` for a terrain chunk. `resolution` and `padding` set the atlas."),
        ("Bake", K::Bake(Default::default()), "Maps baked onto a mesh (input 0) from a field (input 1); one image output per map: the `channels` first, then one grey map per name in `custom` (a field 0..1 wired into inputs 2, 3...), then, when `color` names one, an RGB map from a colour (vector 0..1, e.g. LoadSdf output 1 times a shade) wired into the input after the custom ones (`input_names`/`output_names` list these pins, which exist only while `color` is set). One `color` map replaces the Separate + three custom maps + ImageCombine route (which still works)."),
        ("OutMesh", K::OutMesh(Default::default()), "Writes the mesh at input 0 to `folder`/`name`."),
        ("OutImage", K::OutImage(Default::default()), "Writes the image at input 0 to `folder`/`name`. A field wired into this or any other image input is baked first, limited to 0..1, by the Bake node whose maps are part of the same image (else the graph's only Bake): a number field as a grey map, a vector field as its RGB colour map (one per Bake)."),
        ("Subdivide", K::Subdivide(Default::default()), "More triangles from a mesh (input 0). `method`: Midpoint (every triangle in four, the surface kept), Smooth (Loop subdivision, rounds the surface) or EdgeLength (only edges longer than `edge_length`, in the mesh's units, are split until none is: even triangles, the surface kept). `levels` (1..8, each four times the triangles) for Midpoint and Smooth; `max_triangles` stops a run that would make more. Put it before a Displace."),
        ("Displace", K::Displace(Default::default()), "Moves the vertices of a mesh (input 0) by a field (input 1). A number field moves each vertex along its normal by (value - `midlevel`) * `amount`; a vector field (Combine, Position, Normal...) moves it by the vector * `amount`. `amount` is in the mesh's units. The mesh needs enough triangles for the detail, so wire a Subdivide before it."),
        ("TransferUv", K::TransferUv, "UVs of a mesh (input 1 from a LoadMesh's mesh output) carried onto another (input 0)."),
        ("ImageSplit", K::ImageSplit, "An image split into R, G, B, A grey images (outputs 0..3)."),
        ("ImageCombine", K::ImageCombine, "Four grey images (R, G, B, A inputs) combined into one. A field may go straight into a channel (see OutImage)."),
        ("ImageLevels", K::ImageLevels { scale: 1.0, offset: 0.0, invert: false }, "value * scale + offset, optionally inverted, clamped to 0..1."),
    ]
}

/// The name a node kind goes by in files and specs: its serde variant name.
fn kind_name(kind: &NodeKind) -> String {
    match serde_json::to_value(kind) {
        Ok(Value::String(s)) => s,
        Ok(Value::Object(m)) => m.keys().next().cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

fn names<T: serde::Serialize>(all: &[T]) -> Value {
    all.iter().filter_map(|v| serde_json::to_value(v).ok()).collect()
}

/// `--schema`: every node kind with its default settings, plus the enum values and the conventions that trip people up.
pub fn schema() -> Value {
    let nodes: Vec<Value> = catalogue()
        .into_iter()
        .map(|(name, kind, doc)| {
            // The pin names the editor draws (an edge is [from, to, input_port, output_port]); they follow the settings the sample has (a Math node's depend on its op, a Bake's outputs on its channels).
            // A Bake's colour pins exist only when `color` names a map: listed as if it did (named after the setting).
            let pins = match &kind {
                NodeKind::Bake(b) => NodeKind::Bake(crate::bake::Settings { color: "Colour".into(), ..b.clone() }),
                k => k.clone(),
            };
            let input_names: Vec<String> = (0..pins.input_count()).map(|p| crate::editor::input_label(&pins, p).to_string()).collect();
            let output_names: Vec<String> = (0..if pins.output_count() > 1 { pins.output_count() } else { 0 }).map(|k| crate::editor::output_label(&pins, k)).collect();
            json!({ "kind": name, "doc": doc, "inputs": kind.input_count(), "outputs": kind.output_count(), "input_names": input_names, "output_names": output_names, "default": serde_json::to_value(&kind).unwrap_or(Value::Null) })
        })
        .collect();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "nodes": nodes,
        "sdf": crate::sdf_spec::schema(),
        "enums": {
            "MathOp": names(&MathOp::ALL),
            "NoiseKind": names(&NoiseKind::ALL),
            "PatternKind": names(&PatternKind::ALL),
            "CurveMode": names(&CurveMode::ALL),
            "WorleyFeature": ["F1", "F2", "F2MinusF1", "CellValue", "Edges"],
            "WorleyMetric": ["Euclidean", "Manhattan", "Chebyshev"],
            "PatternOutput": ["Distance", "Shape", "CellValue"],
        },
        // Measured on 1024x1024 slices with the default settings (4 octaves); the full range is only reached rarely, so these are typical, not tight.
        "ranges": {
            "Noise": "Every kind stays within -1..1 (0..1 with normalize). Measured, normalize off: Perlin -0.5..0.56, Simplex -0.64..0.61, White -0.93..0.86, Blue -0.94..1, Worley F1 -1..1 (-1 at a feature point, rising with distance), F2 -0.67..0.63, F2MinusF1 -1..0.52, CellValue -1..0.9 (a flat value per cell), Edges -1..0.83 (-1 on the cracks between cells). With normalize on, each is that range mapped to 0..1 (Perlin 0.25..0.78, Simplex 0.18..0.8).",
            "Pattern": "Every output (Distance, Shape, CellValue) is within -1..1: Bricks, Checker, Stripes, Truchet, Honeycomb use all of it, Gyroid Distance -0.94..0.94, Gyroid Shape -1..0.77; Dimples Distance 0.33..0.99 on its slice; Fractal 0..1. `amount` multiplies it.",
        },
        "files": {
            ".noisegraph": "A graph ending in one OutDensity: a 3D field (density) from noise and maths.",
            ".meshgraph": "A graph that loads fields (LoadMesh/LoadSdf/Scatter/NoiseGraph), combines them with Math nodes (Add, Min, Max, SmoothMin), then Remesh -> AutoUv -> OutMesh (+ Bake -> OutImage).",
            ".sdf": "An SDF Composer file (shapes, booleans, layers). Edited in the app; Y-up. Referenced by LoadSdf and Scatter.",
            ".landscape": "A Landscape project: a heightmap graph, settings and painted masks.",
        },
        "notes": [
            "Spec format for --build: {\"nodes\": {name: node}, \"edges\": [[from, to, input_port, (output_port)]]}; settings left out keep their defaults.",
            "A mesh graph's field is in the units of its first LoadMesh (`unit_cm`); lengths on Scatter/LoadSdf are in those units.",
            "Terrain heightmaps are Z-up in the field; .sdf files are Y-up (set `z_up` on LoadSdf/Scatter to stand them up).",
            "Relative file paths in nodes are relative to the graph file's folder.",
            "Edges are [from, to, input_port, output_port]; each node lists `input_names` (in port order) and `output_names` (a node with one output has no choice; Noise, Pattern and Grid have Value and Displacement, LoadSdf Distance and Colour, Separate X, Y and Z, a Bake one per channel).",
            "A node may say \"cache\": n next to its kind ({\"Noise\": {...}, \"cache\": 0}): preview bakes its value on a tile (0 = automatic resolution); export ignores it. Only Noise, Math, Remap, Mix, Curve, Grid and Pattern nodes.",
            "OutImage writes `<folder>/<name>_<map>.<ext>` (map: normal_base, ambient_occlusion...; a `{map}` tag in the name puts it there instead; an empty name is the map alone); OutMesh writes `<name>.obj` (or .ply, .glb). One OutImage per map.",
        ],
    })
}

// ---- describe / build ---------------------------------------------------------------------------------------------

fn name_of(id: u32, kind: &NodeKind) -> String {
    format!("{}{}", kind_name(kind), id)
}

/// `--describe`: a graph as a spec (node names are the kind plus the node id).
pub fn describe(graph: &Graph) -> Value {
    // A node's label (the name it had in the spec it was built from) when no other node has it, else the kind plus the id.
    let labelled = |l: &str| graph.nodes.values().filter(|n| n.label.as_deref() == Some(l)).count() == 1;
    let name: std::collections::BTreeMap<u32, String> = graph.nodes.iter().map(|(id, n)| (*id, n.label.clone().filter(|l| labelled(l)).unwrap_or_else(|| name_of(*id, &n.kind)))).collect();
    let mut nodes = Map::new();
    for (id, n) in &graph.nodes {
        let mut v = serde_json::to_value(&n.kind).unwrap_or(Value::Null);
        if let (Some(c), Value::Object(m)) = (n.cache, &mut v) {
            m.insert("cache".into(), c.into());
        }
        nodes.insert(name[id].clone(), v);
    }
    let edges: Vec<Value> = graph
        .edges
        .iter()
        .map(|e| if e.from_port == 0 { json!([name[&e.from], name[&e.to], e.port]) } else { json!([name[&e.from], name[&e.to], e.port, e.from_port]) })
        .collect();
    json!({ "nodes": nodes, "edges": edges })
}

/// Fills in the settings a spec's node leaves out from the kind's defaults.
fn complete(node: &Value) -> Result<NodeKind, String> {
    let (name, given) = match node {
        Value::String(s) => (s.clone(), None),
        Value::Object(m) if m.len() == 1 => (m.keys().next().unwrap().clone(), m.values().next().cloned()),
        _ => return Err("a node is a kind name (\"Separate\") or {\"Kind\": settings}".into()),
    };
    let known: Vec<String> = catalogue().iter().map(|c| c.0.to_string()).collect();
    let mut sample = catalogue().into_iter().find(|c| c.0 == name).map(|c| c.1).ok_or(format!("unknown node kind {name} (known: {})", known.join(", ")))?;
    // A Spline Tree's preset fills in the settings the spec leaves out.
    if let (NodeKind::SplineTree(p), Some(preset)) = (&mut sample, given.as_ref().and_then(|g| g.get("preset")))
        && let Ok(preset) = serde_json::from_value(preset.clone())
    {
        p.apply(preset);
    }
    let base = serde_json::to_value(&sample).map_err(|e| e.to_string())?;
    let merged = match (base, given) {
        (Value::Object(mut b), Some(Value::Object(g))) => {
            let inner = b.get_mut(&name).and_then(|v| v.as_object_mut());
            match (inner, g) {
                (Some(inner), g) => {
                    for (k, v) in g {
                        if !inner.contains_key(&k) {
                            return Err(format!("{name} has no setting {k} (it has: {})", inner.keys().cloned().collect::<Vec<_>>().join(", ")));
                        }
                        inner.insert(k, v);
                    }
                }
                _ => return Err(format!("{name} takes a plain value, not an object of settings")),
            }
            Value::Object(b)
        }
        (_, Some(v)) => json!({ name.clone(): v }),
        (b, None) => b,
    };
    serde_json::from_value(merged).map_err(|e| format!("{name}: {e}"))
}

/// `--build`: a spec as a graph, laid out left to right.
pub fn build(spec: &Value) -> Result<Graph, String> {
    let nodes = spec["nodes"].as_object().ok_or("the spec needs a \"nodes\" object")?;
    let mut g = Graph::default();
    let mut ids = std::collections::BTreeMap::new();
    for (name, node) in nodes {
        // `"cache": n` next to the kind (preview only: 0 picks the resolution, export ignores it).
        let (node, cache) = match node {
            Value::Object(m) if m.len() == 2 && m.contains_key("cache") => {
                let mut m = m.clone();
                let n = m.remove("cache").and_then(|c| c.as_u64()).ok_or(format!("node {name}: \"cache\" is a whole number (0 = automatic resolution)"))?;
                (Value::Object(m), Some(n as u32))
            }
            _ => (node.clone(), None),
        };
        let kind = complete(&node).map_err(|e| format!("node {name}: {e}"))?;
        let id = g.add(kind, [0.0; 2]);
        g.nodes.get_mut(&id).unwrap().cache = cache;
        // The spec's name becomes the node's label (shown in the app, kept by --describe), unless it is the kind plus the id.
        if *name != name_of(id, &g.nodes[&id].kind) {
            g.nodes.get_mut(&id).unwrap().label = Some(name.clone());
        }
        ids.insert(name.clone(), id);
    }
    for (i, e) in spec["edges"].as_array().map(|a| a.as_slice()).unwrap_or(&[]).iter().enumerate() {
        let a = e.as_array().filter(|a| a.len() >= 3).ok_or(format!("edge {i}: expected [from, to, port] or [from, to, port, output port]"))?;
        let find = |v: &Value| v.as_str().and_then(|s| ids.get(s)).copied().ok_or(format!("edge {i}: no node named {v}"));
        let (from, to) = (find(&a[0])?, find(&a[1])?);
        let port = a[2].as_u64().ok_or(format!("edge {i}: the port must be a number"))? as usize;
        let from_port = a.get(3).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        if port >= g.nodes[&to].kind.input_count() {
            return Err(format!("edge {i}: {} has {} input(s), there is no input {port}", a[1], g.nodes[&to].kind.input_count()));
        }
        if from_port >= g.nodes[&from].kind.output_count().max(1) {
            return Err(format!("edge {i}: {} has {} output(s), there is no output {from_port}", a[0], g.nodes[&from].kind.output_count()));
        }
        let before = g.edges.len();
        g.connect_from(from, from_port, to, port);
        if g.edges.len() == before && !g.edges.iter().any(|x| x.from == from && x.to == to && x.port == port && x.from_port == from_port) {
            return Err(format!("edge {i}: {} cannot feed {} (the pin types do not match)", a[0], a[1]));
        }
    }
    layout(&mut g);
    Ok(g)
}

fn layout(g: &mut Graph) {
    let ids: Vec<u32> = g.nodes.keys().copied().collect();
    let mut depth: std::collections::BTreeMap<u32, usize> = ids.iter().map(|i| (*i, 0)).collect();
    for _ in 0..ids.len() {
        for Edge { from, to, .. } in &g.edges {
            let d = depth[from] + 1;
            if d > depth[to] {
                depth.insert(*to, d);
            }
        }
    }
    let mut rows = std::collections::BTreeMap::<usize, usize>::new();
    for id in ids {
        let d = depth[&id];
        let row = rows.entry(d).or_insert(0);
        g.nodes.get_mut(&id).unwrap().pos = [d as f32 * 230.0, *row as f32 * 120.0];
        *row += 1;
    }
}

// ---- validate -----------------------------------------------------------------------------------------------------

/// Problems with a file: `(errors, warnings)`.
pub fn validate(path: &Path) -> Result<(Vec<String>, Vec<String>), String> {
    validate_full(path).map(|(e, w, _)| (e, w))
}

/// `validate`, plus what a `.sdf` measures (bounds, counts), as info lines.
pub fn validate_full(path: &Path) -> Result<(Vec<String>, Vec<String>, Vec<String>), String> {
    let mut info = Vec::new();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = crate::portable::load_text(&text, path); // the same resolver a real load uses
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    match ext.as_str() {
        "sdf" => match crate::sdf_file::SdfFile::from_json(&text) {
            Ok(f) => {
                let (i, w) = crate::sdf_spec::analyse(&f);
                info = i;
                warnings.extend(w);
            }
            Err(e) => errors.push(e),
        },
        "landscape" => match serde_json::from_str::<Value>(&text) {
            Ok(v) => {
                for key in ["geode_landscape", "noiser_landscape", "graph", "settings"] {
                    if v.get(key).is_none() {
                        errors.push(format!("missing \"{key}\""));
                    }
                }
                if let Some(g) = v.get("graph").and_then(|g| g.as_str().map(String::from).or_else(|| Some(g.to_string()))) {
                    match Graph::from_json(&g) {
                        Err(e) => errors.push(format!("graph: {e}")),
                        Ok(graph) => check_landscape(&graph, v.get("settings"), path.parent().unwrap_or(Path::new(".")), &mut errors, &mut warnings),
                    }
                }
            }
            Err(e) => errors.push(e.to_string()),
        },
        "noisegraph" | "meshgraph" => {
            let g = match Graph::from_json(&text) {
                Ok(g) => g,
                Err(e) => return Ok((vec![e], warnings, info)),
            };
            check_graph(&g, ext == "meshgraph", path.parent().unwrap_or(Path::new(".")), &mut errors, &mut warnings);
        }
        _ => return Err(format!("{}: expected a .noisegraph, .meshgraph, .sdf or .landscape file", path.display())),
    }
    Ok((errors, warnings, info))
}

/// Landscape project checks: missing files, unwired Layer and Stamp nodes, and the fit setting that misleads them.
fn check_landscape(g: &Graph, settings: Option<&Value>, base: &Path, errors: &mut Vec<String>, warnings: &mut Vec<String>) {
    let exists = |file: &str| !file.trim().is_empty() && (Path::new(file).is_absolute() && Path::new(file).exists() || base.join(file).exists());
    for (id, n) in &g.nodes {
        if n.muted {
            continue;
        }
        match &n.kind {
            NodeKind::Heightmap(p) if !exists(&p.file) => errors.push(format!("Heightmap node {id}: the file \"{}\" does not exist (relative paths are looked for next to the project)", p.file)),
            NodeKind::Stamp(p) if !exists(&p.file) => errors.push(format!("Stamp node {id}: the file \"{}\" does not exist (relative paths are looked for next to the project)", p.file)),
            NodeKind::Layer(l) if g.input_from(*id, 0).is_none() => warnings.push(format!("Layer node {id} ({}) has nothing wired in: its weight is 0 everywhere", l.name)),
            NodeKind::Select { .. } | NodeKind::Erosion(_) | NodeKind::Terrace { .. } if g.input_from(*id, 0).is_none() => warnings.push(format!("{} node {id} has no input", kind_name(&n.kind))),
            _ => {}
        }
    }
    let fit = settings.and_then(|s| s.get("fit")).and_then(|f| f.as_bool()).unwrap_or(true);
    if crate::landscape::fit_misleads(g, fit) {
        warnings.push("\"fit\" is on: it rescales the terrain after Erosion, Stamp, Select and Layer nodes, so their heights and thresholds (in height units) are not the final metres. Set settings.fit to false for predictable heights".into());
    }
}

fn check_graph(g: &Graph, mesh: bool, base: &Path, errors: &mut Vec<String>, warnings: &mut Vec<String>) {
    let label = |id: u32| name_of(id, &g.nodes[&id].kind);
    let outs = g.nodes.iter().filter(|(_, n)| matches!(n.kind, NodeKind::OutDensity)).count();
    if !mesh && outs != 1 {
        errors.push(format!("a .noisegraph needs exactly one OutDensity (found {outs})"));
    }
    let sinks = g.nodes.iter().filter(|(_, n)| matches!(n.kind, NodeKind::OutMesh(_) | NodeKind::OutImage(_))).count();
    if mesh && sinks == 0 {
        errors.push("a .meshgraph needs an OutMesh or OutImage node, or running it writes nothing".into());
    }
    // A cycle: a node that can reach itself.
    let mut depth = std::collections::BTreeMap::<u32, usize>::new();
    for _ in 0..=g.nodes.len() {
        for e in &g.edges {
            let d = depth.get(&e.from).copied().unwrap_or(0) + 1;
            if d > g.nodes.len() {
                errors.push("the graph has a cycle".into());
                return;
            }
            let slot = depth.entry(e.to).or_insert(0);
            *slot = (*slot).max(d);
        }
    }
    if mesh && let Err(e) = crate::field_images::baked(g) {
        errors.push(e);
    }
    let connected = |id: u32, port: usize| g.edges.iter().any(|e| e.to == id && e.port == port);
    let needs: &[(&str, &[usize])] = &[("Remesh", &[0]), ("AutoUv", &[0]), ("OutMesh", &[0]), ("OutImage", &[0]), ("Bake", &[0, 1]), ("OutDensity", &[0]), ("Scatter", &[0]), ("ScatterSurface", &[0]), ("TransferUv", &[0, 1]), ("Subdivide", &[0]), ("Displace", &[0, 1])];
    for (id, n) in &g.nodes {
        let k = kind_name(&n.kind);
        if n.muted {
            continue;
        }
        if let Some((_, ports)) = needs.iter().find(|(name, _)| *name == k) {
            for p in *ports {
                if !connected(*id, *p) {
                    errors.push(format!("{}: input {p} is not connected", label(*id)));
                }
            }
        }
        // A displacement-use Noise Graph is minus amplitude × density in file units: wrong where a plain value is meant.
        if let NodeKind::NoiseGraph(p) = &n.kind && p.use_ == crate::meshgraph::NoiseUse::Displacement {
            for e in g.edges.iter().filter(|e| e.from == *id && e.from_port == 0) {
                let value_input = match &g.nodes[&e.to].kind {
                    NodeKind::ColorSelect { .. } => true,
                    NodeKind::Mix { .. } => e.port == 0,
                    NodeKind::Bake(_) => e.port >= 2,
                    NodeKind::ImageCombine | NodeKind::ImageSplit | NodeKind::ImageLevels { .. } | NodeKind::OutImage(_) => true,
                    _ => false,
                };
                if value_input {
                    warnings.push(format!("{} feeds {} input {} as a value, but its `use` is Displacement (minus amplitude x density, in file units): set \"use\": \"Value\"", label(*id), label(e.to), e.port));
                }
            }
        }
        // Paint layers: the maps a terrain loads must be in its sidecar, and what reads them must be among them.
        if mesh {
            let terrain_maps = crate::codegen::terrain_maps(g);
            let asked = match &n.kind {
                NodeKind::TerrainLayer { name } => Some(name.as_str()),
                NodeKind::Scatter(p) if !p.density_map.is_empty() => Some(p.density_map.as_str()),
                _ => None,
            };
            if let Some(name) = asked.filter(|n| !terrain_maps.iter().any(|m| m == n)) {
                errors.push(format!("{}: the paint layer \"{name}\" is not among the terrain Load Mesh node's maps ({})", label(*id), if terrain_maps.is_empty() { "none".to_string() } else { terrain_maps.join(", ") }));
            }
            if let NodeKind::LoadMesh(p) = &n.kind && crate::landscape_field::is_heightmap(&p.path) && !p.maps.is_empty() {
                let known = crate::landscape_field::sidecar_layers(&crate::meshgraph::resolve_in(base, &p.path));
                for m in p.maps.iter().filter(|m| !known.iter().any(|(n, _)| n == *m)) {
                    errors.push(format!("{}: the heightmap's sidecar lists no paint layer called \"{m}\" (it has: {})", label(*id), known.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")));
                }
            }
        }
        let resolve = |p: &str| if Path::new(p).is_absolute() { PathBuf::from(p) } else { base.join(p) };
        let files: Vec<(&str, &str)> = match &n.kind {
            NodeKind::LoadMesh(p) => vec![("path", &p.path)],
            NodeKind::LoadSdf(p) => vec![("file", &p.file)],
            NodeKind::Scatter(p) => vec![("file", &p.file)],
            NodeKind::ScatterSurface(p) => vec![("file", &p.file)],
            NodeKind::NoiseGraph(p) if !p.detached || p.embedded.is_empty() => vec![("file", &p.file)],
            _ => vec![],
        };
        for (field, f) in files {
            if f.is_empty() {
                if !matches!(&n.kind, NodeKind::NoiseGraph(p) if !p.embedded.is_empty()) {
                    errors.push(format!("{}: {field} is empty", label(*id)));
                }
            } else if !resolve(f).exists() && !matches!(&n.kind, NodeKind::NoiseGraph(p) if !p.embedded.is_empty()) {
                errors.push(format!("{}: {field} {f} does not exist", label(*id)));
            }
        }
        if let NodeKind::OutMesh(p) | NodeKind::OutImage(p) = &n.kind
            && p.name.is_empty() {
                warnings.push(format!("{}: name is empty", label(*id)));
            }
        if !mesh && n.kind.input_count() == 0 && !matches!(n.kind, NodeKind::Float(_) | NodeKind::Vec3(_) | NodeKind::NamedRerouteUse { .. }) {
            warnings.push(format!("{} has no inputs", label(*id)));
        }
    }
    for id in g.nodes.keys() {
        let n = &g.nodes[id];
        let is_end = matches!(n.kind, NodeKind::OutDensity | NodeKind::OutNormal | NodeKind::OutColor | NodeKind::OutMesh(_) | NodeKind::OutImage(_));
        if !is_end && !g.edges.iter().any(|e| e.from == *id) && !matches!(n.kind, NodeKind::Reroute) {
            warnings.push(format!("{}: its output goes nowhere", label(*id)));
        }
    }
    for e in &g.exposed {
        match g.exposed_value(e) {
            Ok(_) => {}
            Err(err) => errors.push(format!("exposed {}: {err}", e.name)),
        }
    }
}

// ---- preview ------------------------------------------------------------------------------------------------------

/// `--preview FILE OUT.png [--size N] [--up y]`: a noise graph as a slice, a .sdf from the front, side and above, a mesh as shaded
/// views (Z is up unless `--up y`, which OBJ files from the SDF side usually are; a mesh graph takes it from its Load SDF).
pub fn preview(file: &Path, out: &Path, size: u32, y_up: Option<bool>, view: &SdfView) -> Result<String, String> {
    let mut note = String::new();
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let img = match ext.as_str() {
        "noisegraph" => {
            let (img, (lo, hi)) = preview_noise(file, size)?;
            note = format!("; values {lo:.3} to {hi:.3} (drawn black to white)");
            img
        }
        "meshgraph" => {
            let (img, text) = preview_mesh_graph(file, size, y_up, view)?;
            note = format!("; {text}");
            img
        }
        "landscape" => crate::landscape::preview_project(file, size)?,
        "sdf" => {
            let (img, text) = preview_sdf(file, size, view)?;
            note = format!("; {text}");
            img
        }
        _ if crate::meshformats::is_mesh_file(file) => preview_mesh(file, size, y_up.unwrap_or(false), view.texture.as_deref().map(Path::new))?,
        _ => return Err(format!("{}: --preview takes a .noisegraph, .meshgraph, .sdf, .landscape or a mesh file (.obj, .ply, .glb, ...)", file.display())),
    };
    img.save(out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(format!("wrote {}{note}", out.display()))
}

/// A mesh graph's field as the Mesh graph tab's field view draws it (ray marched, before any meshing): the field a Remesh,
/// Bake or Displace node reads, from the front, the side, above and at an angle. `tint` (a node's spec name or label, or
/// its kind plus id as --describe prints it) colours the surface by that node's value: blue 0, green 0.5, red 1, black
/// below 0, magenta above 1 (a colour node, or `a,b,c` three value nodes, is drawn as RGB instead); the note gives the value's range on the visible surface.
fn preview_mesh_graph(file: &Path, size: u32, y_up: Option<bool>, opts: &SdfView) -> Result<(image::RgbImage, String), String> {
    let (tint, node) = (opts.tint.as_deref(), opts.node.as_deref());
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut graph = Graph::from_json(&crate::portable::load_text(&text, file))?;
    crate::sdf_node::set_base(crate::sdf_node::MESH_GRAPH_BASE, file.parent());
    let find = |t: &str| graph.nodes.iter().find(|(id, n)| n.label.as_deref() == Some(t) || name_of(**id, &n.kind).eq_ignore_ascii_case(t) || id.to_string() == t).map(|(id, _)| *id).ok_or(format!("no node named {t} (spec names, labels, or the names --describe prints)"));
    // Without --up, the first Load SDF decides: a shape not stood up (z_up off) is Y-up in the field.
    let y_up = y_up.unwrap_or_else(|| graph.nodes.values().find_map(|n| if let NodeKind::LoadSdf(p) = &n.kind { Some(!p.z_up) } else { None }).unwrap_or(false));
    let node_id = node.map(find).transpose()?;
    // `--tint NAME` of a colour node, or `--tint r,g,b` of three value nodes, draws RGB; one value node draws a mask ramp.
    // A name may end in `:PORT` (a Load SDF's colour is `load:1`).
    let by_port = |t: &str| -> Result<(u32, usize), String> {
        let (name, port) = t.trim().rsplit_once(':').and_then(|(n, p)| Some((n, p.parse().ok()?))).unwrap_or((t.trim(), 0));
        Ok((find(name)?, port))
    };
    let named = tint.map(|t| t.split(',').map(by_port).collect::<Result<Vec<_>, _>>()).transpose()?.unwrap_or_default();
    let tints: Vec<(u32, usize)> = match named.as_slice() {
        [] => vec![],
        [(id, port)] if graph.output_type_at(*id, *port) == crate::graph::PortType::Vector => {
            let sep = graph.add(NodeKind::Separate, [0.0; 2]);
            graph.connect_from(*id, *port, sep, 0);
            (0..3).map(|c| (sep, c)).collect()
        }
        [t] => vec![*t],
        [a, b, c] => vec![*a, *b, *c],
        _ => return Err("--tint takes one node, or three value nodes r,g,b".into()),
    };
    let (device, queue) = crate::meshgraph::headless_gpu()?;
    let mut cache = crate::meshgraph::MeshCache::default();
    let mut quiet = |_: &str| {};
    let base = file.parent().map_or(PathBuf::from("."), |p| p.to_path_buf());
    let view = crate::meshgraph::Runner { device: &device, queue: &queue, cache: &mut cache, base, seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.view_tints(&graph, node_id, &tints)?;
    let (lo, hi) = view.bounds();
    // --focus (in the first Load SDF's file units when there is one) and --zoom: the same box moved onto the focus, the
    // camera backed off so nothing in front of it is cut, and the hit distance shrunk with the pixels.
    let focus = opts.focus.map(|p| {
        graph.nodes.values().find_map(|n| if let NodeKind::LoadSdf(l) = &n.kind { l.to_field(p) } else { None }).unwrap_or(p.map(|c| c as f32))
    });
    let zoom = opts.zoom.unwrap_or(1.0) as f32;
    let (lo, hi) = match focus {
        Some(f) => (std::array::from_fn(|a| f[a] - 0.5 * (hi[a] - lo[a])), std::array::from_fn(|a| f[a] + 0.5 * (hi[a] - lo[a]))),
        None => (lo, hi),
    };
    let radius = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max) * 0.5;
    let camera = |yaw: f32, pitch: f32, m: u32| {
        let mut c = crate::meshworkspace::ray_camera(lo, hi, [yaw, pitch, zoom], [m, m], !y_up);
        let back = 1.5 * radius;
        c.origin = std::array::from_fn(|a| c.origin[a] - c.direction[a] * back);
        c.t_max += 2.0 * back;
        c.hit /= zoom.max(1.0);
        c.gradient_step /= zoom.max(1.0);
        c
    };
    let n = size.clamp(64, 1024);
    // (yaw, pitch) of the Mesh graph tab's view: front (towards -Z for a Y-up field), side (from +X), top, iso.
    let views = [(0.0f32, 0.0f32), (-std::f32::consts::FRAC_PI_2, 0.0), (0.0, 1.5), (-0.75, 0.5)];
    let mut img = image::RgbImage::from_pixel(n * views.len() as u32, n, image::Rgb([24, 28, 36]));
    let mut range: Option<(f32, f32)> = None;
    for (k, (yaw, pitch)) in views.into_iter().enumerate() {
        let mut cam = camera(yaw, pitch, n);
        cam.clip = view.trace_box();
        for (i, p) in view.march(&cam, n, n).iter().enumerate() {
            if p[3] > 0.5 {
                let c = |v: f32| (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
                img.put_pixel(k as u32 * n + i as u32 % n, i as u32 / n, image::Rgb([c(p[0]), c(p[1]), c(p[2])]));
            }
        }
        let small = camera(yaw, pitch, n / 4);
        if let Some((a, b)) = view.tint_range(&crate::meshexport::MarchCamera { clip: cam.clip, ..small }, n / 4, n / 4) {
            range = Some(range.map_or((a, b), |(x, y)| (x.min(a), y.max(b))));
        }
    }
    let (lo, hi) = view.bounds();
    let size_text = format!("panels: front, side, top, iso; field bounds {:.3}..{:.3}, {:.3}..{:.3}, {:.3}..{:.3}", lo[0], hi[0], lo[1], hi[1], lo[2], hi[2]);
    let tint_text = match (tint, range) {
        (Some(t), Some((a, b))) => format!("; {t} on the surface: {a:.3} to {b:.3} (blue 0, green 0.5, red 1, black below 0, magenta above 1; a colour or three values are drawn as RGB 0..1)"),
        (Some(t), None) => format!("; {t}: no surface seen"),
        _ => String::new(),
    };
    Ok((img, format!("{size_text}{tint_text}")))
}

fn preview_noise(file: &Path, size: u32) -> Result<(image::RgbImage, (f32, f32)), String> {
    let graph = crate::portable::read_graph(file)?;
    crate::sdf_node::set_base(crate::sdf_node::NOISE_GRAPH_BASE, file.parent());
    let (device, queue) = crate::meshgraph::headless_gpu()?;
    let ev = crate::export::Evaluator::new(&device, &queue, &graph, 0)?;
    let n = size.clamp(16, 1024);
    let values = ev.eval(n, [0; 3], [n, n, 1], crate::export::Output::Density, Some((2, 0.0)));
    let (lo, hi) = values.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
    let span = (hi - lo).max(1e-9);
    let img = image::RgbImage::from_fn(n, n, |x, y| {
        let g = (((values[(y * n + x) as usize] - lo) / span).clamp(0.0, 1.0) * 255.0) as u8;
        image::Rgb([g, g, g])
    });
    Ok((img, (lo, hi)))
}

/// Which views `--preview` draws for a `.sdf` and what to mark in them.
#[derive(Clone, Default)]
pub struct SdfView {
    /// `all` (default: front, side, top and iso), or one of `front`, `back`, `side`, `top`, `iso`; several with commas.
    pub view: Option<String>,
    /// The name of a shape or group to tint orange, to see which one it is.
    pub highlight: Option<String>,
    /// Draw a `.sdf` in its shapes' colours.
    pub color: bool,
    /// A mesh graph's node whose value colours the field's surface.
    pub tint: Option<String>,
    /// A mesh graph's field node to draw instead of the one Remesh reads.
    pub node: Option<String>,
    /// An image drawn on a mesh through its UVs (a baked colour map).
    pub texture: Option<String>,
    /// The point the views centre on, in the `.sdf`'s units (a mesh graph: the first Load SDF's file units, else the field's).
    pub focus: Option<[f64; 3]>,
    /// Magnification about the focus (or the middle); none or 1 frames the whole shape.
    pub zoom: Option<f64>,
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
    v.map(|x| x / l)
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The tree path of the first node called `name` (any case) in the first layer's assembly.
/// The first shape or group called `name`, in any layer: that layer's name and the path in its tree.
fn find_node(file: &crate::sdf_file::SdfFile, name: &str) -> Option<(String, Vec<usize>)> {
    fn walk(nodes: &[crate::sdf_file::Node], name: &str, path: &mut Vec<usize>) -> bool {
        for (i, n) in nodes.iter().enumerate() {
            path.push(i);
            if n.name.eq_ignore_ascii_case(name) || walk(n.children(), name, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    file.layers.iter().find_map(|layer| {
        let mut path = Vec::new();
        walk(&file.assemblies.get(layer.assembly)?.shapes, name, &mut path).then(|| (layer.name.clone(), path))
    })
}

/// Orthographic views side by side, each sphere-traced and lit from the upper left, with an axis gizmo (x red, y green, z blue)
/// at the lower left and a scale bar (its length in file units is in the returned text) at the lower right.
fn preview_sdf(file: &Path, size: u32, opts: &SdfView) -> Result<(image::RgbImage, String), String> {
    use rayon::prelude::*;
    let sdf = crate::sdf_file::SdfFile::load(file)?;
    let fields = crate::sdf_model::layer_fields(&sdf);
    let scene = crate::sdf_model::file_scene(&fields, None);
    let (lo, hi) = scene.bounds.ok_or("the file has nothing to draw")?;
    let (lo, hi) = crate::sdf_spec::tight_bounds(&fields, lo, hi);
    let visible: Vec<&crate::sdf_model::LayerField> = fields.iter().filter(|f| !f.hidden).collect();
    let dist = |p: [f64; 3]| visible.iter().filter_map(|f| f.distance(p)).fold(f64::MAX, f64::min);
    let highlight: Option<(String, Vec<usize>)> = match &opts.highlight {
        Some(name) => Some(find_node(&sdf, name).ok_or(format!("no shape named \"{name}\" (names are case-insensitive; --describe lists them)"))?),
        None => None,
    };
    let owned_by_highlight = |p: [f64; 3]| -> bool {
        let Some((layer, path)) = &highlight else { return false };
        let best = visible.iter().filter_map(|f| f.distance(p).map(|d| (d, *f))).min_by(|a, b| a.0.total_cmp(&b.0));
        best.filter(|(_, f)| &f.name == layer).and_then(|(_, f)| f.owner(f.to_assembly(p))).is_some_and(|o| o.starts_with(path))
    };
    // `--color`: the colour of the shape that owns the point (the Composer blends colours across a join; this is the owner's own).
    let owner_colour = |p: [f64; 3]| -> Option<[f64; 3]> {
        let (_, f) = visible.iter().filter_map(|f| f.distance(p).map(|d| (d, *f))).min_by(|a, b| a.0.total_cmp(&b.0))?;
        let path = f.owner(f.to_assembly(p))?;
        let mut nodes = &sdf.assemblies.get(sdf.layers.iter().find(|l| l.name == f.name)?.assembly)?.shapes[..];
        let mut colour = None;
        for i in path {
            let n = nodes.get(i)?;
            colour = Some(n.color);
            nodes = n.children();
        }
        colour
    };
    let c = opts.focus.unwrap_or([0, 1, 2].map(|a| (lo[a] + hi[a]) * 0.5));
    // `far` keeps the camera and the march outside the whole shape; `r` is the half width of the picture.
    let far = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * 0.5 * 1.1 * if opts.focus.is_some() { 2.0 } else { 1.0 };
    let r = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * 0.5 * 1.1 / opts.zoom.unwrap_or(1.0);
    let n = size.clamp(64, 1024);
    // (name, right, up, toward the viewer). Front looks down -Z, side down -X, top down -Y.
    let iso_back = unit([0.62, 0.5, 0.62]);
    let iso_right = unit(cross([0.0, 1.0, 0.0], iso_back));
    let all: [(&str, [f64; 3], [f64; 3], [f64; 3]); 5] = [
        ("front", [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ("side", [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        ("top", [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ("iso", iso_right, cross(iso_back, iso_right), iso_back),
        ("back", [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
    ];
    let wanted = opts.view.clone().unwrap_or_else(|| "all".into());
    let mut views = Vec::new();
    for w in wanted.split(',') {
        let w = w.trim();
        if w == "all" {
            views.extend(all.iter().take(4).cloned());
        } else if let Some(v) = all.iter().find(|v| v.0 == w) {
            views.push(*v);
        } else {
            return Err(format!("unknown view \"{w}\" (all, front, side, top, iso, back; separate several with commas)"));
        }
    }
    let panels = views.len() as u32;
    let mut img = image::RgbImage::new(n * panels, n);
    let rows: Vec<Vec<[u8; 3]>> = (0..n)
        .into_par_iter()
        .map(|y| {
            let mut row = Vec::with_capacity((n * panels) as usize);
            for (_, right, up, back) in &views {
                for x in 0..n {
                    let (u, v) = ((x as f64 + 0.5) / n as f64 * 2.0 - 1.0, 1.0 - (y as f64 + 0.5) / n as f64 * 2.0);
                    let origin = [0, 1, 2].map(|a| c[a] + back[a] * far * 3.0 + right[a] * u * r + up[a] * v * r);
                    let dir = back.map(|b| -b);
                    let (mut t, mut hit) = (0.0, false);
                    for _ in 0..200 {
                        let d = dist([0, 1, 2].map(|a| origin[a] + dir[a] * t));
                        if d < r * 1e-3 {
                            hit = true;
                            break;
                        }
                        t += d.max(r * 1e-4);
                        if t > far * 6.0 {
                            break;
                        }
                    }
                    row.push(if hit {
                        let p = [0, 1, 2].map(|a| origin[a] + dir[a] * t);
                        let e = r * 2e-3;
                        let g = [0, 1, 2].map(|a| {
                            let (mut a_p, mut a_m) = (p, p);
                            a_p[a] += e;
                            a_m[a] -= e;
                            dist(a_p) - dist(a_m)
                        });
                        let len = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt().max(1e-12);
                        let light = unit([-0.5, 0.7, 0.5]);
                        let lit = ((g[0] * light[0] + g[1] * light[1] + g[2] * light[2]) / len).clamp(0.0, 1.0);
                        let s = 40.0 + 200.0 * (0.25 + 0.75 * lit);
                        if owned_by_highlight(p) {
                            [s.min(255.0) as u8, (s * 0.55) as u8, (s * 0.1) as u8]
                        } else if let Some(col) = opts.color.then(|| owner_colour(p)).flatten() {
                            col.map(|c| (c.clamp(0.0, 1.0) * s).min(255.0) as u8)
                        } else {
                            [s as u8, s as u8, s as u8]
                        }
                    } else {
                        [24, 28, 36]
                    });
                }
            }
            row
        })
        .collect();
    for (y, row) in rows.iter().enumerate() {
        for (x, px) in row.iter().enumerate() {
            img.put_pixel(x as u32, y as u32, image::Rgb(*px));
        }
    }
    // Axis gizmo and scale bar on every panel.
    let line = |img: &mut image::RgbImage, x0: f64, y0: f64, x1: f64, y1: f64, col: [u8; 3]| {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).ceil().max(1.0) as u32;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let (px, py) = ((x0 + (x1 - x0) * t).round() as i64, (y0 + (y1 - y0) * t).round() as i64);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1)] {
                let (qx, qy) = (px + dx, py + dy);
                if qx >= 0 && qy >= 0 && (qx as u32) < img.width() && (qy as u32) < img.height() {
                    img.put_pixel(qx as u32, qy as u32, image::Rgb(col));
                }
            }
        }
    };
    let magnitude = 10f64.powf((r * 0.8).log10().floor());
    let bar = [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * magnitude).filter(|b| *b <= r * 0.9).fold(magnitude, f64::max);
    for (i, (_, right, up, _)) in views.iter().enumerate() {
        let ox = (i as u32 * n) as f64;
        let (cx, cy, len) = (ox + n as f64 * 0.09, n as f64 * 0.91, n as f64 * 0.07);
        for (axis, col) in [([1.0, 0.0, 0.0], [230, 70, 70]), ([0.0, 1.0, 0.0], [90, 210, 90]), ([0.0, 0.0, 1.0], [80, 130, 240])] {
            let sx = axis[0] * right[0] + axis[1] * right[1] + axis[2] * right[2];
            let sy = axis[0] * up[0] + axis[1] * up[1] + axis[2] * up[2];
            line(&mut img, cx, cy, cx + sx * len, cy - sy * len, col);
        }
        let px = bar / (2.0 * r) * n as f64;
        line(&mut img, ox + n as f64 * 0.95 - px, n as f64 * 0.95, ox + n as f64 * 0.95, n as f64 * 0.95, [240, 240, 240]);
    }
    let names: Vec<&str> = views.iter().map(|v| v.0).collect();
    Ok((
        img,
        format!(
            "panels left to right: {}; axes at lower left (x red, y green, z blue, y is up); white bar at lower right = {} units; shape bounds x {:.2}..{:.2}, y {:.2}..{:.2}, z {:.2}..{:.2}",
            names.join(", "),
            bar,
            lo[0],
            hi[0],
            lo[1],
            hi[1],
            lo[2],
            hi[2]
        ),
    ))
}

/// Front, side and top of a mesh: a z-buffer with flat shading, enough to see its shape. Z is up.
/// `texture`: an image (a baked colour map) drawn on the mesh through its UVs, lit like the grey views.
fn preview_mesh(file: &Path, size: u32, y_up: bool, texture: Option<&Path>) -> Result<image::RgbImage, String> {
    let mut mesh = crate::meshformats::load(file)?;
    let texture = match texture {
        Some(t) => {
            if mesh.uvs.len() != mesh.triangles.len() {
                return Err(format!("{}: the mesh has no UVs to put --texture on", file.display()));
            }
            Some(image::open(t).map_err(|e| format!("{}: {e}", t.display()))?.to_rgb8())
        }
        None => None,
    };
    if y_up {
        for p in &mut mesh.positions {
            *p = [p[0], -p[2], p[1]];
        }
    }
    if mesh.positions.is_empty() {
        return Err("the mesh is empty".into());
    }
    let n = size.clamp(64, 2048);
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &mesh.positions {
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    let c = [0, 1, 2].map(|a| (lo[a] + hi[a]) * 0.5);
    let half = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max) * 0.5 * 1.05;
    // (screen x axis, screen y axis, depth axis, sign of x, sign of depth towards the viewer) for front (from -Y; for a
    // Y-up file from +Z, as the .sdf preview's front), side (from +X) and top (from +Z), not mirrored.
    let views = [(0usize, 2usize, 1usize, 1.0f32, -1.0f32), (1, 2, 0, 1.0, 1.0), (0, 1, 2, 1.0, 1.0)];
    let mut img = image::RgbImage::from_pixel(n * 3, n, image::Rgb([24, 28, 36]));
    for (vi, (ax, ay, az, sx, sz)) in views.into_iter().enumerate() {
        let mut depth = vec![f32::MIN; (n * n) as usize];
        let project = |p: [f32; 3]| ((((p[ax] - c[ax]) * sx / half) * 0.5 + 0.5) * n as f32, (1.0 - ((p[ay] - c[ay]) / half * 0.5 + 0.5)) * n as f32, p[az] * sz);
        for (ti, t) in mesh.triangles.iter().enumerate() {
            let p = t.map(|i| mesh.positions[i as usize]);
            let (a, b, cc) = (project(p[0]), project(p[1]), project(p[2]));
            let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
            let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
            let nrm = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
            let len = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2]).sqrt().max(1e-20);
            let light = [-0.5f32, 0.7, 0.5];
            let lit = ((nrm[0] * light[0] + nrm[1] * light[1] + nrm[2] * light[2]) / len / 0.99).abs().clamp(0.0, 1.0);
            let shade = (50.0 + 190.0 * (0.2 + 0.8 * lit)) as u8;
            let (x0, x1) = (a.0.min(b.0).min(cc.0).floor().max(0.0) as i32, a.0.max(b.0).max(cc.0).ceil().min(n as f32 - 1.0) as i32);
            let (y0, y1) = (a.1.min(b.1).min(cc.1).floor().max(0.0) as i32, a.1.max(b.1).max(cc.1).ceil().min(n as f32 - 1.0) as i32);
            let area = (b.0 - a.0) * (cc.1 - a.1) - (cc.0 - a.0) * (b.1 - a.1);
            if area.abs() < 1e-9 {
                continue;
            }
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((b.0 - px) * (cc.1 - py) - (cc.0 - px) * (b.1 - py)) / area;
                    let w1 = ((cc.0 - px) * (a.1 - py) - (a.0 - px) * (cc.1 - py)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let z = w0 * a.2 + w1 * b.2 + w2 * cc.2;
                    let slot = &mut depth[(y as u32 * n + x as u32) as usize];
                    if z > *slot {
                        *slot = z;
                        let colour = match &texture {
                            Some(tex) => {
                                let uv = mesh.uvs[ti];
                                let (u, v) = (w0 * uv[0][0] + w1 * uv[1][0] + w2 * uv[2][0], w0 * uv[0][1] + w1 * uv[1][1] + w2 * uv[2][1]);
                                let (tw, th) = tex.dimensions();
                                let texel = tex.get_pixel(((u.fract() + 1.0).fract() * tw as f32).min(tw as f32 - 1.0) as u32, ((1.0 - (v.fract() + 1.0).fract()) * th as f32).min(th as f32 - 1.0) as u32);
                                let k = 0.35 + 0.8 * lit;
                                image::Rgb(texel.0.map(|c| (c as f32 * k).min(255.0) as u8))
                            }
                            None => image::Rgb([shade, shade, shade]),
                        };
                        img.put_pixel(vi as u32 * n + x as u32, y as u32, colour);
                    }
                }
            }
        }
    }
    Ok(img)
}

// ---- command line -------------------------------------------------------------------------------------------------

const HELP: &str = "geode: command line for agents and scripts (run without arguments to open the app)
  --schema                       every node kind, the .sdf spec, enums and file formats, as JSON
  --build SPEC.json OUT          write a .noisegraph, .meshgraph, .landscape or .sdf from a name-based spec
  --describe FILE                print a graph, landscape or .sdf as a spec
  --validate FILE                check a file; for a .sdf also bounds, buried shapes and floating pieces
  --measure FILE.sdf ...         one line of JSON per file: its bounds, mirror planes, how it rolls, and each layer's volume, area and centre
  --preview FILE OUT.png [--size N] [--up y|z] [--view iso|front|side|back|top|all] [--highlight NAME] [--tint NODE|r,g,b] [--node NODE] [--texture IMG] [--color] [--focus x,y,z] [--zoom Z]
                                 draw a .noisegraph (prints its range), .sdf, .landscape, .meshgraph (its field ray marched; --tint colours it by a node (a mask ramp, or RGB for a colour node `NAME[:PORT]` or three value nodes `r,g,b`), --node picks the field, --up from the Load SDF unless given; a .sdf: --color draws the shapes' colours; .sdf and .meshgraph: --zoom Z magnifies about --focus x,y,z, a point in the .sdf's units) or mesh (--texture: a baked map on its UVs)
  --headless --mesh-graph FILE.meshgraph [--runs N] [--seed S]   run a mesh graph
  --headless --landscape-export P.landscape OUT.png              export a landscape
  --terrain-graph OUT.png CHUNKS.meshgraph                        mesh graph that cuts an exported heightmap into chunks
See AGENTS.md at the repo root.";

/// Runs one of the commands above when the arguments ask for it; returns the exit code.
pub fn try_run() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) && !args.iter().any(|a| a.starts_with("--headless")) {
        crate::headless::attach_console();
        println!("{HELP}");
        return Some(0);
    }
    let at = args.iter().position(|a| matches!(a.as_str(), "--schema" | "--describe" | "--build" | "--validate" | "--measure" | "--preview" | "--terrain-graph"))?;
    crate::headless::attach_console();
    let arg = |i: usize, what: &str| args.get(at + i).cloned().ok_or(format!("{} needs {what}", args[at]));
    let result: Result<i32, String> = (|| match args[at].as_str() {
        "--schema" => {
            println!("{}", serde_json::to_string_pretty(&schema()).unwrap());
            Ok(0)
        }
        "--describe" => {
            let file = PathBuf::from(arg(1, "a .noisegraph or .meshgraph file")?);
            if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("sdf")) {
                println!("{}", serde_json::to_string_pretty(&crate::sdf_spec::describe(&crate::sdf_file::SdfFile::load(&file)?)).unwrap());
                return Ok(0);
            }
            let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let (g, settings) = if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("landscape")) {
                let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
                (Graph::from_json(v["graph"].as_str().ok_or("not a landscape project")?)?, Some(v["settings"].clone()))
            } else {
                (Graph::from_json(&text)?, None)
            };
            let mut d = describe(&g);
            if let (Some(settings), Some(obj)) = (settings, d.as_object_mut()) {
                obj.insert("settings".into(), settings);
            }
            println!("{}", serde_json::to_string_pretty(&d).unwrap());
            Ok(0)
        }
        "--build" => {
            let (spec, out) = (PathBuf::from(arg(1, "a spec file")?), PathBuf::from(arg(2, "an output .noisegraph or .meshgraph")?));
            if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("sdf")) {
                let spec: Value = serde_json::from_str(&std::fs::read_to_string(&spec).map_err(|e| format!("{}: {e}", spec.display()))?).map_err(|e| format!("{}: {e}", spec.display()))?;
                crate::sdf_spec::build(&spec)?.save(&out)?;
                let (errors, warnings, info) = validate_full(&out)?;
                report_info(&info);
                report(&errors, &warnings);
                println!("wrote {}", out.display());
                return Ok(i32::from(!errors.is_empty()));
            }
            let g = build(&serde_json::from_str(&std::fs::read_to_string(&spec).map_err(|e| format!("{}: {e}", spec.display()))?).map_err(|e| format!("{}: {e}", spec.display()))?)?;
            let text = if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("landscape")) {
                // A Landscape project: the graph, the spec's optional "settings" over the defaults, no painted masks.
                let spec: Value = serde_json::from_str(&std::fs::read_to_string(&spec).map_err(|e| format!("{}: {e}", spec.display()))?).map_err(|e| e.to_string())?;
                let mut settings = serde_json::to_value(crate::landscape::Settings::default()).map_err(|e| e.to_string())?;
                if let (Some(mine), Some(given)) = (settings.as_object_mut(), spec.get("settings").and_then(|s| s.as_object())) {
                    for (k, v) in given {
                        if !mine.contains_key(k) {
                            return Err(format!("unknown setting \"{k}\" (the settings are {})", mine.keys().cloned().collect::<Vec<_>>().join(", ")));
                        }
                        mine.insert(k.clone(), v.clone());
                    }
                }
                serde_json::json!({ "geode_landscape": 1, "graph": g.to_json(), "settings": settings, "masks": [] }).to_string()
            } else {
                g.to_json()
            };
            std::fs::write(&out, text).map_err(|e| format!("{}: {e}", out.display()))?;
            let (errors, warnings) = validate(&out)?;
            report(&errors, &warnings);
            println!("wrote {}", out.display());
            Ok(i32::from(!errors.is_empty()))
        }
        "--terrain-graph" => {
            // The Mesh graph that cuts an exported heightmap (with its sidecar, and paint layers beside it) into Nanite chunks.
            let (png, out) = (PathBuf::from(arg(1, "an exported heightmap .png")?), PathBuf::from(arg(2, "an output .meshgraph")?));
            let side = std::fs::read_to_string(format!("{}.json", png.display())).map_err(|e| format!("{}.json: {e} (the sidecar the Landscape tab writes next to the heightmap)", png.display()))?;
            let world_m = serde_json::from_str::<Value>(&side).ok().and_then(|v| v["size_m"].as_f64()).ok_or("the sidecar has no size_m")? as f32;
            let g = crate::landscape_field::terrain_graph(&png, world_m);
            std::fs::write(&out, g.to_json()).map_err(|e| format!("{}: {e}", out.display()))?;
            println!("wrote {} ({} nodes): edit it with --describe / --build, run it with --headless --mesh-graph", out.display(), g.nodes.len());
            Ok(0)
        }
        "--validate" => {
            let (errors, warnings, info) = validate_full(Path::new(&arg(1, "a file")?))?;
            report_info(&info);
            report(&errors, &warnings);
            if errors.is_empty() {
                println!("ok");
            }
            Ok(i32::from(!errors.is_empty()))
        }
        "--measure" => {
            arg(1, "a .sdf file")?;
            for file in &args[at + 1..] {
                let mut m = crate::sdf_spec::measure(&crate::sdf_file::SdfFile::load(Path::new(file)).map_err(|e| format!("{file}: {e}"))?);
                m["file"] = file.clone().into();
                println!("{m}");
            }
            Ok(0)
        }
        _ => {
            let (file, out) = (PathBuf::from(arg(1, "a file")?), PathBuf::from(arg(2, "an output .png")?));
            let size = args.iter().position(|a| a == "--size").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(384);
            let y_up = args.windows(2).find(|w| w[0] == "--up").map(|w| w[1].eq_ignore_ascii_case("y"));
            let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
            let focus = after("--focus")
                .map(|t| {
                    let v: Vec<f64> = t.split(',').map(|x| x.trim().parse::<f64>()).collect::<Result<_, _>>().map_err(|_| format!("--focus {t}: three numbers x,y,z"))?;
                    <[f64; 3]>::try_from(v).map_err(|_| format!("--focus {t}: three numbers x,y,z"))
                })
                .transpose()?;
            let zoom = after("--zoom").map(|z| z.parse::<f64>().ok().filter(|z| *z > 0.0).ok_or(format!("--zoom {z}: a number above 0"))).transpose()?;
            let view = SdfView { view: after("--view"), highlight: after("--highlight"), tint: after("--tint"), node: after("--node"), texture: after("--texture"), color: args.iter().any(|a| a == "--color"), focus, zoom };
            println!("{}", preview(&file, &out, size, y_up, &view)?);
            Ok(0)
        }
    })();
    Some(result.unwrap_or_else(|e| {
        eprintln!("error: {e}");
        2
    }))
}

fn report_info(info: &[String]) {
    for i in info {
        println!("info: {i}");
    }
}

fn report(errors: &[String], warnings: &[String]) {
    for e in errors {
        println!("error: {e}");
    }
    for w in warnings {
        println!("warning: {w}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_lists_every_node_kind_once() {
        let mut seen = std::collections::BTreeSet::new();
        for (name, kind, _) in catalogue() {
            assert_eq!(kind_name(&kind), name);
            assert!(seen.insert(name), "{name} listed twice");
        }
        // Adding a NodeKind variant breaks this match until the catalogue lists it.
        let _ = |k: &NodeKind| match k {
            // Made only by lowering, never written by hand: not in the catalogue.
            NodeKind::MeshAttr { .. } => {}
            NodeKind::SurfaceMeasure { .. } | NodeKind::Blur { .. } | NodeKind::ColorSelect { .. } |
            NodeKind::Float(_) | NodeKind::Vec3(_) | NodeKind::Math { .. } | NodeKind::Remap { .. } | NodeKind::Separate | NodeKind::Combine { .. } | NodeKind::Random { .. } | NodeKind::Mix { .. } | NodeKind::Curve { .. } | NodeKind::Grid { .. } | NodeKind::Pattern(_) | NodeKind::Position { .. } | NodeKind::Radial(_) | NodeKind::Mask { .. } | NodeKind::Slope { .. } | NodeKind::Erosion(_) | NodeKind::Select { .. } | NodeKind::Layer(_) | NodeKind::Heightmap(_) | NodeKind::Stamp(_) | NodeKind::TerrainLayer { .. } | NodeKind::Terrace { .. } | NodeKind::Craters(_) | NodeKind::Reroute | NodeKind::NamedReroute { .. } | NodeKind::NamedRerouteUse { .. } | NodeKind::Normal { .. } | NodeKind::Noise(_) | NodeKind::OutDensity | NodeKind::OutNormal | NodeKind::OutColor | NodeKind::LoadMesh(_) | NodeKind::LoadSdf(_) | NodeKind::SplineTree(_) | NodeKind::Scatter(_) | NodeKind::ScatterSurface(_) | NodeKind::NoiseGraph(_) | NodeKind::Remesh { .. } | NodeKind::QuadMesh(_) | NodeKind::AutoUv(_) | NodeKind::Bake(_) | NodeKind::OutMesh(_) | NodeKind::OutImage(_) | NodeKind::TransferUv | NodeKind::ImageSplit | NodeKind::ImageCombine | NodeKind::ImageLevels { .. } | NodeKind::Subdivide(_) | NodeKind::Displace(_) => {}
        };
        assert_eq!(seen.len(), 52);
    }

    #[test]
    fn a_cache_key_and_the_schema_names_come_through() {
        let g = build(&json!({"nodes": {"n": {"Noise": {"scale": 6.0}, "cache": 0}, "o": "OutDensity"}, "edges": [["n", "o", 0]]})).unwrap();
        assert_eq!(g.nodes.values().find(|n| matches!(n.kind, NodeKind::Noise(_))).unwrap().cache, Some(0));
        assert_eq!(describe(&g)["nodes"]["n"]["cache"], 0);
        let s = schema();
        let sdf = s["nodes"].as_array().unwrap().iter().find(|n| n["kind"] == "LoadSdf").unwrap();
        assert_eq!(sdf["output_names"], json!(["Distance", "Colour"]));
        assert_eq!(s["enums"]["WorleyFeature"][0], "F1");
        assert!(s["ranges"]["Noise"].is_string());
    }

    #[test]
    fn spec_names_become_labels_and_come_back() {
        let spec = json!({"nodes": {"is_rock": {"ColorSelect": {"threshold": 0.1}}, "Math7": "Separate"}, "edges": []});
        let g = build(&spec).unwrap();
        let labels: Vec<Option<&str>> = g.nodes.values().map(|n| n.label.as_deref()).collect();
        assert!(labels.contains(&Some("is_rock")), "{labels:?}");
        let back = describe(&g);
        assert!(back["nodes"].get("is_rock").is_some(), "{back}");
    }

    #[test]
    fn every_default_round_trips_through_a_spec() {
        for (name, kind, _) in catalogue() {
            let spec = json!({ "nodes": { "n": serde_json::to_value(&kind).unwrap() }, "edges": [] });
            let g = build(&spec).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(g.nodes.values().next().unwrap().kind, kind, "{name}");
        }
    }

    #[test]
    fn a_spec_builds_describes_and_validates() {
        let spec = json!({
            "nodes": { "p": "Separate", "noise": { "Noise": { "scale": 3.0 } }, "out": "OutDensity" },
            "edges": [["noise", "out", 0]]
        });
        let g = build(&spec).unwrap();
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(g.edges.len(), 1);
        let again = build(&describe(&g)).unwrap();
        assert_eq!(again.edges, g.edges);
        assert_eq!(again.nodes.values().map(|n| n.kind.clone()).collect::<Vec<_>>(), g.nodes.values().map(|n| n.kind.clone()).collect::<Vec<_>>());
        let mut errors = vec![];
        check_graph(&g, false, Path::new("."), &mut errors, &mut vec![]);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn mistakes_are_named() {
        assert!(build(&json!({ "nodes": { "a": "Nope" } })).unwrap_err().contains("unknown node kind Nope"));
        assert!(build(&json!({ "nodes": { "a": { "Noise": { "scael": 1 } } } })).unwrap_err().contains("no setting scael"));
        assert!(build(&json!({ "nodes": { "a": "OutDensity" }, "edges": [["a", "b", 0]] })).unwrap_err().contains("no node named"));
        assert!(build(&json!({ "nodes": { "a": { "Float": 1.0 }, "o": "OutDensity" }, "edges": [["a", "o", 3]] })).unwrap_err().contains("no input 3"));
        let g = build(&json!({ "nodes": { "o": "OutDensity" } })).unwrap();
        let mut errors = vec![];
        check_graph(&g, false, Path::new("."), &mut errors, &mut vec![]);
        assert!(errors.iter().any(|e| e.contains("input 0 is not connected")));
    }
}

#[cfg(test)]
mod example_tests {
    use super::*;

    /// Every spec in examples/Specs builds into a graph that validates (a missing heightmap PNG is the one thing allowed to be
    /// absent: those are made by the user's own Landscape export). Every example file validates too.
    #[test]
    fn the_examples_build_and_validate() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let mut specs = 0;
        for entry in std::fs::read_dir(root.join("Specs")).unwrap() {
            let path = entry.unwrap().path();
            if !path.to_string_lossy().ends_with(".spec.json") {
                continue;
            }
            let spec: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            if path.to_string_lossy().ends_with(".sdf.spec.json") {
                let file = crate::sdf_spec::build(&spec).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                let built = path.with_file_name(format!("_built_{specs}.sdf"));
                file.save(&built).unwrap();
                let (errors, _) = validate(&built).unwrap();
                std::fs::remove_file(&built).unwrap();
                assert!(errors.is_empty(), "{}: {errors:?}", path.display());
                specs += 1;
                continue;
            }
            let g = build(&spec).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let ext = if g.nodes.values().any(|n| matches!(n.kind, NodeKind::OutDensity)) { "noisegraph" } else { "meshgraph" };
            let built = path.with_file_name(format!("_built_{specs}.{ext}"));
            std::fs::write(&built, g.to_json()).unwrap();
            let (errors, _) = validate(&built).unwrap();
            std::fs::remove_file(&built).unwrap();
            let real: Vec<_> = errors.iter().filter(|e| !(e.contains("does not exist") && e.contains(".png"))).collect();
            assert!(real.is_empty(), "{}: {real:?}", path.display());
            specs += 1;
        }
        assert!(specs >= 3);
        for dir in ["Noises", "SDFs", "Mesh Graphs"] {
            for entry in std::fs::read_dir(root.join(dir)).unwrap() {
                let path = entry.unwrap().path();
                if matches!(path.extension().and_then(|e| e.to_str()), Some("noisegraph" | "meshgraph" | "sdf")) {
                    let (errors, _) = validate(&path).unwrap();
                    assert!(errors.is_empty(), "{}: {errors:?}", path.display());
                }
            }
        }
    }
}
