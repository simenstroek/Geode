//! The mesh graph: a graph (the same `Graph` as the noise graph, in its own tab) whose nodes load meshes as fields,
//! shape them with noise graphs and math, and then run the operations that make a game mesh: remesh, UVs, bake, write.
//!
//! Wire types: Float and Vector wires carry *fields* (functions of position, compiled into one shader, so a loaded
//! mesh is a field too: its signed distance), Mesh wires carry triangle meshes and Image wires baked maps. The field
//! part is lowered into one plain noise graph (`lowered_mesh`): a Noise Graph node is replaced by a copy of the
//! graph it names, so the existing compiler needs no changes except for the loaded-mesh node.

use crate::graph::{Graph, NodeKind};
use serde::{Deserialize, Serialize};

/// Loads a mesh file as a field: its signed distance (negative inside), in the units of the file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoadMeshParams {
    pub path: String,
    /// Samples along the longest side of the distance grid the mesh is baked into.
    pub resolution: u32,
    /// Margin around the mesh in normalized units (the mesh is scaled to a unit sphere for baking).
    pub padding: f32,
    pub combine: crate::meshsdf::Combine,
    /// How many centimetres one unit of the file is (100: the file is in metres). Noise Graph nodes work in metres:
    /// their frequency and amplitude are scaled by this, so the same noise fits a mesh in metres or in centimetres.
    pub unit_cm: f32,
    /// A Load SDF node: the same node, offering .sdf files.
    pub sdf: bool,
    /// A Load Landscape node: the same node, offering .landscape projects (exported to a heightmap when the graph runs).
    pub landscape: bool,
    /// A heightmap (a PNG from the Landscape tab) as the file: the terrain is cut into this many chunks per side, and a
    /// run makes every chunk. 1 is the whole terrain.
    pub chunks: u32,
    /// A heightmap: the paint layers (names from the sidecar's `layers`) loaded beside the heights, for Scatter's density
    /// map and Terrain Layer nodes (the Bake node writes them per chunk).
    pub maps: Vec<String>,
}

impl Default for LoadMeshParams {
    fn default() -> Self {
        LoadMeshParams { path: String::new(), resolution: 128, padding: 0.5, combine: Default::default(), unit_cm: 100.0, sdf: false, landscape: false, chunks: 1, maps: Vec::new() }
    }
}

/// Points in the grid a Surface Measure node is baked into (48 MB): about 160 a side, where the baked values come within
/// the live measure's distance of the Noise graph tab's masks (`mesh_convert` tests).
const MEASURE_POINTS: f32 = 4.0e6;
/// Points in a Spline Tree's baked Shape input.
const SHAPE_POINTS: f64 = 1.5e6;

/// A noise graph used as a node: the position it reads is scaled by `frequency`, its density output by `amplitude`.
/// `file` is the source of truth; `embedded` is a copy of its JSON kept for when the file is missing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoiseGraphParams {
    pub file: String,
    pub embedded: String,
    pub frequency: f32,
    pub amplitude: f32,
    /// Detached: only the embedded copy is used, the file is ignored (it lives in this mesh graph alone).
    pub detached: bool,
    /// What the output is for. Graphs saved before it existed read it as Displacement (same fields).
    #[serde(rename = "use")]
    pub use_: NoiseUse,
}

/// What a Noise Graph node's output is for in a mesh graph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoiseUse {
    /// Added to the distance: minus amplitude × density, in the file's units, so positive density pushes the surface out.
    #[default]
    Displacement,
    /// A plain value (a mask, a colour channel): amplitude × density, unscaled by the file's unit.
    Value,
}

impl Default for NoiseGraphParams {
    fn default() -> Self {
        NoiseGraphParams { file: String::new(), embedded: String::new(), frequency: 1.0, amplitude: 1.0, detached: false, use_: NoiseUse::Displacement }
    }
}

/// Where an output node writes: a folder and a file name (without extension).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutParams {
    pub folder: String,
    pub name: String,
    /// Image outputs: the file format.
    pub image: crate::bake::ImageFormat,
    /// Mesh outputs: PLY instead of OBJ.
    pub ply: bool,
    /// Mesh outputs: a binary glTF (.glb) instead (takes precedence over `ply`).
    pub glb: bool,
    /// Mesh outputs: moved so the middle of its bounding box is the origin (the pivot the mesh view turns around). Never for
    /// a terrain: its chunks must meet. Graphs saved before it existed read it as off (same files).
    #[serde(default)]
    pub centre: bool,
    /// OBJ mesh outputs: triangles that make a well-shaped flat quad together are written as one quad.
    pub quads: bool,
}

impl Default for OutParams {
    fn default() -> Self {
        OutParams { folder: String::new(), name: "output".into(), image: Default::default(), ply: false, glb: false, centre: true, quads: false }
    }
}

/// Moves the points so the middle of their bounding box is the origin.
fn centre_on_origin(points: &mut [[f32; 3]]) {
    let (lo, hi) = points.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| (std::array::from_fn(|a| lo[a].min(p[a])), std::array::from_fn(|a| hi[a].max(p[a]))));
    let mid: [f32; 3] = std::array::from_fn(|a| 0.5 * (lo[a] + hi[a]));
    for p in points {
        *p = std::array::from_fn(|a| p[a] - mid[a]);
    }
}

/// A path from a graph: relative ones are relative to the folder of the graph file.
pub fn resolve_in(base: &Path, p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() { path.to_path_buf() } else { base.join(path) }
}

/// The noise graph a Noise Graph node refers to: the file when it can be read, else the embedded copy.
pub fn noise_graph_source(p: &NoiseGraphParams, base: &Path) -> Result<Graph, String> {
    let from_file = if p.file.is_empty() || p.detached { None } else { std::fs::read_to_string(resolve_in(base, &p.file)).ok() };
    let text = from_file.as_deref().or(if p.embedded.is_empty() { None } else { Some(p.embedded.as_str()) }).ok_or_else(|| format!("the noise graph {} cannot be read and has no embedded copy", if p.file.is_empty() { "(none chosen)" } else { &p.file }))?;
    Graph::from_json(text)
}

/// The field part of a mesh graph as one plain graph: every Noise Graph node becomes a copy of the graph it names.
/// The copy's Position nodes read the Noise Graph node's position input times `frequency`; its density output times
/// minus `amplitude` takes the node's place (and id): a mesh graph's field is a distance, negative inside, so subtracting
/// the density moves the surface outward where the noise graph's density is positive, as in the noise graph, so everything downstream and the node's preview keep working.
pub fn lowered_mesh(g: &Graph, base: &Path) -> Result<Graph, String> {
    lowered(g, base, -1.0)
}

/// In a lowered graph, node `COLOR_NODES + id` gives the colour of Noise Graph node `id` (its second output), when its graph
/// has a Colour Output: node `id` itself became the density.
const COLOR_NODES: NodeId = 0x4000_0000;

/// Where output `src` of the graph as drawn is found in its lowered copy.
fn in_lowered(lowered: &Graph, src: (NodeId, usize)) -> (NodeId, usize) {
    match src.0.checked_add(COLOR_NODES) {
        Some(color) if src.1 == 1 && lowered.nodes.contains_key(&color) => (color, 0),
        _ => src,
    }
}

/// The field the field view shows when no node is previewed: what a Remesh node meshes, else the field a Bake or Displace
/// node reads (a Quad Mesh graph has no Remesh).
pub fn view_source(graph: &Graph) -> Option<(NodeId, usize)> {
    let fed = |kinds: fn(&NodeKind) -> bool, port: usize| graph.nodes.iter().filter(|(_, n)| !n.muted && kinds(&n.kind)).find_map(|(id, _)| graph.input_from(*id, port));
    fed(|k| matches!(k, NodeKind::Remesh { .. }), 0).or_else(|| fed(|k| matches!(k, NodeKind::Bake(_)), 1)).or_else(|| fed(|k| matches!(k, NodeKind::Displace(_)), 1))
}

/// Where the shape of node `id`, whose own box is `(lo, hi)`, ends up: a Position node wired into it moves it. A position
/// that comes from anything else leaves the box as it is.
fn placed_box(g: &Graph, id: NodeId, (lo, hi): ([f32; 3], [f32; 3])) -> ([f32; 3], [f32; 3]) {
    let Some(source) = g.input(id, 0) else { return (lo, hi) };
    let NodeKind::Position { scale, origin, rotation } = g.nodes[&source].kind else { return (lo, hi) };
    if scale.iter().any(|s| s.abs() < 1e-9) || g.edges.iter().any(|e| e.to == source) {
        return (lo, hi);
    }
    let axes = crate::graph::position_axes(rotation);
    let mut out = ([f32::MAX; 3], [f32::MIN; 3]);
    for corner in 0..8 {
        let local: [f32; 3] = std::array::from_fn(|k| if corner >> k & 1 == 0 { lo[k] } else { hi[k] } / scale[k]);
        for a in 0..3 {
            let v = origin[a] + (0..3).map(|k| axes[k][a] * local[k]).sum::<f32>();
            (out.0[a], out.1[a]) = (out.0[a].min(v), out.1[a].max(v));
        }
    }
    out
}

/// A Quad Mesh's distance output as the Load SDF it lowers to (`Graph::lowered`): its file and layer, unfitted.
pub fn quad_field(q: &crate::sdf_quads::QuadMeshParams) -> crate::sdf_node::LoadSdfParams {
    crate::sdf_node::LoadSdfParams { file: q.file.clone(), layer: q.layer.clone(), fit: false, ..Default::default() }
}

/// `lowered_mesh` for a Landscape graph, whose output is a height: the density times plus `amplitude`, so positive
/// raises the terrain.
pub fn lowered_landscape(g: &Graph, base: &Path) -> Result<Graph, String> {
    lowered(g, base, 1.0)
}

fn lowered(g: &Graph, base: &Path, sign: f32) -> Result<Graph, String> {
    use crate::graph::MathOp;
    let mut out = g.clone();
    // The unit of the first Load Mesh node (a file in centimetres: 1) turns the noise's metres into the file's units.
    let unit_cm = g.nodes.values().filter(|n| !n.muted).find_map(|n| if let NodeKind::LoadMesh(p) = &n.kind { Some(p.unit_cm) } else { None }).filter(|u| u.is_finite() && *u > 0.0).unwrap_or(100.0);
    let (freq_k, amp_k) = (unit_cm / 100.0, 100.0 / unit_cm);
    let ids: Vec<_> = g.nodes.iter().filter(|(_, n)| matches!(n.kind, NodeKind::NoiseGraph(_)) && !n.muted).map(|(id, _)| *id).collect();
    let (mut colors, mut placed) = (Vec::new(), Vec::new());
    for id in ids {
        let NodeKind::NoiseGraph(p) = g.nodes[&id].kind.clone() else { continue };
        let sub = noise_graph_source(&p, base).map_err(|e| format!("Noise Graph node {id}: {e}"))?;
        let Some(out_id) = sub.nodes.iter().find(|(_, n)| matches!(n.kind, NodeKind::OutDensity)).map(|(i, _)| *i) else { return Err("the noise graph has no Density Output".into()) };
        // The position the sub graph sees: the node's input (or the world position) times the frequency.
        let world = out.add(NodeKind::position(), [0.0; 2]);
        let pos_in = out.edges.iter().find(|e| e.to == id && e.port == 0).map(|e| (e.from, e.from_port));
        let scaled = out.add(NodeKind::Math { op: MathOp::Multiply, a: 0.0, b: p.frequency * freq_k, c: 0.5 }, [0.0; 2]);
        match pos_in {
            Some((from, port)) => out.connect_from(from, port, scaled, 0),
            None => out.connect(world, scaled, 0),
        }
        // Copy the sub graph's nodes under new ids.
        let mut map = std::collections::BTreeMap::new();
        for (sid, n) in &sub.nodes {
            if matches!(n.kind, NodeKind::OutDensity | NodeKind::OutNormal | NodeKind::OutColor) {
                continue;
            }
            let new = out.nodes.keys().next_back().map_or(0, |k| k + 1);
            let mut copy = n.clone();
            copy.cache = None;
            copy.kind = match &copy.kind {
                NodeKind::NamedReroute { name, color } => NodeKind::NamedReroute { name: format!("{id}:{name}"), color: *color },
                NodeKind::NamedRerouteUse { name } => NodeKind::NamedRerouteUse { name: format!("{id}:{name}") },
                k => k.clone(),
            };
            out.nodes.insert(new, copy);
            map.insert(*sid, new);
        }
        for e in &sub.edges {
            if let (Some(&from), Some(&to)) = (map.get(&e.from), map.get(&e.to)) {
                out.edges.push(crate::graph::Edge { from, from_port: e.from_port, to, port: e.port });
            }
        }
        // Position nodes become the scaled position.
        let positions: Vec<_> = map.iter().filter(|(sid, _)| matches!(sub.nodes[*sid].kind, NodeKind::Position { .. })).map(|(_, n)| *n).collect();
        for n in positions {
            // A Position with its own scale becomes `scaled position * Combine(scale)`; a plain one just the scaled position.
            let NodeKind::Position { scale, origin, rotation } = out.nodes[&n].kind else { continue };
            if origin != [0.0; 3] || rotation != [0.0; 3] {
                placed.push((n, scaled));
            } else if scale == [1.0; 3] && !out.edges.iter().any(|e| e.to == n) {
                out.nodes.get_mut(&n).unwrap().kind = NodeKind::Reroute;
                out.connect(scaled, n, 0);
            } else {
                let by = out.add(NodeKind::Combine { vals: scale }, [0.0; 2]);
                for e in out.edges.iter_mut().filter(|e| e.to == n) {
                    e.to = by;
                }
                out.nodes.get_mut(&n).unwrap().kind = NodeKind::Math { op: MathOp::Multiply, a: 0.0, b: 0.0, c: 0.5 };
                out.connect(scaled, n, 0);
                out.connect(by, n, 1);
            }
        }
        // Generators with no position wire read the world position: they read the scaled one instead.
        for &n in map.values() {
            if matches!(out.nodes[&n].kind, NodeKind::Noise(_) | NodeKind::Pattern(_) | NodeKind::Grid { .. }) && !out.edges.iter().any(|e| e.to == n && e.port == 0) {
                out.connect(scaled, n, 0);
            }
        }
        // This node becomes `density * amplitude` (signed and in the file's units for a displacement).
        let Some(src) = sub.edges.iter().find(|e| e.to == out_id && e.port == 0) else { return Err("the noise graph's Density Output is not connected".into()) };
        let Some(&src_new) = map.get(&src.from) else { return Err("the noise graph's Density Output reads a missing node".into()) };
        out.edges.retain(|e| !(e.to == id));
        let factor = if p.use_ == NoiseUse::Value { p.amplitude } else { sign * p.amplitude * amp_k };
        out.nodes.get_mut(&id).unwrap().kind = NodeKind::Math { op: MathOp::Multiply, a: 0.0, b: factor, c: 0.5 };
        out.connect_from(src_new, src.from_port, id, 0);
        let color = sub.find(|k| *k == NodeKind::OutColor).and_then(|o| sub.edges.iter().find(|e| e.to == o)).and_then(|e| Some((*map.get(&e.from)?, e.from_port)));
        match color {
            Some(src) => colors.push((id, src)),
            None if g.edges.iter().any(|e| e.from == id && e.from_port == 1) => return Err(format!("Noise Graph node {id}: its Colour is wired to something, but the noise graph has no Colour Output with a colour in it")),
            None => {}
        }
    }
    // After all the graphs, so that moving a Position gives no node a new id (seeds go by it).
    for (id, scaled) in placed {
        out.write_out_position(id, scaled);
    }
    // Last, so that their high ids move no other new node's (a Random node's value goes by its id).
    for (id, (src, port)) in colors {
        let node = crate::graph::Node { kind: NodeKind::Reroute, pos: [0.0; 2], cache: None, muted: false, label: None, pins: Vec::new() };
        out.nodes.insert(COLOR_NODES + id, node);
        out.connect_from(src, port, COLOR_NODES + id, 0);
        for e in out.edges.iter_mut().filter(|e| e.from == id && e.from_port == 1) {
            (e.from, e.from_port) = (COLOR_NODES + id, 0);
        }
    }
    Ok(out)
}

// ---- running a mesh graph ----------------------------------------------------------------------------------

use crate::graph::NodeId;
use crate::mesh::Normalization;
use crate::meshexport::{Displace, GraphMesh, Job, MeshEvaluator, Settings};
use crate::surface::RawMesh;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A GPU device for running graphs without a window.
pub fn headless_gpu() -> Result<(eframe::wgpu::Device, eframe::wgpu::Queue), String> {
    use eframe::wgpu;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: crate::view::preferred_backends(), ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).map_err(|e| format!("no GPU adapter: {e}"))?;
    let mut desc = wgpu::DeviceDescriptor::default();
    crate::view::big_buffers(&adapter, &mut desc.required_limits);
    pollster::block_on(adapter.request_device(&desc)).map_err(|e| format!("no GPU device: {e}"))
}

/// What a node of the operation part of the graph produced.
#[derive(Clone)]
enum Value {
    Mesh(RawMesh),
    Uv(crate::uvgen::UvMesh),
    Images(Vec<crate::bake::Image>),
    /// A loaded mesh file as it is (a Load Mesh's mesh output).
    Source(crate::mesh::Mesh),
}

/// A loaded mesh baked into a distance grid, kept between runs (the grid takes seconds to build).
pub struct LoadedMesh {
    /// Kept alive with the view.
    _texture: eframe::wgpu::Texture,
    view: eframe::wgpu::TextureView,
    origin: [f32; 3],
    voxel: f32,
    norm: Normalization,
    /// Bounds in the mesh file's units.
    lo: [f32; 3],
    hi: [f32; 3],
    /// The mesh as the file has it, in its units, with its UVs (for Transfer UVs).
    raw: crate::mesh::Mesh,
    /// A terrain: its heights (`norm.scale` is -1 for the shader, see `land_dist`).
    land: Option<std::sync::Arc<crate::landscape_field::Heights>>,
}

/// A node's result kept for the next run or preview, with what the node leaves for the nodes after it in the cache.
struct CachedValue {
    value: Value,
    faces: Option<std::sync::Arc<[Vec<u32>]>>,
    borders: Option<std::sync::Arc<[(u32, u32)]>>,
    triangles: usize,
    used: u64,
}

/// A mesh the view shows: with or without UVs.
#[derive(Clone)]
pub enum Shown {
    Mesh(RawMesh),
    Uv(crate::uvgen::UvMesh),
}

impl Shown {
    /// The faces the view draws for a mesh that marks its quads (`RawMesh::quad_id`): those quads exactly, the rest paired
    /// as the writers pair them. `None` without marks: the view then pairs the triangles itself.
    pub fn marked_faces(&self) -> Option<std::sync::Arc<[Vec<u32>]>> {
        let mesh = match self {
            Shown::Mesh(m) if !m.quad_id.is_empty() => crate::polymesh::PolyMesh::from_triangles(m),
            Shown::Uv(u) if !u.quad_id.is_empty() => crate::polymesh::PolyMesh::from_triangles(&RawMesh { positions: u.positions.clone(), triangles: u.triangles.clone(), quad_id: u.quad_id.clone(), ..Default::default() }),
            _ => return None,
        };
        Some(mesh.faces.into())
    }
}

#[derive(Default)]
pub struct MeshCache {
    /// The faces behind the triangles of a Quad Mesh node that knows them (Shape patches), and those of the last preview.
    faces: BTreeMap<NodeId, std::sync::Arc<[Vec<u32>]>>,
    /// The edges between patches of a Quad Mesh node's faces, for the wireframe.
    borders: BTreeMap<NodeId, std::sync::Arc<[(u32, u32)]>>,
    pub preview_faces: Option<std::sync::Arc<[Vec<u32>]>>,
    /// The terrain chunk a run is making, (column, row).
    chunk: Option<(u32, u32)>,
    /// Where that chunk is: (x0, y0, size) in the field's units, for planar UVs.
    chunk_box: Option<(f32, f32, f32)>,
    meshes: BTreeMap<String, std::sync::Arc<LoadedMesh>>,
    /// Keys of the meshes a batch run read from `{batch}`: dropped when the next file starts, so a long batch does not keep every mesh.
    batch_keys: Vec<String>,
    /// Baked grids (Surface Measure, and cached nodes in the field view) by what their node's upstream graph is (see
    /// `cone_key`), so an edit downstream of them does not bake them again; and the ones the current build used.
    grids: BTreeMap<u64, std::sync::Arc<GridBake>>,
    grids_used: std::collections::BTreeSet<u64>,
    /// Spline Tree Shape inputs baked round their trees, by the shape's cone and the box (kept and dropped as `grids`).
    shapes: BTreeMap<u64, crate::spline_tree::Shape>,
    /// While the field view builds: the box its surface really takes up (`surface_box`).
    view_box: Option<([f32; 3], [f32; 3])>,
    /// The compiled field shaders of the last builds: an edit that changes only a value builds the same source again.
    shaders: crate::meshexport::ShaderCache,
    /// What mesh-making nodes made, by node and what its result depends on (`value_key`): an edit downstream of a node, or
    /// of the whole graph, does not make it again. `used` counts up, to drop the oldest.
    values: BTreeMap<(NodeId, u64), CachedValue>,
    values_used: u64,
    /// What the last run wrote at its first mesh output, as the view shows it (not read back from the file).
    pub last_shown: Option<Shown>,
    /// The mesh the last run's first Bake baked onto: shown when no mesh output is (a trim sheet's plane, say).
    baked_shown: Option<Shown>,
    /// What the last run wrote at each mesh and image output, (node, port): "4503 tri, UV", "1024² RGBA" (wire labels).
    /// Shared on its own: a run holds the cache, and the labels are read while it goes.
    pub summaries: std::sync::Arc<std::sync::Mutex<BTreeMap<(NodeId, usize), String>>>,
}

/// A grid of values: one or three per point, x fastest, for `dims` points from `origin` a `cell` apart.
pub struct GridBake {
    origin: [f32; 3],
    cell: f32,
    dims: [usize; 3],
    values: Vec<f32>,
}

impl GridBake {
    /// Whether this grid covers the box `lo..hi` without being much coarser than one `pad` wider would be.
    fn suits(&self, lo: [f32; 3], hi: [f32; 3], pad: f32) -> bool {
        let end = [0, 1, 2].map(|a| self.origin[a] + (self.dims[a] - 1) as f32 * self.cell);
        let longest = (0..3).map(|a| end[a] - self.origin[a]).fold(0.0, f32::max);
        let needed = (0..3).map(|a| hi[a] - lo[a] + 2.0 * pad).fold(0.0, f32::max);
        (0..3).all(|a| self.origin[a] <= lo[a] && end[a] >= hi[a]) && longest <= 1.5 * needed
    }
}

/// The box around the surface of a field (`read` gives its value at points) somewhere inside `lo..hi`, found by sampling:
/// coarsely for where it is, then again over that. None when no sample finds it.
fn tight_box(mut lo: [f32; 3], mut hi: [f32; 3], mut read: impl FnMut(&[[f32; 3]]) -> Vec<f32>) -> Option<([f32; 3], [f32; 3])> {
    // The first pass also counts samples near the surface, so a thin part between samples is not lost.
    for (n, near, grow) in [(96usize, true, 1.0f32), (64, false, 0.5)] {
        let cell = [0, 1, 2].map(|a| (hi[a] - lo[a]) / n as f32);
        let limit = if near { 0.5 * cell.iter().map(|c| c * c).sum::<f32>().sqrt() } else { 0.0 };
        let points: Vec<[f32; 3]> = (0..n * n * n).map(|i| [i % n, i / n % n, i / (n * n)]).map(|c| [0, 1, 2].map(|a| lo[a] + (c[a] as f32 + 0.5) * cell[a])).collect();
        let (mut a, mut b) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (p, v) in points.iter().zip(read(&points)) {
            if v <= limit {
                for k in 0..3 {
                    a[k] = a[k].min(p[k]);
                    b[k] = b[k].max(p[k]);
                }
            }
        }
        if a[0] > b[0] {
            return None;
        }
        lo = [0, 1, 2].map(|k| a[k] - grow * cell[k]);
        hi = [0, 1, 2].map(|k| b[k] + grow * cell[k]);
    }
    Some((lo, hi))
}

/// The box around what rays along the six axis directions, from the faces of `lo..hi`, hit.
fn marched_box(ev: &MeshEvaluator, d: Displace, lo: [f32; 3], hi: [f32; 3]) -> Option<([f32; 3], [f32; 3])> {
    const N: u32 = 256;
    let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max);
    let (mut a, mut b) = ([f32::MAX; 3], [f32::MIN; 3]);
    for (axis, sign) in (0..3).flat_map(|axis| [(axis, 1.0f32), (axis, -1.0)]) {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let [mut origin, mut step_x, mut step_y, mut direction] = [[0.0f32; 3]; 4];
        step_x[u] = (hi[u] - lo[u]) / N as f32;
        step_y[v] = (hi[v] - lo[v]) / N as f32;
        origin[u] = lo[u] + 0.5 * step_x[u];
        origin[v] = lo[v] + 0.5 * step_y[v];
        origin[axis] = if sign > 0.0 { lo[axis] } else { hi[axis] };
        direction[axis] = sign;
        let cam = crate::meshexport::MarchCamera { origin, step_x, step_y, direction, light: [0.0, 0.0, 1.0], t_max: hi[axis] - lo[axis], hit: 2e-4 * size, gradient_step: 1e-3 * size, clip: None, max_steps: crate::meshexport::MARCH_STEPS };
        for p in ev.march(d, &cam, N, N, crate::meshexport::MarchOut::Hits) {
            if p[3] > 0.5 {
                for k in 0..3 {
                    a[k] = a[k].min(p[k]);
                    b[k] = b[k].max(p[k]);
                }
            }
        }
    }
    (a[0] <= b[0]).then_some((a, b))
}

/// Points in a cache's grid: as many as a Surface Measure's, a third of the memory (one value each).
pub const CACHE_POINTS: f32 = MEASURE_POINTS;

/// Whether node `id` can be cached in a mesh graph (the field view reads its value from a grid), or why not.
pub fn mesh_cacheable(g: &Graph, id: NodeId) -> Result<(), String> {
    match &g.nodes.get(&id).ok_or("no such node")?.kind {
        NodeKind::Math { .. } | NodeKind::Remap { .. } | NodeKind::Mix { .. } | NodeKind::Curve { .. } | NodeKind::NoiseGraph(_) | NodeKind::LoadSdf(_) | NodeKind::LoadMesh(_) | NodeKind::Scatter(_) | NodeKind::ScatterSurface(_) => {}
        _ => return Err("only field nodes (Math, Remap, Mix, Curve, Noise Graph, Load Mesh, Load SDF, Scatter) can be cached".into()),
    }
    if g.yields_vector(id) {
        return Err("this node outputs a vector; caches hold floats".into());
    }
    Ok(())
}

/// Blurs a grid (x fastest) in place with a Gaussian of `sigma` cells along each axis in turn; past the edges the
/// edge values carry on.
fn gaussian_blur(values: &mut [f32], dims: [usize; 3], sigma: f32) {
    use rayon::prelude::*;
    if sigma < 0.05 {
        return;
    }
    let reach = (3.0 * sigma).ceil() as i64;
    let kernel: Vec<f32> = (-reach..=reach).map(|k| (-0.5 * (k as f32 / sigma).powi(2)).exp()).collect();
    let total: f32 = kernel.iter().sum();
    let kernel: Vec<f32> = kernel.iter().map(|w| w / total).collect();
    let [nx, ny, nz] = dims;
    let stride = [1, nx, nx * ny];
    for axis in 0..3 {
        let (n, s) = (dims[axis], stride[axis]);
        let src = values.to_vec();
        // Each line along the axis starts at a point with 0 on that axis.
        let starts: Vec<usize> = (0..nx * ny * nz).filter(|&i| (i / s) % n == 0).collect();
        let lines: Vec<(usize, Vec<f32>)> = starts
            .into_par_iter()
            .map(|start| {
                let line: Vec<f32> = (0..n as i64)
                    .map(|i| kernel.iter().enumerate().map(|(k, w)| w * src[start + (i + k as i64 - reach).clamp(0, n as i64 - 1) as usize * s]).sum())
                    .collect();
                (start, line)
            })
            .collect();
        for (start, line) in lines {
            for (i, v) in line.into_iter().enumerate() {
                values[start + i * s] = v;
            }
        }
    }
}

/// Set by the Mesh tab's Cancel button; a run stops before its next node. One run at a time, so one flag will do.
pub static CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Runner<'a> {
    pub device: &'a eframe::wgpu::Device,
    pub queue: &'a eframe::wgpu::Queue,
    pub cache: &'a mut MeshCache,
    /// Relative paths in the graph are relative to this folder (the graph file's).
    pub base: PathBuf,
    pub seed: u32,
    /// Progress in thousandths and log lines.
    pub progress: crate::meshexport::Progress,
    pub log: &'a mut dyn FnMut(&str),
    /// Batch runs: the mesh file a Load Mesh node whose path is `{batch}` reads, and the `{name}` output names use.
    pub batch_file: Option<PathBuf>,
    /// Quick previews: Remesh nodes make at most this many triangles.
    pub max_triangles: Option<u32>,
    /// What the `{tags}` in output names become: the graph, the run's place in its batch, the time.
    pub tags: RunTags,
}

/// What the smart tags of an output name stand for in one run.
#[derive(Clone, Debug, Default)]
pub struct RunTags {
    /// The mesh graph file's name without its extension ("" for a graph never saved).
    pub graph: String,
    /// Which run of the batch this is (from 0) and how many there are.
    pub index: usize,
    pub count: usize,
    /// When the batch started, local time as `YYYYMMDD-HHMMSS`: the same for every run of one batch.
    pub timestamp: String,
}

impl RunTags {
    /// Tags for a batch of `count` runs starting now, of the graph in `file`.
    pub fn new(file: Option<&Path>, count: usize) -> RunTags {
        let graph = file.and_then(|f| f.file_stem()).map_or(String::new(), |s| s.to_string_lossy().into_owned());
        RunTags { graph, index: 0, count: count.max(1), timestamp: timestamp_now() }
    }

    /// The tags for run `index` of the same batch.
    pub fn run(&self, index: usize) -> RunTags {
        RunTags { index, ..self.clone() }
    }
}

/// Local time as `YYYYMMDD-HHMMSS`.
pub fn timestamp_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    // The local offset from the clock the OS reports for this moment; UTC where it cannot be had.
    let local = secs + local_offset_secs();
    let (days, rem) = (local.div_euclid(86_400), local.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let (y, doy) = (yoe + era * 400, doe - (365 * yoe + yoe / 4 - yoe / 100));
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(windows)]
fn local_offset_secs() -> i64 {
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: [u16; 8],
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: [u16; 8],
        daylight_bias: i32,
    }
    unsafe extern "system" {
        fn GetTimeZoneInformation(info: *mut TimeZoneInformation) -> u32;
    }
    // SAFETY: a plain Win32 call that fills the struct it is given.
    unsafe {
        let mut info: TimeZoneInformation = std::mem::zeroed();
        let id = GetTimeZoneInformation(&mut info);
        let extra = match id {
            1 => info.standard_bias,
            2 => info.daylight_bias,
            _ => 0,
        };
        -((info.bias + extra) as i64) * 60
    }
}

#[cfg(not(windows))]
fn local_offset_secs() -> i64 {
    0
}

/// `name` with its smart tags replaced. `{name}`: the batch mesh's name, else the graph's; `{graph}`: the graph file's name;
/// `{seed}`; `{index}`: the run's number from 1, as wide as the count needs (01 to 10); `{count}`; `{timestamp}`
/// (`20261127-141502`), `{date}` and `{time}` (its parts). Unknown tags stay as written.
pub fn expand_tags(name: &str, batch_stem: Option<&str>, seed: u32, t: &RunTags) -> String {
    let graph = if t.graph.is_empty() { "mesh" } else { t.graph.as_str() };
    let (date, time) = t.timestamp.split_once('-').unwrap_or((t.timestamp.as_str(), ""));
    let width = t.count.to_string().len().max(2);
    name.replace("{name}", batch_stem.filter(|s| !s.is_empty()).unwrap_or(graph))
        .replace("{graph}", graph)
        .replace("{seed}", &seed.to_string())
        .replace("{index}", &format!("{:0width$}", t.index + 1))
        .replace("{count}", &t.count.to_string())
        .replace("{timestamp}", &t.timestamp)
        .replace("{date}", date)
        .replace("{time}", time)
}

/// A loaded mesh's triangles, with smooth normals, without its UVs.
fn source_raw(s: &crate::mesh::Mesh) -> RawMesh {
    let mut m = RawMesh { normals: vec![[0.0; 3]; s.positions.len()], positions: s.positions.clone(), triangles: s.triangles.clone(), ..Default::default() };
    m.recompute_normals();
    m
}

/// A loaded mesh with its own UVs as a mesh with UVs: a vertex per (position, UV) pair, the normals smooth across UV seams.
/// None when the file has no UVs.
fn source_uv(s: &crate::mesh::Mesh) -> Option<crate::uvgen::UvMesh> {
    if s.uvs.len() != s.triangles.len() || s.triangles.is_empty() {
        return None;
    }
    let smooth = source_raw(s).normals;
    let mut index: std::collections::HashMap<(u32, [u32; 2]), u32> = std::collections::HashMap::new();
    let mut uv = crate::uvgen::UvMesh { positions: Vec::new(), normals: Vec::new(), uvs: Vec::new(), triangles: Vec::with_capacity(s.triangles.len()), source: Vec::new(), patch_edges: Vec::new(), quad_id: Vec::new() };
    for (t, corners) in s.triangles.iter().zip(&s.uvs) {
        let tri = [0, 1, 2].map(|k| {
            let (p, c) = (t[k], corners[k]);
            *index.entry((p, [c[0].to_bits(), c[1].to_bits()])).or_insert_with(|| {
                uv.positions.push(s.positions[p as usize]);
                uv.normals.push(smooth[p as usize]);
                // Files keep V up; a UvMesh keeps it down (see `UvMesh::write_obj`).
                uv.uvs.push([c[0], 1.0 - c[1]]);
                uv.source.push(p);
                (uv.positions.len() - 1) as u32
            })
        });
        uv.triangles.push(tri);
    }
    Some(uv)
}

/// The smart tags output names understand, for hints.
pub const TAG_HELP: &str = "{name} (the batch mesh's name, else the graph's), {graph}, {map} (images: the map's name), {seed}, {index} (run number), {count}, {timestamp}, {date}, {time}";

impl Runner<'_> {
    fn resolve(&self, p: &str) -> PathBuf {
        resolve_in(&self.base, p)
    }

    fn mesh(&mut self, p: &LoadMeshParams) -> Result<std::sync::Arc<LoadedMesh>, String> {
        if p.path.is_empty() {
            return Err("a Load Mesh node has no file chosen".into());
        }
        let path = match (&self.batch_file, p.path.as_str()) {
            (Some(f), "{batch}") => f.clone(),
            (None, "{batch}") => return Err("a Load Mesh node reads {batch}, which needs a batch run (--batch-dir or --batch-file)".into()),
            _ => self.resolve(&p.path),
        };
        let key = format!("{}|{}|{}|{:?}|{}|{}", path.display(), p.resolution, p.padding, p.combine.mode, p.combine.smooth, p.maps.join(","));
        if let Some(m) = self.cache.meshes.get(&key) {
            return Ok(m.clone());
        }
        (self.log)(&format!("loading {}", path.display()));
        if crate::landscape_field::is_heightmap(&p.path) {
            let heights = std::sync::Arc::new(crate::landscape_field::load_with_maps(&path, p.unit_cm, &p.maps)?);
            (self.log)(&format!("  terrain {0} x {0} samples, {1:.1} units apart, heights {2:.1} to {3:.1}", heights.n, heights.cell, heights.z.0, heights.z.1));
            let (texture, view) = heights.upload(self.device, self.queue);
            let w = heights.world();
            let loaded = std::sync::Arc::new(LoadedMesh {
                _texture: texture,
                view,
                origin: [0.0, 0.0, heights.n as f32],
                voxel: heights.cell,
                norm: Normalization { center: [heights.tiles() as f32, heights.z.0, heights.z.1], scale: -1.0 },
                lo: [0.0, 0.0, heights.z.0],
                hi: [w, w, heights.z.1],
                raw: heights.coarse_mesh(),
                land: Some(heights),
            });
            self.cache.meshes.insert(key, loaded.clone());
            return Ok(loaded);
        }
        let raw = crate::meshformats::load(&path)?;
        let (mesh, norm) = raw.normalized();
        let topology = crate::meshquality::report(&crate::surface::RawMesh { positions: mesh.positions.clone(), normals: Vec::new(), triangles: mesh.triangles.clone(), ..Default::default() });
        if !topology.watertight() {
            (self.log)(&format!("  warning: this mesh is not closed ({} open edge(s), {} non-manifold): the inside of the field is unreliable near them, and thin open sheets give a thin shell", topology.boundary_edges, topology.non_manifold_edges));
        }
        let sdf = crate::meshsdf::MeshSdf::build_with(&mesh, p.resolution, p.padding, &Default::default(), p.combine);
        let (texture, view) = sdf.upload(self.device, self.queue);
        let (nlo, nhi) = mesh.bounds();
        let loaded = std::sync::Arc::new(LoadedMesh { _texture: texture, view, origin: sdf.origin, voxel: sdf.voxel, norm, lo: norm.to_object(nlo), hi: norm.to_object(nhi), raw, land: None });
        if p.path == "{batch}" {
            self.cache.batch_keys.push(key.clone());
        }
        self.cache.meshes.insert(key, loaded.clone());
        Ok(loaded)
    }

    /// One chunk of the terrain with at most `triangles` triangles (about that many: `2 q^2`), or the whole terrain at a coarse
    /// budget for a preview.
    fn terrain_chunk(&mut self, field: &FieldSource, land: &Land, triangles: usize) -> crate::surface::RawMesh {
        use crate::meshexport::{ChunkWindow, Displace};
        let (n, cx, cy) = if self.max_triangles.is_some() { (1, 0, 0) } else { (land.chunks.max(1), self.cache.chunk.map_or(0, |c| c.0), self.cache.chunk.map_or(0, |c| c.1)) };
        let size = land.heights.world() / n as f32;
        // Steep ground crosses more lattice edges than flat ground, so the budget is spent on the steepest chunk: every chunk
        // shares one lattice spacing, which is what makes their borders meet.
        let steepest = (0..n).flat_map(|j| (0..n).map(move |i| (i, j))).map(|(i, j)| land.heights.quads_per_column(i as f32 * size, (i + 1) as f32 * size, j as f32 * size, (j + 1) as f32 * size)).fold(1.0f32, f32::max);
        let q = ((triangles as f32 / (2.0 * steepest)).sqrt().ceil() as usize).max(4);
        let h = size / q as f32;
        let (x0, y0) = (cx as f32 * size, cy as f32 * size);
        // The surface can leave the ground by the reach, and objects stand wherever they stand.
        let (lo, hi) = land.heights.z_range(x0 - 2.0 * h, x0 + size + 2.0 * h, y0 - 2.0 * h, y0 + size + 2.0 * h);
        let mut z = (lo - field.reach - field.lift.1 - 3.0 * h, hi + field.reach + field.lift.0 + 3.0 * h);
        for (blo, bhi) in &field.objects {
            if blo[0] < x0 + size + h && bhi[0] > x0 - h && blo[1] < y0 + size + h && bhi[1] > y0 - h {
                z = (z.0.min(blo[2] - field.reach - 3.0 * h), z.1.max(bhi[2] + field.reach + 3.0 * h));
            }
        }
        let z_origin = field.lo[2] - field.reach - field.lift.1 - 3.0 * h;
        self.cache.chunk_box = Some((x0, y0, size));
        let t0 = std::time::Instant::now();
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let mesh = field.ev.chunk_surface(d, &ChunkWindow { x0, y0, size, q, z_origin, z }, &self.progress);
        (self.log)(&format!("terrain chunk {cy},{cx}: {q} x {q} quads of {h:.2} units, z {:.1} to {:.1}, {} triangles in {:.1} s", z.0, z.1, mesh.triangles.len(), t0.elapsed().as_secs_f32()));
        mesh
    }

    /// The evaluator of the field that feeds `source`, and the bounds and reach extraction needs.
    /// `live`: Surface Measure nodes measure as they are read (the field that bakes their grids) instead of reading one.
    /// `cached`: nodes with their cache on read it from a grid (the field view only; runs always read the real field).
    fn field(&mut self, original: &Graph, lowered: &Graph, source: (NodeId, usize), require_mesh: bool, live: bool, cached: bool) -> Result<FieldSource, String> {
        let source = in_lowered(lowered, source);
        // The cone of the source with an output node on it: that is all the compiler looks at.
        let mut g = lowered.clone();
        g.nodes.retain(|_, n| !matches!(n.kind, NodeKind::OutDensity | NodeKind::OutNormal | NodeKind::OutColor));
        let nodes: std::collections::BTreeSet<NodeId> = g.nodes.keys().copied().collect();
        g.edges.retain(|e| nodes.contains(&e.from) && nodes.contains(&e.to));
        let out = g.add(NodeKind::OutDensity, [0.0; 2]);
        g.connect_from(source.0, source.1, out, 0);
        // Spline Tree: its Shape input baked on a grid round the tree, so the generator (on the CPU) can wrap the roots
        // round it. Before compiling: the tree's segments go into the parameters.
        // Only the trees this field reads (the shape's own field does not read its tree).
        let mut cone = std::collections::BTreeSet::new();
        let mut stack = vec![source.0];
        while let Some(n) = stack.pop() {
            if cone.insert(n) {
                stack.extend(g.edges.iter().filter(|e| e.to == n).map(|e| e.from));
            }
        }
        let trees: Vec<(NodeId, (NodeId, usize))> = g.nodes.iter().filter(|(id, n)| cone.contains(*id) && matches!(n.kind, NodeKind::SplineTree(_))).filter_map(|(id, _)| g.input_from(*id, 1).map(|s| (*id, s))).collect();
        for (id, src) in trees {
            let NodeKind::SplineTree(p) = g.nodes[&id].kind.clone() else { continue };
            let (lo, cell, dims, pts) = p.shape_points(SHAPE_POINTS);
            let key = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (self.cone_key(lowered, src.0, 2u8.wrapping_add(src.1 as u8)), lo.map(f64::to_bits), cell.to_bits(), dims).hash(&mut h);
                (pts[0].map(f32::to_bits), pts[pts.len() - 1].map(f32::to_bits)).hash(&mut h);
                h.finish()
            };
            if !self.cache.shapes.contains_key(&key) {
                let started = std::time::Instant::now();
                let shape = self.field(original, lowered, src, false, false, false)?;
                let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
                let s = p.scale().max(1e-12);
                let values = shape.ev.distances(d, &pts).into_iter().map(|v| v / s).collect();
                (self.log)(&format!("Spline Tree: shape baked on a {}x{}x{} grid in {:.1} s", dims[0], dims[1], dims[2], started.elapsed().as_secs_f32()));
                self.cache.shapes.insert(key, crate::spline_tree::Shape::new(lo, cell, dims, values));
            }
            self.cache.grids_used.insert(key);
            if let NodeKind::SplineTree(p) = &mut g.nodes.get_mut(&id).expect("tree").kind {
                p.shape = Some(self.cache.shapes[&key].clone());
            }
        }
        let compiled = crate::codegen::compile(&g)?;
        let mut loaded = Vec::new();
        let mut graph_meshes = Vec::new();
        let (mut land, mut objects) = (None, Vec::new());
        for id in &compiled.mesh_slots {
            let NodeKind::LoadMesh(p) = &g.nodes[id].kind else { continue };
            let m = self.mesh(p)?;
            match &m.land {
                Some(heights) => land = Some(Land { heights: heights.clone(), chunks: p.chunks }),
                None => objects.push(placed_box(&g, *id, (m.lo, m.hi))),
            }
            graph_meshes.push(GraphMesh { view: m.view.clone(), origin: m.origin, voxel: m.voxel, centre: m.norm.center, scale: m.norm.scale, lo: m.lo, hi: m.hi });
            loaded.push(m);
        }
        // Shapes that stand on the terrain: their height comes from the ground under them.
        if let Some(l) = &land {
            for node in g.nodes.values_mut() {
                if let NodeKind::LoadSdf(p) = &mut node.kind
                    && p.snap && p.fit {
                    let mut flat = p.clone();
                    flat.offset[2] = 0.0;
                    if let Some((lo, _)) = flat.field_bounds() {
                        let ground = if p.snap_high { l.heights.highest_ground(p.offset[0], p.offset[1], 0.4 * p.size) } else { l.heights.lowest_ground(p.offset[0], p.offset[1], 0.4 * p.size) };
                        p.offset[2] = ground - lo[2] - p.sink * p.size;
                    }
                }
            }
        }
// A Load SDF node knows where its shape is, so it can stand in for a mesh as the place to look for the surface.
        let sdf_boxes: Vec<([f32; 3], [f32; 3])> = g.nodes.iter().filter_map(|(id, n)| match &n.kind { NodeKind::LoadSdf(p) => p.field_bounds(), NodeKind::SplineTree(p) => p.field_bounds(), NodeKind::QuadMesh(q) => return quad_field(q).field_bounds(), _ => None }.map(|b| placed_box(&g, *id, b))).collect();
        objects.extend(sdf_boxes.iter().copied());
        if loaded.is_empty() && sdf_boxes.is_empty() && require_mesh {
            return Err("the field has no Load Mesh or Load SDF node, so there is no surface to extract".into());
        }
        let compile_started = std::time::Instant::now();
        // Blur nodes always read a grid (their input blurred on it); cached nodes only in the field view.
        let mut grid_nodes: std::collections::BTreeSet<NodeId> = g.nodes.iter().filter(|(_, n)| matches!(n.kind, NodeKind::Blur { .. })).map(|(id, _)| *id).collect();
        if cached {
            grid_nodes.extend(original.nodes.iter().filter(|(id, n)| n.cache.is_some() && !n.muted && g.nodes.contains_key(id) && mesh_cacheable(original, **id).is_ok()).map(|(id, _)| *id));
        }
        let mut ev = MeshEvaluator::new_graph_cached(&mut self.cache.shaders, self.device, self.queue, &g, self.seed, graph_meshes, !live, &grid_nodes)?;
        // Scatter on Surface: the copies are placed once here, so the shader looks them up instead of stepping onto the
        // surface for every sample. The surface and the mask get evaluators of their own.
        for (id, slot) in ev.surface_scatters() {
            let NodeKind::ScatterSurface(p) = &g.nodes[&id].kind else { continue };
            let Some(src) = g.input_from(id, 0) else { continue };
            let started = std::time::Instant::now();
            let surface = self.field(original, lowered, src, false, false, false)?;
            if surface.lo == surface.hi {
                (self.log)("Scatter on Surface: the surface has no bounds (no Load Mesh or Load SDF), so copies are placed live (slow)");
                continue;
            }
            let mask = match g.input_from(id, 2) {
                Some(m) => Some(self.field(original, lowered, m, false, false, false)?),
                None => None,
            };
            let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
            let eps = p.cell.max(1e-6) * 0.01;
            let mut read_surface = |pts: &[[f32; 3]]| surface.ev.points(d, pts, eps);
            let mut read_mask = |pts: &[[f32; 3]]| mask.as_ref().map_or_else(Vec::new, |m| m.ev.points(d, pts, eps));
            let mask_fn: Option<&mut dyn FnMut(&[[f32; 3]]) -> Vec<[f32; 4]>> = if mask.is_some() { Some(&mut read_mask) } else { None };
            match crate::scatter_surface::place(p, surface.lo, surface.hi, &mut read_surface, mask_fn) {
                Some(t) if ev.set_scatter_table(slot, &t) => (self.log)(&format!("Scatter on Surface: {} copies placed in {:.1} s", t.copies.len(), started.elapsed().as_secs_f32())),
                Some(_) => (self.log)("Scatter on Surface: too many copies for the shader's parameters, so copies are placed live (slow); a bigger cell helps"),
                // Placed live, this many cells can stall the GPU long enough for the driver to reset it.
                None => return Err(format!("Scatter on Surface: a cell of {} is too small for the surface's box; make it bigger", p.cell)),
            }
        }
        (self.log)(&format!("compiled the field in {:.1} s", compile_started.elapsed().as_secs_f32()));
let (mut lo, mut hi) = if loaded.is_empty() && sdf_boxes.is_empty() { ([0.0; 3], [0.0; 3]) } else { ([f32::MAX; 3], [f32::MIN; 3]) };
        for (m, id) in loaded.iter().zip(&compiled.mesh_slots) {
            let (mlo, mhi) = if m.land.is_some() { (m.lo, m.hi) } else { placed_box(&g, *id, (m.lo, m.hi)) };
            for a in 0..3 {
                lo[a] = lo[a].min(mlo[a]);
                hi[a] = hi[a].max(mhi[a]);
            }
        }
        for (blo, bhi) in &sdf_boxes {
            for a in 0..3 {
                lo[a] = lo[a].min(blo[a]);
                hi[a] = hi[a].max(bhi[a]);
            }
        }
        if loaded.is_empty() && !sdf_boxes.is_empty() {
            // The shape's own box is tight: leave room for noise and the surface sitting on the edge.
            let margin = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max) * 0.08;
            for a in 0..3 {
                lo[a] -= margin;
                hi[a] += margin;
            }
        }
        // Copies scattered on a surface stand out of it.
        let out = original.nodes.values().filter_map(|n| if let NodeKind::ScatterSurface(p) = &n.kind { Some(p.reach()) } else { None }).fold(0.0, f32::max);
        if !sdf_boxes.is_empty() || !loaded.is_empty() {
            for a in 0..3 {
                lo[a] -= out;
                hi[a] += out;
            }
        }
        let radius = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max) * 0.5;
        // How far noise graphs can move the surface: their amplitudes times the largest value of their density, plus a margin.
        let mut reach = if land.is_some() { 0.0 } else { 0.05 * radius };
        for n in original.nodes.values() {
            if let NodeKind::NoiseGraph(p) = &n.kind
                && p.use_ == NoiseUse::Displacement
                && let Ok(sub) = noise_graph_source(p, &self.base) {
                    let (a, b) = sub.density_range();
                    let size = if a.is_finite() && b.is_finite() { a.abs().max(b.abs()) } else { 1.0 };
                    reach += p.amplitude.abs() * size;
                }
        }
        let scatters: Vec<&crate::scatter::ScatterParams> = original.nodes.values().filter_map(|n| if let NodeKind::Scatter(p) = &n.kind { Some(p) } else { None }).collect();
        let lift = (scatters.iter().map(|p| p.reach()).fold(0.0, f32::max), scatters.iter().filter(|p| p.subtract).map(|p| p.reach()).fold(0.0, f32::max));
        let reach = reach.min(2.0 * radius);
        // Surface Measure: measured once on a grid over the field's box and the reach around it, then read from the grid. A
        // field that measures live gives each component in turn (its Dot with a unit vector, set between passes). The grid
        // is kept while the measured field stays the same, so an edit downstream does not measure again (the grid keeps
        // the box it was made with; past it, reads clamp to its edge).
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let grid_box = |lo: [f32; 3], hi: [f32; 3], points: f32, pad: f32| {
            let origin = [0, 1, 2].map(|a| lo[a] - pad);
            let extent = [0, 1, 2].map(|a| hi[a] - lo[a] + 2.0 * pad);
            let cell = (extent.iter().map(|e| e.max(1e-6)).product::<f32>() / points).cbrt();
            let dims = extent.map(|e| ((e / cell).ceil() as usize + 1).max(2));
            let pts: Vec<[f32; 3]> = (0..dims[2])
                .flat_map(|z| (0..dims[1]).flat_map(move |y| (0..dims[0]).map(move |x| [origin[0] + x as f32 * cell, origin[1] + y as f32 * cell, origin[2] + z as f32 * cell])))
                .collect();
            (origin, cell, dims, pts)
        };
        for (id, slot) in ev.measures.clone() {
            if lo == hi {
                return Err("Surface Measure needs a Load Mesh or Load SDF in its field, to know where to measure".into());
            }
            let key = self.cone_key(lowered, id, 0);
            if !self.cache.grids.contains_key(&key) {
                let started = std::time::Instant::now();
                let mut probe = lowered.clone();
                let combine = probe.add(NodeKind::Combine { vals: [0.0; 3] }, [0.0; 2]);
                for k in 0..3 {
                    probe.connect_from(id, k, combine, k);
                }
                let pick = probe.add(NodeKind::Vec3([1.0, 0.0, 0.0]), [0.0; 2]);
                let dot = probe.add(NodeKind::Math { op: crate::graph::MathOp::Dot, a: 0.0, b: 0.0, c: 0.0 }, [0.0; 2]);
                probe.connect(combine, dot, 0);
                probe.connect(pick, dot, 1);
                let mut measured = self.field(original, &probe, (dot, 0), false, true, false)?;
                let pick_slot = measured.ev.slots[&pick];
                let (origin, cell, dims, pts) = grid_box(lo, hi, MEASURE_POINTS, reach);
                // Curvature over at least a cell and a half, so its edges are wider than the grid's cells.
                let sm_slot = measured.ev.slots[&id];
                measured.ev.set_params(sm_slot + 6, &[1.5 * cell]);
                let mut values = vec![0.0; pts.len() * 3];
                for k in 0..3 {
                    let mut unit = [0.0; 3];
                    unit[k] = 1.0;
                    measured.ev.set_params(pick_slot, &unit);
                    for (i, v) in measured.ev.distances(d, &pts).into_iter().enumerate() {
                        values[i * 3 + k] = v;
                    }
                }
                (self.log)(&format!("Surface Measure: measured on a {}x{}x{} grid in {:.1} s", dims[0], dims[1], dims[2], started.elapsed().as_secs_f32()));
                self.cache.grids.insert(key, std::sync::Arc::new(GridBake { origin, cell, dims, values }));
            }
            self.cache.grids_used.insert(key);
            let b = self.cache.grids[&key].clone();
            if !ev.bake_grid(slot + 1, b.origin, b.cell, b.dims, &b.values) {
                return Err("Surface Measure: its grid does not fit in the shader's parameters (with the other grids)".into());
            }
        }
        // Cached nodes (the field view): their value baked on a grid as Surface Measure's is, one number per point.
        let seen = if cached { self.cache.view_box } else { None };
        let (view_lo, view_hi) = seen.unwrap_or((lo, hi));
        // Room for the edits after the cache to move the surface, which the reach does not count.
        let view_pad = reach + 0.05 * (0..3).map(|a| view_hi[a] - view_lo[a]).fold(0.0, f32::max);
        for (id, header) in ev.grids.clone() {
            if let NodeKind::Blur { radius } = g.nodes[&id].kind {
                // Unwired, its grid stays unbaked: it reads as far from any surface.
                let Some(src) = g.input_from(id, 0) else { continue };
                if lo == hi {
                    return Err("Blur needs a Load Mesh or Load SDF in its field, to know where to blur".into());
                }
                let radius = radius.max(0.0);
                let key = self.cone_key(lowered, id, 3);
                if !self.cache.grids.get(&key).is_some_and(|g| seen.is_none() || g.suits(view_lo, view_hi, view_pad)) {
                    let started = std::time::Instant::now();
                    let real = self.field(original, lowered, src, false, false, false)?;
                    // Three standard deviations of room, so the box's edge does not show in the blur.
                    let (origin, cell, dims, pts) = grid_box(view_lo, view_hi, CACHE_POINTS, view_pad + 3.0 * radius);
                    let mut values = real.ev.distances(d, &pts);
                    gaussian_blur(&mut values, dims, radius / cell);
                    (self.log)(&format!("Blur: node {id} blurred on a {}x{}x{} grid in {:.1} s", dims[0], dims[1], dims[2], started.elapsed().as_secs_f32()));
                    self.cache.grids.insert(key, std::sync::Arc::new(GridBake { origin, cell, dims, values }));
                }
                self.cache.grids_used.insert(key);
                let b = self.cache.grids[&key].clone();
                if !ev.bake_grid(header, b.origin, b.cell, b.dims, &b.values) {
                    return Err("Blur: its grid does not fit in the shader's parameters (with the other grids)".into());
                }
                continue;
            }
            // The node's resolution: n³ points (0, Auto: as many as a Surface Measure's).
            let points = match original.nodes.get(&id).and_then(|n| n.cache) {
                Some(n) if n > 0 => (n as f32).powi(3),
                _ => CACHE_POINTS,
            };
            let key = self.cone_key(lowered, id, 1) ^ (points as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            if !self.cache.grids.get(&key).is_some_and(|g| seen.is_none() || g.suits(view_lo, view_hi, view_pad)) {
                let started = std::time::Instant::now();
                let real = self.field(original, lowered, (id, 0), false, false, false)?;
                let (origin, cell, dims, pts) = grid_box(view_lo, view_hi, points, view_pad);
                let values = real.ev.distances(d, &pts);
                (self.log)(&format!("cache: node {id} baked on a {}x{}x{} grid in {:.1} s", dims[0], dims[1], dims[2], started.elapsed().as_secs_f32()));
                self.cache.grids.insert(key, std::sync::Arc::new(GridBake { origin, cell, dims, values }));
            }
            self.cache.grids_used.insert(key);
            let b = self.cache.grids[&key].clone();
            if !ev.bake_grid(header, b.origin, b.cell, b.dims, &b.values) {
                return Err("the cached nodes' grids do not fit in the shader's parameters: switch some caches off".into());
            }
        }
        Ok(FieldSource { ev, lo: view_lo, hi: view_hi, reach, land, lift, objects, _loaded: loaded })
    }

    /// What node `id`'s value depends on: its upstream nodes (kinds and mute, not where they sit), their wires, the seed,
    /// and the files they read (`.sdf` reloads, mesh files' times). `tag` tells apart grids of one node (a Surface
    /// Measure's three numbers, a cache's one).
    fn cone_key(&self, g: &Graph, id: NodeId, tag: u8) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut cone = std::collections::BTreeSet::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            if g.nodes.contains_key(&n) && cone.insert(n) {
                stack.extend(g.edges.iter().filter(|e| e.to == n).map(|e| e.from));
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (tag, id, self.seed).hash(&mut h);
        let mut sdfs = Vec::new();
        for n in &cone {
            let node = &g.nodes[n];
            (n, serde_json::to_string(&node.kind).unwrap_or_default(), node.muted).hash(&mut h);
            match &node.kind {
                NodeKind::LoadSdf(p) => sdfs.push(p.file.clone()),
                NodeKind::QuadMesh(p) => sdfs.push(p.file.clone()),
                NodeKind::ScatterSurface(p) => sdfs.push(p.file.clone()),
                NodeKind::LoadMesh(p) => std::fs::metadata(self.resolve(&p.path)).and_then(|m| m.modified()).ok().hash(&mut h),
                _ => {}
            }
        }
        for e in g.edges.iter().filter(|e| cone.contains(&e.to)) {
            (e.from, e.from_port, e.to, e.port).hash(&mut h);
        }
        crate::sdf_node::stamp(sdfs.iter().map(|s| s.as_str())).hash(&mut h);
        h.finish()
    }

    /// Starts a build that keeps only the grids it uses (`end_grids`).
    fn begin_grids(&mut self) {
        self.cache.grids_used.clear();
    }

    /// Drops the baked grids the build did not use (each is tens of MB).
    fn end_grids(&mut self) {
        let used = std::mem::take(&mut self.cache.grids_used);
        self.cache.grids.retain(|k, _| used.contains(k));
        self.cache.shapes.retain(|k, _| used.contains(k));
    }

    fn output_path(&self, o: &OutParams, suffix: &str, ext: &str) -> PathBuf {
        let dir = if !o.folder.is_empty() {
            self.resolve(&o.folder)
        } else {
            // Nothing chosen: the library's Bakes folder when there is one, else next to the graph.
            crate::library::dir(crate::library::Kind::Bake).filter(|d| d.is_dir()).unwrap_or_else(|| self.base.clone())
        };
        let _ = std::fs::create_dir_all(&dir);
        let stem = self.batch_file.as_ref().and_then(|f| f.file_stem()).map(|s| s.to_string_lossy().into_owned());
        let chunk = self.cache.chunk.map_or(String::new(), |(cx, cy)| format!("_{cy:02}_{cx:02}"));
        let name = format!("{}{chunk}{suffix}", expand_tags(&o.name, stem.as_deref(), self.seed, &self.tags));
        // An existing file is overwritten: a rerun must keep the same names.
        dir.join(format!("{name}.{ext}"))
    }

    /// The field that feeds the first Remesh upstream of the first mesh output, ready to be drawn by ray marching.
    #[cfg(test)]
    pub fn field_view(&mut self, graph: &Graph) -> Result<FieldView, String> {
        self.view(graph, None, None)
    }

    /// `field_view`, of the field of node `shown` in place of the one the Remesh reads, when it makes one with a surface
    /// to look for (a number, from a Load SDF or mesh), and with the surface coloured by the value of node `tint` (a mask
    /// being built), when there is one.
    pub fn view(&mut self, graph: &Graph, shown: Option<NodeId>, tint: Option<NodeId>) -> Result<FieldView, String> {
        self.view_tints(graph, shown, &tint.map(|t| (t, 0)).into_iter().collect::<Vec<_>>())
    }

    /// `view`, with the surface coloured by one value (a mask: blue to red) or by three (red, green, blue, 0..1 each).
    pub fn view_tints(&mut self, graph: &Graph, shown: Option<NodeId>, tints: &[(NodeId, usize)]) -> Result<FieldView, String> {
        let lowered = lowered_mesh(graph, &self.base)?;
        let mut src = match view_source(graph) {
            Some(src) => src,
            None => (shown.ok_or("no field to show: preview a field node, or wire one into Remesh, Bake or Displace")?, 0),
        };
        let mut fields: Fields = BTreeMap::new();
        // The bounds a mesher needs can be many times the shape's size (copies scattered on a surface), which would draw it
        // small and coarse here, so the view frames and caches what is there. A terrain keeps its own box.
        // The bounds a mesher needs can be many times the shape's size (copies scattered on a surface), which would draw it
        // small and coarse here, so the view frames and caches what is there.
        // A node that cannot be shown (a vector, a value with no surface in it) leaves the view as it was.
        let asked = shown.filter(|id| graph.nodes.contains_key(id) && graph.output_type(*id) == crate::graph::PortType::Float).and_then(|id| Some(((id, 0), self.surface_box(graph, &lowered, (id, 0)).ok()??)));
        self.cache.view_box = match asked {
            Some((node, found)) => {
                src = node;
                found
            }
            None => self.surface_box(graph, &lowered, src)?.flatten(),
        };
        self.begin_grids();
        let field = self.field_for(graph, &lowered, src, true, true, &mut fields)?;
        // A tint that cannot be built (a node that is not a field) leaves the view untinted rather than broken.
        let tint: Vec<_> = tints.iter().filter(|(id, _)| graph.nodes.contains_key(id)).filter_map(|&t| self.field_for(graph, &lowered, t, false, true, &mut fields).ok()).collect();
        let tint = if tint.len() == tints.len() && matches!(tint.len(), 1 | 3) { tint } else { Vec::new() };
        self.end_grids();
        Ok(FieldView(field, tint))
    }

    /// Where the surface of `src`'s field is: None when there is none to be found, Some(None) for a terrain, which keeps
    /// its own box.
    fn surface_box(&mut self, graph: &Graph, lowered: &Graph, src: (NodeId, usize)) -> Result<Option<Option<([f32; 3], [f32; 3])>>, String> {
        let real = self.field(graph, lowered, src, true, false, false)?;
        if real.land.is_some() {
            return Ok(Some(None));
        }
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        // Each way of reading the field is a shader of its own to compile (seconds for a heavy graph), so look with the one
        // that is built anyway: marching for the view itself, point reads for the bake of a cached node.
        let (lo, hi) = (real.lo.map(|v| v - real.reach), real.hi.map(|v| v + real.reach));
        let found = if graph.nodes.values().any(|n| n.cache.is_some() && !n.muted) { tight_box(lo, hi, |p| real.ev.distances(d, p)) } else { marched_box(&real.ev, d, lo, hi) };
        Ok(found.map(Some))
    }

    /// The range of every float and vector wire of `graph`, as the wire labels show it: the values sampled on a grid over
    /// the fields' bounds (approximate: the true range can be wider). Each wire is compiled as a field of its own, so a
    /// big graph takes a while; wires that cannot be built get no label. Keyed by the wire's source as drawn.
    pub fn wire_ranges(&mut self, graph: &Graph) -> Result<BTreeMap<(NodeId, usize), String>, String> {
        /// Wires beyond this many are left unlabelled: each costs a shader compile.
        const MOST_WIRES: usize = 40;
        const SAMPLES: usize = 20;
        let lowered = lowered_mesh(graph, &self.base)?;
        let mut probed = lowered.clone();
        // (the wire as drawn, the field source of each component).
        let mut wires: Vec<((NodeId, usize), Vec<(NodeId, usize)>)> = Vec::new();
        for e in &graph.edges {
            let vector = match graph.output_type_at(e.from, e.from_port) {
                crate::graph::PortType::Float => false,
                crate::graph::PortType::Vector => true,
                _ => continue,
            };
            if wires.len() >= MOST_WIRES || wires.iter().any(|w| w.0 == (e.from, e.from_port)) {
                continue;
            }
            let Some((src, port)) = lowered.input_from(e.to, e.port) else { continue };
            let sources = if vector {
                let split = probed.add(NodeKind::Separate, [0.0; 2]);
                probed.connect_from(src, port, split, 0);
                (0..3).map(|c| (split, c)).collect()
            } else {
                vec![(src, port)]
            };
            wires.push(((e.from, e.from_port), sources));
        }
        let mut fields: Fields = BTreeMap::new();
        self.begin_grids();
        let built: Vec<_> = wires
            .iter()
            .map(|(wire, sources)| {
                let parts: Option<Vec<_>> = sources.iter().map(|&s| self.field_for(graph, &probed, s, false, false, &mut fields).ok()).collect();
                (*wire, parts)
            })
            .collect();
        self.end_grids();
        // One box for all of them: where the meshes and shapes are, or the unit cube when the graph has none.
        let mut bounds: Option<([f32; 3], [f32; 3])> = None;
        for field in built.iter().filter_map(|(_, parts)| parts.as_ref()).flatten().filter(|f| f.lo != f.hi) {
            let (lo, hi) = bounds.get_or_insert((field.lo, field.hi));
            for a in 0..3 {
                lo[a] = lo[a].min(field.lo[a]);
                hi[a] = hi[a].max(field.hi[a]);
            }
        }
        let (lo, hi) = bounds.unwrap_or(([0.0; 3], [1.0; 3]));
        let points: Vec<[f32; 3]> = (0..SAMPLES * SAMPLES * SAMPLES)
            .map(|i| {
                let cell = [i % SAMPLES, i / SAMPLES % SAMPLES, i / (SAMPLES * SAMPLES)];
                std::array::from_fn(|a| lo[a] + (hi[a] - lo[a]) * (cell[a] as f32 + 0.5) / SAMPLES as f32)
            })
            .collect();
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let mut labels = BTreeMap::new();
        for (wire, parts) in built {
            let Some(parts) = parts else { continue };
            let ranges: Option<Vec<(f32, f32)>> = parts.iter().map(|f| crate::wire_values::range(&f.ev.distances(d, &points))).collect();
            if let Some(ranges) = ranges {
                labels.insert(wire, crate::wire_values::text(&ranges));
            }
        }
        Ok(labels)
    }

    /// The mesh `step` (a Remesh, Subdivide or Displace) makes, or with no step the first Remesh result upstream of the
    /// first mesh output: a quick look while the noise graphs are being tuned.
    pub fn preview(&mut self, graph: &Graph, step: Option<NodeId>) -> Result<RawMesh, String> {
        Ok(match self.preview_shown(graph, step)? {
            Shown::Mesh(m) => m,
            Shown::Uv(u) => RawMesh { positions: u.positions, normals: u.normals, triangles: u.triangles, patch_edges: Vec::new(), quad_id: u.quad_id },
        })
    }

    /// `preview`, keeping the UVs when the step makes them (Auto UVs, Transfer UVs).
    pub fn preview_shown(&mut self, graph: &Graph, step: Option<NodeId>) -> Result<Shown, String> {
        let lowered = lowered_mesh(graph, &self.base)?;
        let step = step.filter(|id| graph.nodes.get(id).is_some_and(|n| matches!(n.kind, NodeKind::Remesh { .. } | NodeKind::QuadMesh(_) | NodeKind::Subdivide(_) | NodeKind::Displace(_) | NodeKind::AutoUv(_) | NodeKind::TransferUv)));
        let at = match step {
            Some(id) => id,
            None => {
                let Some(out) = graph.nodes.iter().find(|(_, n)| matches!(n.kind, NodeKind::OutMesh(_))).map(|(id, _)| *id) else { return Err("the graph has no Mesh output node".into()) };
                // Walk back along mesh wires to the Remesh node.
                let mut at = graph.input_from(out, 0).ok_or("the Mesh output has nothing connected")?.0;
                for _ in 0..graph.nodes.len() {
                    if matches!(graph.nodes[&at].kind, NodeKind::Remesh { .. } | NodeKind::QuadMesh(_)) {
                        break;
                    }
                    at = graph.input_from(at, 0).ok_or("the chain before the Mesh output has no Remesh node")?.0;
                }
                at
            }
        };
        let mut memo = BTreeMap::new();
        let mut fields: Fields = BTreeMap::new();
        self.begin_grids();
        let value = self.value(graph, &lowered, at, &mut memo, &mut fields)?;
        self.end_grids();
        self.trim_values(graph);
        let shown = match value {
            Value::Mesh(m) => Shown::Mesh(m),
            Value::Uv(u) => Shown::Uv(u),
            _ => return Err("no Remesh node found upstream of the Mesh output".into()),
        };
        self.cache.preview_faces = self.cache.faces.get(&at).filter(|_| matches!(graph.nodes[&at].kind, NodeKind::QuadMesh(_))).cloned().or_else(|| shown.marked_faces());
        Ok(shown)
    }

    /// Runs the operation nodes upstream of every output node and writes the files; returns the files written.
    /// Runs the graph; with a terrain cut into chunks it runs once for every chunk, file names ending `_row_column`.
    pub fn run(&mut self, graph: &Graph) -> Result<Vec<PathBuf>, String> {
        let with_images = crate::field_images::baked(graph)?;
        let graph = with_images.as_ref().unwrap_or(graph);
        let n = graph.nodes.values().filter(|n| !n.muted).filter_map(|n| if let NodeKind::LoadMesh(p) = &n.kind { Some(p) } else { None }).filter(|p| crate::landscape_field::is_heightmap(&p.path)).map(|p| p.chunks).max().unwrap_or(1);
        if n <= 1 {
            self.cache.chunk = None;
            return self.run_once(graph);
        }
        let mut written = Vec::new();
        let mut manifest = Vec::new();
        let result: Result<(), String> = (|| {
            for cy in 0..n {
                for cx in 0..n {
                    self.cache.chunk = Some((cx, cy));
                    (self.log)(&format!("chunk {} of {}: row {cy}, column {cx}", cy * n + cx + 1, n * n));
                    let files = self.run_once(graph)?;
                    let (x0, y0, size) = self.cache.chunk_box.unwrap_or_default();
                    manifest.push(serde_json::json!({"row": cy, "column": cx, "origin": [x0, y0], "size": size, "files": files.iter().map(|f| f.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned())).collect::<Vec<_>>()}));
                    written.extend(files);
                }
            }
            Ok(())
        })();
        self.cache.chunk = None;
        result?;
        // Next to the files: where each chunk is (the meshes already hold their world positions, in the field's units).
        if let Some(dir) = written.first().and_then(|f| f.parent()) {
            let path = dir.join("terrain_chunks.json");
            let terrain = graph.nodes.values().filter_map(|n| if let NodeKind::LoadMesh(p) = &n.kind { Some(p) } else { None }).find(|p| crate::landscape_field::is_heightmap(&p.path));
            let water_cm = terrain.and_then(|p| crate::landscape_field::water_level_cm(&resolve_in(&self.base, &p.path)));
            // The paint layers baked per chunk: the first four of the terrain's maps are the channels of the "splat" image.
            let colours = terrain.map(|p| crate::landscape_field::sidecar_layer_colours(&resolve_in(&self.base, &p.path))).unwrap_or_default();
            let layers: Vec<_> = terrain.map(|p| p.maps.iter().take(4).enumerate().map(|(k, name)| serde_json::json!({"name": name, "channel": "rgba".chars().nth(k).map(String::from).unwrap_or_default(), "color": colours.iter().find(|(n, _)| n == name).map_or([0.5; 3], |(_, c)| *c)})).collect()).unwrap_or_default();
            let json = serde_json::json!({"chunks_per_side": n, "unit_cm": terrain.map_or(1.0, |p| p.unit_cm), "water_level_cm": water_cm, "layers": layers, "chunks": manifest});
            std::fs::write(&path, serde_json::to_string_pretty(&json).unwrap_or_default()).map_err(|e| format!("{}: {e}", path.display()))?;
            (self.log)(&format!("wrote {}", path.display()));
        }
        Ok(written)
    }

    fn run_once(&mut self, graph: &Graph) -> Result<Vec<PathBuf>, String> {
        for key in std::mem::take(&mut self.cache.batch_keys) {
            self.cache.meshes.remove(&key);
        }
        self.cache.last_shown = None;
        self.cache.baked_shown = None;
        self.cache.preview_faces = None;
        let lowered = lowered_mesh(graph, &self.base)?;
        let outputs: Vec<NodeId> = graph.nodes.iter().filter(|(_, n)| matches!(n.kind, NodeKind::OutMesh(_) | NodeKind::OutImage(_)) && !n.muted).map(|(id, _)| *id).collect();
        if outputs.is_empty() {
            return Err("the graph has no Mesh or Image output node".into());
        }
        let mut memo: BTreeMap<NodeId, Value> = BTreeMap::new();
        let mut fields: Fields = BTreeMap::new();
        let mut written = Vec::new();
        self.begin_grids();
        let terrain = graph.nodes.values().any(|n| matches!(&n.kind, NodeKind::LoadMesh(p) if crate::landscape_field::is_heightmap(&p.path)));
        for out in outputs {
            let Some((src, port)) = graph.input_from(out, 0) else { return Err(format!("output node {out} has nothing connected")) };
            let value = match self.value(graph, &lowered, src, &mut memo, &mut fields)? {
                // A loaded mesh is written as it is: with its own UVs when it has them.
                Value::Source(m) => match source_uv(&m) {
                    Some(uv) => Value::Uv(uv),
                    None => Value::Mesh(source_raw(&m)),
                },
                v => v,
            };
            match (&graph.nodes[&out].kind, value) {
                (NodeKind::OutMesh(o), Value::Uv(mut uv)) => {
                    if o.centre && !terrain {
                        centre_on_origin(&mut uv.positions);
                    }
                    if self.cache.last_shown.is_none() {
                        let shown = Shown::Uv(uv.clone());
                        self.cache.preview_faces = shown.marked_faces();
                        self.cache.last_shown = Some(shown);
                    }
                    let path = self.output_path(o, "", if o.glb { "glb" } else if o.ply { "ply" } else { "obj" });
                    if o.quads && !o.glb && !o.ply {
                        let (quads, triangles) = uv.write_obj_quads(&path, &crate::surface::material_name(&path)).map_err(|e| format!("{}: {e}", path.display()))?;
                        (self.log)(&format!("{quads} quads and {triangles} triangles"));
                    } else {
                    (if o.glb { crate::meshformats::write_glb(&path, &uv.positions, &uv.normals, Some(&uv.uvs), &uv.triangles) } else if o.ply { uv.write_ply(&path) } else { uv.write_obj(&path) }).map_err(|e| format!("{}: {e}", path.display()))?;
                    }
                    (self.log)(&format!("wrote {}", path.display()));
                    written.push(path);
                }
                (NodeKind::OutMesh(o), Value::Mesh(mut mesh)) => {
                    if o.centre && !terrain {
                        centre_on_origin(&mut mesh.positions);
                    }
                    if self.cache.last_shown.is_none() {
                        self.cache.last_shown = Some(Shown::Mesh(mesh.clone()));
                        self.cache.preview_faces = self.cache.faces.get(&src).filter(|f| matches!(graph.nodes[&src].kind, NodeKind::QuadMesh(_)) && f.first().is_none_or(|f| f.len() > 2)).cloned().or_else(|| self.cache.last_shown.as_ref().and_then(Shown::marked_faces));
                    }
                    let path = self.output_path(o, "", if o.glb { "glb" } else if o.ply { "ply" } else { "obj" });
                    let quads = o.quads && !o.glb && !o.ply;
                    if quads {
                        // Straight from a node that knows its faces, those are written; else triangles are paired up.
                        let poly = match self.cache.faces.get(&src).filter(|f| matches!(graph.nodes[&src].kind, NodeKind::QuadMesh(_)) && f.first().is_none_or(|f| f.len() > 2)) {
                            Some(faces) => crate::polymesh::PolyMesh { positions: mesh.positions.clone(), normals: mesh.normals.clone(), faces: faces.to_vec() },
                            None => crate::polymesh::PolyMesh::from_triangles(&mesh),
                        };
                        (self.log)(&format!("{} quads and {} triangles", poly.quad_count(), poly.faces.len() - poly.quad_count()));
                        poly.write_obj(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                    } else {
                        (if o.glb { crate::meshformats::write_glb(&path, &mesh.positions, &mesh.normals, None, &mesh.triangles) } else if o.ply { mesh.write_ply(&path) } else { mesh.write_obj(&path) }).map_err(|e| format!("{}: {e}", path.display()))?;
                    }
                    (self.log)(&format!("wrote {}", path.display()));
                    written.push(path);
                }
                (NodeKind::OutImage(o), Value::Images(images)) => {
                    let Some(image) = images.get(port) else { return Err(format!("output node {out} reads image {port}, which the Bake node does not produce")) };
                    // `<name>_<map>.<ext>` (T_Rock_normal_base.png), or the map where a `{map}` tag puts it; an empty name is the map alone.
                    let path = if o.name.is_empty() {
                        self.output_path(&OutParams { name: image.label.to_string(), ..o.clone() }, "", o.image.extension())
                    } else if o.name.contains("{map}") {
                        self.output_path(&OutParams { name: o.name.replace("{map}", &image.label), ..o.clone() }, "", o.image.extension())
                    } else {
                        self.output_path(o, &format!("_{}", image.label), o.image.extension())
                    };
                    if written.contains(&path) {
                        return Err(format!("two outputs would both write {}; give them different names", path.display()));
                    }
                    image.write(&path, o.image)?;
                    (self.log)(&format!("wrote {}", path.display()));
                    written.push(path);
                }
                (NodeKind::OutMesh(_), _) => return Err(format!("output node {out} needs a mesh")),
                _ => return Err(format!("output node {out} needs an image from a Bake node")),
            }
        }
        if self.cache.last_shown.is_none() {
            self.cache.last_shown = self.cache.baked_shown.take();
            self.cache.preview_faces = self.cache.last_shown.as_ref().and_then(Shown::marked_faces);
        }
        self.end_grids();
        self.trim_values(graph);
        Ok(written)
    }

    /// The field of `src` cut to the positive side of the planes (axis, coordinate): its maximum with `coordinate - x` for each. The box
    /// the meshers search is cut to match (with a margin for the grid), so half the volume is meshed. The cap sits `nudge` inside the
    /// kept side, so it does not lie exactly on the sample planes of a symmetric shape's grid; the border is snapped back to the
    /// plane after meshing.
    fn field_cut(&mut self, original: &Graph, lowered: &Graph, src: (NodeId, usize), planes: &[(usize, f64)], nudge: f32) -> Result<FieldSource, String> {
        let mut probe = lowered.clone();
        let mut cut = src;
        let mut unit_nodes = Vec::new();
        for &(axis, c) in planes {
            let c = c + nudge as f64;
            let mut unit = [0.0; 3];
            unit[axis] = 1.0;
            let position = probe.add(NodeKind::position(), [0.0; 2]);
            let pick = probe.add(NodeKind::Vec3(unit), [0.0; 2]);
            let along = probe.add(NodeKind::Math { op: crate::graph::MathOp::Dot, a: 0.0, b: 0.0, c: 0.0 }, [0.0; 2]);
            probe.connect(position, along, 0);
            probe.connect(pick, along, 1);
            // The distance into the removed side, negative on the kept one.
            let beyond = probe.add(NodeKind::Math { op: crate::graph::MathOp::Subtract, a: c as f32, b: 0.0, c: 0.0 }, [0.0; 2]);
            probe.connect(along, beyond, 1);
            let max = probe.add(NodeKind::Math { op: crate::graph::MathOp::Max, a: 0.0, b: 0.0, c: 0.0 }, [0.0; 2]);
            probe.connect_from(cut.0, cut.1, max, 0);
            probe.connect(beyond, max, 1);
            cut = (max, 0);
            unit_nodes.push((axis, c));
        }
        let mut field = self.field(original, &probe, cut, true, false, false)?;
        let longest = (0..3).map(|a| field.hi[a] - field.lo[a]).fold(0.0, f32::max);
        for (axis, c) in unit_nodes {
            // A margin on the removed side, so a grid has samples outside the cap and closes it.
            field.lo[axis] = field.lo[axis].max(c as f32 - 0.06 * longest);
            if field.hi[axis] < field.lo[axis] {
                return Err(format!("symmetry: the plane at {c} is past the shape: nothing is left on its positive side"));
            }
        }
        Ok(field)
    }

    /// The box a mesher samples: around the surface, with a margin, and never past the field's own box. That one can be
    /// many times the shape's size (copies scattered on a surface), which would leave the shape a few samples of the grid.
    fn mesh_box(field: &FieldSource) -> ([f32; 3], [f32; 3]) {
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        if field.land.is_none()
            && let Some((lo, hi)) = tight_box(field.lo.map(|v| v - field.reach), field.hi.map(|v| v + field.reach), |p| field.ev.distances(d, p))
        {
            let margin = 0.04 * (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max);
            return ([0, 1, 2].map(|a| (lo[a] - margin).max(field.lo[a])), [0, 1, 2].map(|a| (hi[a] + margin).min(field.hi[a])));
        }
        (field.lo, field.hi)
    }

    fn field_for(&mut self, original: &Graph, lowered: &Graph, src: (NodeId, usize), require_mesh: bool, cached: bool, fields: &mut Fields) -> Result<std::rc::Rc<FieldSource>, String> {
        if let Some(f) = fields.get(&(src.0, src.1, require_mesh)) {
            return Ok(f.clone());
        }
        let f = std::rc::Rc::new(self.field(original, lowered, src, require_mesh, false, cached)?);
        fields.insert((src.0, src.1, require_mesh), f.clone());
        Ok(f)
    }

    /// The image on input `port` of node `id`: the output of a Bake or image node it is wired to.
    fn image_in(&mut self, original: &Graph, lowered: &Graph, id: NodeId, port: usize, memo: &mut BTreeMap<NodeId, Value>, fields: &mut Fields) -> Result<Option<crate::bake::Image>, String> {
        let Some((src, sport)) = original.input_from(id, port) else { return Ok(None) };
        match self.value(original, lowered, src, memo, fields)? {
            Value::Images(images) => images.get(sport).cloned().map(Some).ok_or_else(|| format!("node {id} reads image {sport} of node {src}, which has no such output")),
            _ => Err(format!("node {id} input {} needs an image", port + 1)),
        }
    }

    /// The triangle mesh node `src` made (a Remesh, say), or a loaded mesh file's triangles; UVs are dropped.
    fn mesh_in(&mut self, original: &Graph, lowered: &Graph, src: NodeId, memo: &mut BTreeMap<NodeId, Value>, fields: &mut Fields, id: NodeId, name: &str) -> Result<RawMesh, String> {
        match self.value(original, lowered, src, memo, fields)? {
            Value::Mesh(m) => Ok(m),
            Value::Source(s) => Ok(source_raw(&s)),
            _ => Err(format!("node {id} ({name}) needs a mesh without UVs: put it before Auto UVs")),
        }
    }

    /// The mesh with UVs node `src` made (Auto UVs, Transfer UVs), or a loaded mesh file with its own UVs; and whether
    /// it is a loaded file (a mesh not made from the field, such as a trim sheet's plane).
    fn uv_in(&mut self, original: &Graph, lowered: &Graph, src: NodeId, memo: &mut BTreeMap<NodeId, Value>, fields: &mut Fields, id: NodeId, name: &str) -> Result<(crate::uvgen::UvMesh, bool), String> {
        match self.value(original, lowered, src, memo, fields)? {
            Value::Uv(u) => Ok((u, false)),
            Value::Source(s) => source_uv(&s).map(|u| (u, true)).ok_or_else(|| format!("node {id} ({name}): the loaded mesh has no UVs; put Auto UVs after the Load Mesh")),
            _ => Err(format!("node {id} ({name}) needs a mesh with UVs: a Load Mesh with UVs, or Auto UVs before it")),
        }
    }

    /// A vector field at `points`, one component at a time: the field's Dot with a unit vector whose value is set between
    /// passes, so the shader is built once.
    fn sample_vector(&mut self, original: &Graph, lowered: &Graph, src: (NodeId, usize), d: Displace, points: &[[f32; 3]]) -> Result<Vec<[f32; 3]>, String> {
        let mut measured = self.vector_probe(original, lowered, src, true)?;
        Ok(measured.sample(d, points))
    }

    /// The field that `sample_vector` reads a vector field through, built once. `live`: Surface Measure nodes measure as
    /// read (as `field`); a Bake's colour reads their grids, as its custom maps do.
    fn vector_probe(&mut self, original: &Graph, lowered: &Graph, src: (NodeId, usize), live: bool) -> Result<VectorProbe, String> {
        let src = in_lowered(lowered, src);
        let mut probe = lowered.clone();
        let pick = probe.add(NodeKind::Vec3([1.0, 0.0, 0.0]), [0.0; 2]);
        let dot = probe.add(NodeKind::Math { op: crate::graph::MathOp::Dot, a: 0.0, b: 0.0, c: 0.0 }, [0.0; 2]);
        probe.connect_from(src.0, src.1, dot, 0);
        probe.connect(pick, dot, 1);
        let field = self.field(original, &probe, (dot, 0), false, live, false)?;
        let slot = field.ev.slots[&pick];
        Ok(VectorProbe { field, slot })
    }

    fn value(&mut self, original: &Graph, lowered: &Graph, id: NodeId, memo: &mut BTreeMap<NodeId, Value>, fields: &mut Fields) -> Result<Value, String> {
        if let Some(v) = memo.get(&id) {
            return Ok(v.clone());
        }
        if CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let node = original.nodes.get(&id).ok_or("a wire reads a missing node")?;
        let input = |port: usize| original.input_from(id, port).ok_or_else(|| format!("node {id} has input {} unconnected", port + 1));
        // A node that makes a mesh and has made this one before, from the same settings and the same inputs, is not run again.
        let key = (matches!(node.kind, NodeKind::QuadMesh(_) | NodeKind::Remesh { .. } | NodeKind::Subdivide(_) | NodeKind::Displace(_) | NodeKind::TransferUv | NodeKind::AutoUv(_)) && self.cache.chunk.is_none()).then(|| self.value_key(original, id));
        let reused = key.and_then(|k| self.reuse(id, k));
        if reused.is_some() {
            (self.log)(&format!("node {id}: reused what it made last time"));
        }
        let v = match reused { Some(v) => v, None => match &node.kind {
            NodeKind::QuadMesh(p) => {
                let node_started = std::time::Instant::now();
                if p.file.is_empty() {
                    return Err(format!("node {id} (Quad Mesh) has no file chosen"));
                }
                let found = crate::sdf_node::resolve(&p.file);
                let path = if std::path::Path::new(&found).is_file() { PathBuf::from(found) } else { self.resolve(&p.file) };
                let file = crate::sdf_file::SdfFile::load(&path)?;
                let planes = p.symmetry.planes();
                if !planes.is_empty() && p.method == crate::sdf_quads::QuadMethod::Patches {
                    return Err(format!("node {id} (Quad Mesh): symmetry does not work with the Patches method (it leaves holes that the cut makes worse); use Field-aligned or Shape patches, or set symmetry to None"));
                }
                let nudge = if p.method == crate::sdf_quads::QuadMethod::ShapePatches { crate::symmetry::Nudge::Inside } else { crate::symmetry::Nudge::None };
                let file = if planes.is_empty() { file } else { crate::symmetry::half_file(&file, &planes, nudge).map_err(|e| format!("node {id} (Quad Mesh): {e}"))? };
                self.cache.faces.remove(&id);
                self.cache.borders.remove(&id);
                let mut mesh = {
                    let progress = self.progress.clone();
                    let tick = move |v| progress.store(v, std::sync::atomic::Ordering::Relaxed);
                    let edge = p.edge as f64;
                    match p.method {
                        crate::sdf_quads::QuadMethod::FieldAligned => {
                            let (mesh, faces) = crate::quadfield::mesh_file_mirrored(&file, edge, &p.layer, p.pure, true, p.patch_directions, &planes, &|q| q, self.log, &tick)?;
                            // Only a mirrored mesh keeps its quads this way: the writer would pair the triangles differently on each side.
                            if !planes.is_empty() {
                                self.cache.faces.insert(id, faces.into());
                            }
                            mesh
                        }
                        crate::sdf_quads::QuadMethod::Patches => crate::sdf_quads::mesh_file(&file, edge, &p.layer, &|q| q, self.log, &tick)?,
                        crate::sdf_quads::QuadMethod::ShapePatches if p.show_patches => {
                            // The "faces" are lines of two points, for the wireframe only: nothing writes them out.
                            let (mesh, lines) = crate::quadfield::shape_layout_file_mirrored(&file, edge, &p.layer, p.cut_strips, p.fold_narrow as f64, crate::quadfield::RELAX_ROUNDS, crate::quadfield::TILE_FILL, &planes, self.log, &tick)?;
                            self.cache.faces.insert(id, lines.into());
                            mesh
                        }
                        crate::sdf_quads::QuadMethod::ShapePatches => {
                            let (mut mesh, faces, borders) = crate::quadfield::shape_patches_file_mirrored(&file, edge, &p.layer, p.cut_strips, p.fold_narrow as f64, crate::quadfield::RELAX_ROUNDS, crate::quadfield::TILE_FILL, &planes, self.log, &tick)?;
                            mesh.patch_edges = borders.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
                            self.cache.faces.insert(id, faces.into());
                            self.cache.borders.insert(id, borders.into());
                            mesh
                        }
                    }
                };
                mesh.recompute_normals();
                (self.log)(&format!("  {} triangles in all", mesh.triangles.len()));
                (self.log)(&format!("  took: {:.2} s to make the quad mesh", node_started.elapsed().as_secs_f32()));
                Value::Mesh(mesh)
            }
            NodeKind::Remesh { triangles, adaptivity, mesher, auto_detail, symmetry } => {
                let uncut = self.field_for(original, lowered, input(0)?, true, false, fields)?;
                let planes = symmetry.planes();
                if !planes.is_empty() && uncut.land.is_some() {
                    return Err(format!("node {id} (Remesh): symmetry does not apply to a terrain (its chunks are cut from one lattice); set it to None"));
                }
                let field = if planes.is_empty() { uncut.clone() } else { {
                    let (lo, hi) = Self::mesh_box(&uncut);
                    let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max);
                    // Adaptive meshing shrinks its triangles along a cap's sharp rim: it meshes past the plane instead and the mesh is cut.
                    let past = if *mesher == crate::graph::Mesher::Adaptive { -0.1 * longest } else { 0.0009 * longest };
                    std::rc::Rc::new(self.field_cut(original, lowered, input(0)?, &planes, past)?)
                } };
                let (lo, hi) = Self::mesh_box(&field);
                // A terrain keeps its own meshing (chunks cut from one lattice); the options below are for shapes.
                let mut triangles = *triangles;
                if let (true, None) = (*auto_detail, &field.land) {
                    let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
                    let norm = Normalization { center: [0.0; 3], scale: 1.0 };
                    let job = Job { ev: &field.ev, d, lo, hi, reach: field.reach, norm, settings: Settings { remesh: Some(triangles as usize), ..Default::default() } };
                    let (complexity, _) = job.complexity_probe(&self.progress);
                    // 1 is a sphere: plainer shapes get fewer triangles, complex ones more, within a factor of 4 either way.
                    let factor = complexity.clamp(0.4, 4.0);
                    let scaled = ((triangles as f32 * factor) as u32).max(200);
                    (self.log)(&format!("shape complexity {complexity:.2} (a sphere is 1): {triangles} x {factor:.2} = {scaled} triangles"));
                    triangles = scaled;
                }
                let triangles = self.max_triangles.map_or(triangles, |m| triangles.min(m));
                // The part that is meshed gets its share of the triangles; the mirrored copies make up the rest.
                // (The caps, or for Adaptive the margin past each plane, are dropped from what is meshed, so each plane asks for more than its share.)
                let per_plane = if *mesher == crate::graph::Mesher::Adaptive { 1.5f32 } else { 1.3 };
                let triangles = &if planes.is_empty() { triangles } else { ((triangles as f32 / symmetry.parts() as f32) * per_plane.powi(planes.len() as i32)) as u32 }.max(if planes.is_empty() { 0 } else { 100 });
                if let Some(land) = &field.land {
                    Value::Mesh(self.terrain_chunk(&field, land, *triangles as usize))
                } else {
                (self.log)(&format!("meshing to about {triangles} triangles ({mesher:?})"));
                let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
                let norm = Normalization { center: [0.0; 3], scale: 1.0 };
                let settings = Settings { remesh: Some(*triangles as usize), ..Default::default() };
                let job = Job { ev: &field.ev, d, lo, hi, reach: field.reach, norm, settings };
                let mut mesh = job.meshed(*mesher, *triangles as usize, *adaptivity, &self.progress);
                if mesh.triangles.len() * 10 < (*triangles as usize) * 7 {
                    (self.log)(&format!("note: Remesh made {} triangles, under 70% of the {triangles} asked for: the mesher's grid went coarse because the field has fine detail (displacement, noise) it cannot resolve. Mesh the clean shape and add the detail with a Displace node, or ask for more triangles.", mesh.triangles.len()));
                }
                if !planes.is_empty() {
                    let half = mesh.triangles.len();
                    let done = if *mesher == crate::graph::Mesher::Adaptive { crate::symmetry::mirror_triangles_clipped(&mut mesh, &planes) } else { crate::symmetry::mirror_triangles(&mut mesh, &planes) };
                    (self.log)(&format!("symmetry {:?}: meshed {half} triangles, {} cap triangles dropped, {} points welded on the planes, {} triangles in all", symmetry.mode, done.removed, done.welded, mesh.triangles.len()));
                }
                mesh.recompute_normals();
                // The numbers that say whether the remesh is any good: triangle shape, folds, distance from the field's surface.
                let diagonal = (0..3).map(|a| (uncut.hi[a] - uncut.lo[a]).powi(2)).sum::<f32>().sqrt();
                let report = crate::meshquality::report(&mesh).with_surface_error(&mesh, &mut |pts| uncut.ev.points(d, pts, 0.0005 * diagonal)).with_intersections(&mesh);
                for line in report.to_string().lines() {
                    (self.log)(&format!("  {line}"));
                }
                Value::Mesh(mesh)
                }
            }
            NodeKind::LoadMesh(p) => Value::Source(self.mesh(p)?.raw.clone()),
            NodeKind::TransferUv => {
                let (target_src, _) = input(0)?;
                let (source_src, _) = input(1)?;
                let Value::Mesh(target) = self.value(original, lowered, target_src, memo, fields)? else { return Err(format!("node {id} (Transfer UVs): the target needs a mesh without UVs, such as Remesh")) };
                let source = match self.value(original, lowered, source_src, memo, fields)? {
                    Value::Source(m) => m,
                    // The UVs of an unwrapped mesh (another level of detail, say) carried onto this one.
                    Value::Uv(u) => crate::mesh::Mesh { positions: u.positions.clone(), triangles: u.triangles.clone(), colors: Vec::new(), uvs: u.triangles.iter().map(|t| t.map(|i| [u.uvs[i as usize][0], 1.0 - u.uvs[i as usize][1]])).collect() },
                    _ => return Err(format!("node {id} (Transfer UVs): the UV source must be a Load Mesh's mesh output or a mesh with UVs")),
                };
                (self.log)("transferring UVs");
                let (mut uv, stats) = crate::uvtransfer::transfer(&target, &source)?;
                uv.patch_edges = target.patch_edges.clone();
                uv.quad_id = target.quad_id.clone();
                (self.log)(&format!("  {} island(s) used; {} corner(s) farther than 2% of the mesh size from the source surface", stats.islands, stats.far_corners));
                for line in crate::meshquality::uv_report(&uv, 512).to_string().lines() {
                    (self.log)(&format!("  {line}"));
                }
                Value::Uv(uv)
            }
            NodeKind::AutoUv(params) => {
                let (src, _) = input(0)?;
                let mesh = self.mesh_in(original, lowered, src, memo, fields, id, "Auto UVs")?;
                let mut uv = match (params.planar, self.cache.chunk_box) {
                    (true, Some((x0, y0, size))) => {
                        (self.log)("planar UVs from above");
                        crate::uvgen::planar(&mesh, x0, y0, size)
                    }
                    _ => {
                        if params.planar {
                            (self.log)("note: planar UVs are for terrain chunks (a Load Mesh with a heightmap before the Remesh); unwrapping this mesh instead");
                        }
                        (self.log)("unwrapping");
                        let started = std::time::Instant::now();
                        let uv = crate::uvgen::generate_logged(&mesh, params, self.log)?;
                        (self.log)(&format!("  took: {:.2} s to unwrap", started.elapsed().as_secs_f32()));
                        uv
                    }
                };
                uv.patch_edges = mesh.patch_edges.clone();
                uv.quad_id = mesh.quad_id.clone();
                let started = std::time::Instant::now();
                let report = crate::meshquality::uv_report(&uv, params.resolution as usize).to_string();
                for line in report.lines() {
                    (self.log)(&format!("  {line}"));
                }
                (self.log)(&format!("  took: {:.2} s for the UV report", started.elapsed().as_secs_f32()));
                Value::Uv(uv)
            }
            NodeKind::Subdivide(params) => {
                let (src, _) = input(0)?;
                let mesh = self.mesh_in(original, lowered, src, memo, fields, id, "Subdivide")?;
                (self.log)(&format!("subdividing {} triangles ({})", mesh.triangles.len(), params.method.label()));
                let started = std::time::Instant::now();
                let mut out = crate::subdivide::subdivide(&mesh, params).map_err(|e| format!("node {id} (Subdivide): {e}"))?;
                out.recompute_normals();
                (self.log)(&format!("  {} triangles", out.triangles.len()));
                (self.log)(&format!("  took: {:.2} s to subdivide", started.elapsed().as_secs_f32()));
                Value::Mesh(out)
            }
            NodeKind::Displace(params) => {
                let (src, _) = input(0)?;
                let field_src = input(1)?;
                let mut mesh = self.mesh_in(original, lowered, src, memo, fields, id, "Displace")?;
                let started = std::time::Instant::now();
                let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
                let points = mesh.positions.clone();
                let result = if original.output_type_at(field_src.0, field_src.1) == crate::graph::PortType::Vector {
                    let values = self.sample_vector(original, lowered, field_src, d, &points)?;
                    crate::displace_mesh::displace(&mut mesh, &crate::displace_mesh::Samples::Vector(&values), params)
                } else {
                    let field = self.field_for(original, lowered, field_src, false, false, fields)?;
                    let values = field.ev.distances(d, &points);
                    crate::displace_mesh::displace(&mut mesh, &crate::displace_mesh::Samples::Scalar(&values), params)
                };
                let longest = result.map_err(|e| format!("node {id} (Displace): {e}"))?;
                (self.log)(&format!("displaced {} vertices, the farthest by {longest:.4}, in {:.1} s", mesh.positions.len(), started.elapsed().as_secs_f32()));
                Value::Mesh(mesh)
            }
            NodeKind::Bake(settings) => {
                let (mesh_src, _) = input(0)?;
                let field_src = input(1)?;
                let (uv, loaded) = self.uv_in(original, lowered, mesh_src, memo, fields, id, "Bake")?;
                let field = self.field_for(original, lowered, field_src, true, false, fields)?;
                // Auto: a loaded mesh (not made from the field) takes the field along its normals, as a trim sheet bakes.
                let mut settings = settings.clone();
                if settings.projection == crate::bake::Projection::Auto {
                    settings.projection = if loaded { crate::bake::Projection::Rays } else { crate::bake::Projection::Nearest };
                }
                if settings.projection == crate::bake::Projection::Rays {
                    if settings.reach <= 0.0 {
                        // Far enough to start outside everything the field has.
                        settings.reach = (0..3).map(|a| (field.hi[a] - field.lo[a]).powi(2)).sum::<f32>().sqrt();
                    }
                    (self.log)(&format!("projecting along the mesh's normals, from {:.3} out", settings.reach));
                }
                if self.cache.baked_shown.is_none() {
                    self.cache.baked_shown = Some(Shown::Uv(uv.clone()));
                }
                let settings = &settings;
                // Custom maps: the fields wired into the extra inputs.
                let mut custom_fields = Vec::new();
                for j in 0..settings.custom.len() {
                    let src = input(2 + j)?;
                    custom_fields.push(self.field_for(original, lowered, src, false, false, fields)?);
                }
                // The colour map: a vector field on the input after the custom ones.
                let mut color = if settings.color.is_empty() { None } else { Some(self.vector_probe(original, lowered, input(2 + settings.custom.len())?, false)?) };
                (self.log)("baking");
                let (lo, hi) = (field.lo, field.hi);
                let diagonal = (0..3).map(|a| (hi[a] - lo[a]).powi(2)).sum::<f32>().sqrt();
                let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
                let mut source = crate::meshexport::EvalField::new(&field.ev, d, 0.0005 * diagonal);
                let progress = self.progress.clone();
                let mut custom_sources: Vec<crate::meshexport::EvalField> = custom_fields.iter().map(|f| crate::meshexport::EvalField::new(&f.ev, d, 0.0005 * diagonal)).collect();
                let mut custom_refs: Vec<&mut dyn crate::bake::Field> = custom_sources.iter_mut().map(|f| f as &mut dyn crate::bake::Field).collect();
                let mut color_fn = color.as_mut().map(|c| move |pts: &[[f32; 3]]| c.sample(d, pts));
                let color_ref = color_fn.as_mut().map(|f| f as &mut dyn FnMut(&[[f32; 3]]) -> Vec<[f32; 3]>);
                let images = crate::bake::bake(&uv, &mut source, &mut custom_refs, color_ref, settings, &|done: usize, total: usize| progress.store((done * 1000 / total.max(1)) as u32, std::sync::atomic::Ordering::Relaxed))?;
                Value::Images(images)
            }
            NodeKind::ImageSplit => {
                let Some(image) = self.image_in(original, lowered, id, 0, memo, fields)? else { return Err(format!("node {id} (Split channels) has no image connected")) };
                let n = (image.size * image.size) as usize;
                let c = image.components;
                let names = ["R", "G", "B", "A"];
                let split = (0..4)
                    .map(|k| {
                        let data: Vec<f32> = (0..n).map(|i| if k < c { image.data[i * c + k] } else if k == 3 { 1.0 } else { image.data[i * c] }).collect();
                        crate::bake::Image { channel: None, label: format!("{}_{}", image.label, names[k]), size: image.size, components: 1, data }
                    })
                    .collect();
                Value::Images(split)
            }
            NodeKind::ImageCombine => {
                let mut parts = Vec::new();
                for port in 0..4 {
                    parts.push(self.image_in(original, lowered, id, port, memo, fields)?);
                }
                let Some(size) = parts.iter().flatten().map(|i| i.size).next() else { return Err(format!("node {id} (Combine channels) has no image connected")) };
                if parts.iter().flatten().any(|i| i.size != size) {
                    return Err(format!("node {id} (Combine channels): the images differ in size"));
                }
                let n = (size * size) as usize;
                let mut data = vec![0.0f32; n * 4];
                for (k, part) in parts.iter().enumerate() {
                    for i in 0..n {
                        data[i * 4 + k] = match part {
                            Some(img) => img.data[i * img.components],
                            None if k == 3 => 1.0,
                            None => 0.0,
                        };
                    }
                }
                Value::Images(vec![crate::bake::Image { channel: None, label: "Combined".into(), size, components: 4, data }])
            }
            NodeKind::ImageLevels { scale, offset, invert } => {
                let Some(mut image) = self.image_in(original, lowered, id, 0, memo, fields)? else { return Err(format!("node {id} (Image levels) has no image connected")) };
                for v in &mut image.data {
                    let x = (*v * scale + offset).clamp(0.0, 1.0);
                    *v = if *invert { 1.0 - x } else { x };
                }
                Value::Images(vec![image])
            }
            _ => return Err(format!("node {id} cannot be run: it is not an operation (Remesh, Auto UVs or Bake)")),
        }};
        if let Ok(mut summaries) = self.cache.summaries.lock() {
            match &v {
                Value::Mesh(m) => _ = summaries.insert((id, 0), format!("{} tri", m.triangles.len())),
                Value::Uv(m) => _ = summaries.insert((id, 0), format!("{} tri, UV", m.triangles.len())),
                Value::Source(m) => _ = summaries.insert((id, 0), format!("{} tri", m.triangles.len())),
                Value::Images(images) => {
                    for (port, img) in images.iter().enumerate() {
                        let channels = ["R", "RG", "RGB", "RGBA"].get(img.components.saturating_sub(1)).copied().unwrap_or("?");
                        summaries.insert((id, port), format!("{}² {channels}", img.size));
                    }
                }
            }
        }
        if let Some(key) = key {
            self.remember(id, key, &v);
        }
        memo.insert(id, v.clone());
        Ok(v)
    }

    /// What node `id`'s mesh depends on, beyond its own settings and its inputs' (`cone_key`): how many triangles a preview
    /// is cut to, and which file a batch reads.
    fn value_key(&self, g: &Graph, id: NodeId) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.cone_key(g, id, 7), self.max_triangles, &self.batch_file).hash(&mut h);
        h.finish()
    }

    /// A node's result from an earlier run or preview, with what it left in the cache for the nodes after it.
    fn reuse(&mut self, id: NodeId, key: u64) -> Option<Value> {
        self.cache.values_used += 1;
        let used = self.cache.values_used;
        let entry = self.cache.values.get_mut(&(id, key))?;
        entry.used = used;
        let (value, faces, borders) = (entry.value.clone(), entry.faces.clone(), entry.borders.clone());
        match faces {
            Some(f) => _ = self.cache.faces.insert(id, f),
            None => _ = self.cache.faces.remove(&id),
        }
        match borders {
            Some(b) => _ = self.cache.borders.insert(id, b),
            None => _ = self.cache.borders.remove(&id),
        }
        Some(value)
    }

    fn remember(&mut self, id: NodeId, key: u64, value: &Value) {
        self.cache.values_used += 1;
        let triangles = match value {
            Value::Mesh(m) => m.triangles.len(),
            Value::Uv(m) => m.triangles.len(),
            _ => return,
        };
        let entry = CachedValue { value: value.clone(), faces: self.cache.faces.get(&id).cloned(), borders: self.cache.borders.get(&id).cloned(), triangles, used: self.cache.values_used };
        self.cache.values.insert((id, key), entry);
    }

    /// Keeps what the graph still has: the two newest results of each node, and not more than `MOST_CACHED` triangles in all.
    fn trim_values(&mut self, graph: &Graph) {
        self.cache.values.retain(|(id, _), _| graph.nodes.contains_key(id));
        let mut by_node: BTreeMap<NodeId, Vec<(u64, u64)>> = BTreeMap::new();
        for ((id, key), e) in &self.cache.values {
            by_node.entry(*id).or_default().push((e.used, *key));
        }
        for (id, mut list) in by_node {
            list.sort_unstable_by(|a, b| b.cmp(a));
            for (_, key) in list.into_iter().skip(2) {
                self.cache.values.remove(&(id, key));
            }
        }
        let mut total: usize = self.cache.values.values().map(|e| e.triangles).sum();
        while total > MOST_CACHED {
            let Some(oldest) = self.cache.values.iter().min_by_key(|(_, e)| e.used).map(|(k, _)| *k) else { break };
            total -= self.cache.values.remove(&oldest).map_or(0, |e| e.triangles);
        }
    }
}

/// The most triangles the kept results may add up to.
const MOST_CACHED: usize = 30_000_000;

/// The field sources built so far in a run, by source node and output, and whether they need a mesh.
type Fields = BTreeMap<(NodeId, usize, bool), std::rc::Rc<FieldSource>>;

/// A field that can be drawn (see `Runner::field_view`).
pub struct FieldView(std::rc::Rc<FieldSource>, Vec<std::rc::Rc<FieldSource>>);

impl FieldView {
    /// The field's bounds in the units of the mesh files.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        (self.0.lo, self.0.hi)
    }

    /// For a terrain, the box its surface can be in (the square and its heights, widened by how far the surface can
    /// leave the ground, how high scattered shapes stand, and the other objects' boxes): the field view traces only
    /// inside it. None for other fields, which trace the whole way.
    pub fn trace_box(&self) -> Option<([f32; 3], [f32; 3])> {
        let f = &self.0;
        let land = f.land.as_ref()?;
        let pad = f.reach;
        // Across, exactly the terrain's square (half a sample larger, as the field's own cut is): past it the field is
        // many times the true distance, and a ray let in there would overshoot into the ground.
        let (side, half) = (land.heights.world(), 0.5 * land.heights.cell);
        let mut lo = [-half, -half, f.lo[2] - pad - f.lift.1];
        let mut hi = [side + half, side + half, f.hi[2] + pad + f.lift.0];
        for (olo, ohi) in &f.objects {
            for a in 0..3 {
                lo[a] = lo[a].min(olo[a] - pad);
                hi[a] = hi[a].max(ohi[a] + pad);
            }
        }
        // A sliver more up and down, so a surface lying on the top or bottom is not cut by rounding. Not across: just past
        // the square the field is 1024 times the distance, and a ray let in there would take one huge step into the ground.
        let margin = 1e-3 * (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max);
        lo[2] -= margin;
        hi[2] += margin;
        Some((lo, hi))
    }

    /// A picture lit by the camera's light, tinted as `surface` (the views shade `surface` themselves).
    pub fn march(&self, cam: &crate::meshexport::MarchCamera, w: u32, h: u32) -> Vec<[f32; 4]> {
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let mut pixels = self.0.ev.march(d, cam, w, h, crate::meshexport::MarchOut::Colour);
        for (p, s) in pixels.iter_mut().zip(self.tints(cam, w, h)) {
            if let Some(c) = s {
                let shade = p[0] / 0.804;
                *p = [c[0] * shade, c[1] * shade, c[2] * shade, 1.0];
            }
        }
        pixels
    }

    /// What each pixel shows: where its ray hit the surface, the normal there (unit, in the field's space) and, with a
    /// tint, the colour of the tint's value there.
    pub fn surface(&self, cam: &crate::meshexport::MarchCamera, w: u32, h: u32) -> Vec<Option<([f32; 3], Option<[f32; 3]>)>> {
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let normals = self.0.ev.march(d, cam, w, h, crate::meshexport::MarchOut::Normals);
        normals.iter().zip(self.tints(cam, w, h)).map(|(n, t)| (n[3] > 0.5).then_some(([n[0], n[1], n[2]], t))).collect()
    }

    /// The lowest and highest value of the tint on the surface the camera sees (None without a tint or a hit).
    pub fn tint_range(&self, cam: &crate::meshexport::MarchCamera, w: u32, h: u32) -> Option<(f32, f32)> {
        if self.1.is_empty() {
            return None;
        }
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let hits = self.0.ev.march(d, cam, w, h, crate::meshexport::MarchOut::Hits);
        let at: Vec<[f32; 3]> = hits.iter().filter(|h| h[3] > 0.5).map(|h| [h[0], h[1], h[2]]).collect();
        let values: Vec<f32> = self.1.iter().flat_map(|t| t.ev.distances(d, &at)).collect();
        values.iter().filter(|v| v.is_finite()).fold(None, |r, &v| Some(r.map_or((v, v), |(lo, hi): (f32, f32)| (lo.min(v), hi.max(v)))))
    }

    /// The tint's colour at each pixel's hit point (None where there is no tint or no hit).
    fn tints(&self, cam: &crate::meshexport::MarchCamera, w: u32, h: u32) -> Vec<Option<[f32; 3]>> {
        let mut out = vec![None; (w * h) as usize];
        if !self.1.is_empty() {
            let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
            let hits = self.0.ev.march(d, cam, w, h, crate::meshexport::MarchOut::Hits);
            let at: Vec<usize> = (0..hits.len()).filter(|&i| hits[i][3] > 0.5).collect();
            let points: Vec<[f32; 3]> = at.iter().map(|&i| [hits[i][0], hits[i][1], hits[i][2]]).collect();
            let values: Vec<Vec<f32>> = self.1.iter().map(|t| t.ev.distances(d, &points)).collect();
            for (k, &i) in at.iter().enumerate() {
                out[i] = Some(if values.len() == 3 { [0, 1, 2].map(|c| values[c][k].clamp(0.0, 1.0)) } else { mask_colour(values[0][k]) });
            }
        }
        out
    }

    /// The field's value at each point.
    #[cfg(test)]
    pub fn values(&self, points: &[[f32; 3]]) -> Vec<f32> {
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        self.0.ev.distances(d, points)
    }
}

/// A mask value as the views colour it (as the Noise graph tab's "Show mask on the mesh"): blue at 0, green at 0.5, red at
/// 1; black below 0 and magenta above 1.
fn mask_colour(m: f32) -> [f32; 3] {
    if m.is_nan() || m < 0.0 {
        return [0.0; 3];
    }
    if m > 1.0 {
        return [1.0, 0.0, 1.0];
    }
    let t = 2.0 * m;
    if t > 1.0 { [t - 1.0, 2.0 - t, 0.0] } else { [0.0, t, 1.0 - t] }
}

/// A terrain among the field's meshes.
struct Land {
    heights: std::sync::Arc<crate::landscape_field::Heights>,
    chunks: u32,
}

/// A vector field read one component at a time (see `Runner::sample_vector`).
struct VectorProbe {
    field: FieldSource,
    slot: usize,
}

impl VectorProbe {
    fn sample(&mut self, d: Displace, points: &[[f32; 3]]) -> Vec<[f32; 3]> {
        let mut out = vec![[0.0f32; 3]; points.len()];
        for axis in 0..3 {
            let mut unit = [0.0; 3];
            unit[axis] = 1.0;
            self.field.ev.set_params(self.slot, &unit);
            for (value, v) in out.iter_mut().zip(self.field.ev.distances(d, points)) {
                value[axis] = v;
            }
        }
        out
    }
}

struct FieldSource {
    ev: MeshEvaluator,
    lo: [f32; 3],
    hi: [f32; 3],
    reach: f32,
    land: Option<Land>,
    /// How far scattered shapes can stand above the ground, and how far cut-outs can reach below it.
    lift: (f32, f32),
    /// The boxes of the other meshes and SDFs, which can stand above or inside the terrain.
    objects: Vec<([f32; 3], [f32; 3])>,
    /// Keeps the distance grids' textures alive as long as the evaluator.
    _loaded: Vec<std::sync::Arc<LoadedMesh>>,
}

#[cfg(test)]
mod tag_tests {
    use super::*;

    #[test]
    fn the_tight_box_finds_a_small_ball_in_a_big_box() {
        let ball = |p: &[[f32; 3]]| p.iter().map(|p| ((p[0] - 0.3).powi(2) + p[1] * p[1] + p[2] * p[2]).sqrt() - 0.5).collect();
        let (lo, hi) = tight_box([-3.0; 3], [3.0; 3], ball).unwrap();
        for (got, want) in lo.iter().chain(&hi).zip([-0.2, -0.5, -0.5, 0.8, 0.5, 0.5]) {
            assert!((got - want).abs() < 0.03, "{lo:?} {hi:?}");
        }
        assert!(tight_box([2.0; 3], [3.0; 3], ball).is_none());
    }

    #[test]
    fn a_noise_graph_lowers_to_minus_amplitude_for_displacement_and_amplitude_for_a_value() {
        let mut sub = Graph::default();
        let one = sub.add(NodeKind::Float(1.0), [0.0; 2]);
        let out = sub.add(NodeKind::OutDensity, [0.0; 2]);
        sub.connect(one, out, 0);
        // A file in centimetres: a displacement is scaled to its units, a value is not.
        let mut g = Graph::default();
        g.add(NodeKind::LoadMesh(LoadMeshParams { unit_cm: 1.0, ..Default::default() }), [0.0; 2]);
        let factor = |g: &Graph, id| match lowered_mesh(g, Path::new(".")).unwrap().nodes[&id].kind {
            NodeKind::Math { b, .. } => b,
            ref k => panic!("{k:?}"),
        };
        let params = NoiseGraphParams { embedded: sub.to_json(), amplitude: 0.5, ..Default::default() };
        let disp = g.add(NodeKind::NoiseGraph(params.clone()), [0.0; 2]);
        let value = g.add(NodeKind::NoiseGraph(NoiseGraphParams { use_: NoiseUse::Value, ..params }), [0.0; 2]);
        assert_eq!((factor(&g, disp), factor(&g, value)), (-50.0, 0.5));
        // Graphs saved before `use` existed are displacements.
        let old: NoiseGraphParams = serde_json::from_str(r#"{"file": "a.noisegraph", "amplitude": 2.0}"#).unwrap();
        assert_eq!(old.use_, NoiseUse::Displacement);
        assert!(serde_json::to_string(&NoiseGraphParams { use_: NoiseUse::Value, ..old }).unwrap().contains(r#""use":"Value""#));
    }

    #[test]
    fn centring_puts_the_bounding_box_middle_on_the_origin() {
        let mut p = vec![[0.4, 0.1, 0.3], [0.6, 0.9, 0.7], [0.5, 0.2, 0.4]];
        centre_on_origin(&mut p);
        for (got, want) in p.iter().flatten().zip([-0.1, -0.4, -0.2, 0.1, 0.4, 0.2, 0.0, -0.3, -0.1]) {
            assert!((got - want).abs() < 1e-6, "{p:?}");
        }
    }

    #[test]
    fn smart_tags_fill_in_names_for_a_batch_with_and_without_meshes() {
        let t = RunTags { graph: "ProcRock01".into(), index: 2, count: 10, timestamp: "20261127-141502".into() };
        // No batch mesh: {name} is the graph's name, not nothing.
        assert_eq!(expand_tags("{name}", None, 7, &t), "ProcRock01");
        assert_eq!(expand_tags("{name}_{seed}_{index}", Some("rock.obj".trim_end_matches(".obj")), 9, &t), "rock_9_03");
        assert_eq!(expand_tags("{graph}-{timestamp}-{date}-{time}-{count}", None, 0, &t), "ProcRock01-20261127-141502-20261127-141502-10");
        // The index is as wide as the count needs, and never narrower than two digits.
        assert_eq!(expand_tags("{index}", None, 0, &RunTags { index: 99, count: 100, ..t.clone() }), "100");
        assert_eq!(expand_tags("{index}", None, 0, &RunTags { index: 0, count: 3, ..t.clone() }), "01");
        // An unsaved graph is called "mesh"; unknown tags stay as they are.
        assert_eq!(expand_tags("{name}{x}", None, 0, &RunTags::default()), "mesh{x}");
    }

    #[test]
    fn gaussian_blur_keeps_ramps_and_spreads_a_spike() {
        let dims = [9, 7, 5];
        let n = dims[0] * dims[1] * dims[2];
        // A ramp along x stays a ramp away from the ends (a symmetric kernel averages a line to its middle).
        let mut ramp: Vec<f32> = (0..n).map(|i| (i % dims[0]) as f32).collect();
        gaussian_blur(&mut ramp, dims, 1.0);
        for i in 0..n {
            let x = i % dims[0];
            if (3..6).contains(&x) {
                assert!((ramp[i] - x as f32).abs() < 1e-4, "ramp at {i}: {}", ramp[i]);
            }
        }
        // A spike in the middle spreads out and keeps its total, the same way along every axis.
        let mut spike = vec![0.0; n];
        let mid = (2 * dims[1] + 3) * dims[0] + 4;
        spike[mid] = 1.0;
        gaussian_blur(&mut spike, dims, 0.8);
        assert!((spike.iter().sum::<f32>() - 1.0).abs() < 0.02);
        assert!(spike[mid] < 0.2 && (spike[mid + 1] - spike[mid + dims[0]]).abs() < 1e-6 && (spike[mid + 1] - spike[mid + dims[0] * dims[1]]).abs() < 1e-6);
    }

    #[test]
    fn the_timestamp_has_the_documented_shape() {
        let t = timestamp_now();
        assert_eq!(t.len(), 15, "{t}");
        assert_eq!(t.as_bytes()[8], b'-');
        assert!(t.chars().filter(|c| *c != '-').all(|c| c.is_ascii_digit()), "{t}");
        assert!(t.starts_with("20"), "{t}");
    }
}

#[cfg(test)]
pub(crate) mod mask_tests {
    use super::*;

    /// The field the graph's first Remesh reads (`field_view`), at `points`.
    pub(crate) fn field_at(gpu: &crate::gpu_tests::Gpu, g: &Graph, base: &std::path::Path, points: &[[f32; 3]]) -> Vec<f32> {
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        let view = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: base.to_path_buf(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }
            .field_view(g)
            .unwrap();
        view.values(points)
    }

    /// A graph whose Remesh reads `from` (node, output port), wired from a Load Mesh of `file`.
    fn reading(file: &str, port: usize, component: usize) -> Graph {
        let mut g = Graph::default();
        let mesh = g.add(NodeKind::LoadMesh(LoadMeshParams { path: file.into(), resolution: 64, ..Default::default() }), [0.0; 2]);
        let split = g.add(NodeKind::Separate, [0.0; 2]);
        let remesh = g.add(NodeKind::Remesh { triangles: 1000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(Default::default()), [0.0; 2]);
        g.connect_from(mesh, port, split, 0);
        g.connect_from(split, component, remesh, 0);
        g.connect(remesh, out, 0);
        g
    }

    #[test]
    fn blur_rounds_a_cube_and_leaves_its_faces() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-blur");
        std::fs::create_dir_all(&dir).unwrap();
        let cube = crate::mesh::shapes::split_cube();
        let mut obj = String::new();
        for p in &cube.positions {
            obj += &format!("v {} {} {}
", p[0], p[1], p[2]);
        }
        for t in &cube.triangles {
            obj += &format!("f {} {} {}
", t[0] + 1, t[1] + 1, t[2] + 1);
        }
        std::fs::write(dir.join("cube.obj"), obj).unwrap();
        let graph = |radius: Option<f32>| {
            let mut g = Graph::default();
            let mesh = g.add(NodeKind::LoadMesh(LoadMeshParams { path: "cube.obj".into(), resolution: 96, ..Default::default() }), [0.0; 2]);
            let remesh = g.add(NodeKind::Remesh { triangles: 1000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, [0.0; 2]);
            let out = g.add(NodeKind::OutMesh(Default::default()), [0.0; 2]);
            match radius {
                Some(radius) => {
                    let blur = g.add(NodeKind::Blur { radius }, [0.0; 2]);
                    g.connect(mesh, blur, 0);
                    g.connect(blur, remesh, 0);
                }
                None => g.connect(mesh, remesh, 0),
            }
            g.connect(remesh, out, 0);
            g
        };
        // A face's middle, just off it, and a corner.
        let pts = [[1.0, 0.0, 0.0], [1.2, 0.1, -0.1], [1.0, 1.0, 1.0]];
        let sharp = field_at(&gpu, &graph(None), &dir, &pts);
        let soft = field_at(&gpu, &graph(Some(0.15)), &dir, &pts);
        assert!(sharp[0].abs() < 0.03 && sharp[2].abs() < 0.05, "the cube as loaded: {sharp:?}");
        // A plane blurred is the same plane; the corner is cut off, so it is outside the blurred cube.
        assert!(soft[0].abs() < 0.03 && (soft[1] - 0.2).abs() < 0.03, "the faces stay: {soft:?}");
        assert!(soft[2] > 0.08, "the corner rounds off: {soft:?}");
    }

    #[test]
    fn load_mesh_bounds_and_colour_are_read_at_the_nearest_surface_point() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-meshattr");
        std::fs::create_dir_all(&dir).unwrap();
        // A ball of radius 2 painted red on its upper half.
        let ball = crate::mesh::shapes::icosphere(2.0, 3);
        let mut obj = String::new();
        for p in &ball.positions {
            obj += &format!("v {} {} {} {} 0 0\n", p[0], p[1], p[2], if p[1] > 0.0 { 1 } else { 0 });
        }
        for t in &ball.triangles {
            obj += &format!("f {} {} {}\n", t[0] + 1, t[1] + 1, t[2] + 1);
        }
        std::fs::write(dir.join("ball.obj"), obj).unwrap();
        let (lo, hi) = ball.bounds();
        let ramp = |a: usize, v: f32| (v - lo[a]) / (hi[a] - lo[a]);
        // Off the surface along the normal (outside and inside): the values are the surface point's.
        let pts = [[0.0, 2.2, 0.0], [0.0, -1.8, 0.0], [1.9, 0.0, 0.0], [0.0, 0.7, 1.8]];
        let up = field_at(&gpu, &reading("ball.obj", 2, 1), &dir, &pts);
        let across = field_at(&gpu, &reading("ball.obj", 2, 0), &dir, &pts);
        let red = field_at(&gpu, &reading("ball.obj", 3, 0), &dir, &pts);
        for (k, p) in pts.iter().enumerate() {
            let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            let s = p.map(|c| c * 2.0 / r);
            assert!((up[k] - ramp(1, s[1])).abs() < 0.03, "bounds y {} at {p:?}, want {}", up[k], ramp(1, s[1]));
            assert!((across[k] - ramp(0, s[0])).abs() < 0.03, "bounds x {} at {p:?}, want {}", across[k], ramp(0, s[0]));
            let want = if s[1] > 0.3 { 1.0 } else if s[1] < -0.3 { 0.0 } else { red[k] };
            assert!((red[k] - want).abs() < 0.1, "red {} at {p:?}, want {want}", red[k]);
        }
    }
}

#[cfg(test)]
mod wire_range_tests {
    use super::*;

    #[test]
    fn shape_patches_write_their_own_faces_closed() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-shape-patches");
        let _ = std::fs::remove_dir_all(&dir);
        let mut g = Graph::default();
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf").to_string();
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge: 0.1, method: crate::sdf_quads::QuadMethod::ShapePatches, ..Default::default() }), [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: "box".into(), quads: true, ..Default::default() }), [0.0; 2]);
        g.connect(quads, out, 0);
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        let written = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.run(&g).unwrap();
        let text = std::fs::read_to_string(&written[0]).unwrap();
        let faces: Vec<Vec<&str>> = text.lines().filter_map(|l| l.strip_prefix("f ")).map(|l| l.split_whitespace().collect()).collect();
        // Every edge once each way, no point twice in a face, and mostly quads.
        let mut walked = std::collections::HashMap::new();
        for f in &faces {
            for k in 0..f.len() {
                assert!(!f[k + 1..].contains(&f[k]));
                *walked.entry((f[k], f[(k + 1) % f.len()])).or_insert(0) += 1;
            }
        }
        assert!(walked.iter().all(|(&(a, b), &n)| n == 1 && walked.contains_key(&(b, a))));
        assert!(faces.iter().filter(|f| f.len() == 4).count() * 10 > faces.len() * 9);
    }

    /// The Quad Mesh's distance output lies where its mesh does: displacing the mesh by it barely moves a point.
    #[test]
    fn quad_mesh_distance_lies_on_its_mesh() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-quad-distance");
        let _ = std::fs::remove_dir_all(&dir);
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf").to_string();
        let mut g = Graph::default();
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge: 0.1, ..Default::default() }), [0.0; 2]);
        let disp = g.add(NodeKind::Displace(crate::displace_mesh::DisplaceParams { amount: 1.0, midlevel: 0.0 }), [0.0; 2]);
        let out = |name: &str| NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: name.into(), ..Default::default() });
        let (direct, moved) = (g.add(out("direct"), [0.0; 2]), g.add(out("moved"), [0.0; 2]));
        g.connect(quads, disp, 0);
        g.connect_from(quads, 1, disp, 1);
        g.connect(quads, direct, 0);
        g.connect(disp, moved, 0);
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        let written = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.run(&g).unwrap();
        let points = |name: &str| -> Vec<[f32; 3]> {
            let path = written.iter().find(|p| p.to_string_lossy().contains(name)).unwrap();
            std::fs::read_to_string(path).unwrap().lines().filter_map(|l| l.strip_prefix("v ")).map(|l| { let v: Vec<f32> = l.split_whitespace().map(|x| x.parse().unwrap()).collect(); [v[0], v[1], v[2]] }).collect()
        };
        let (a, b) = (points("direct"), points("moved"));
        assert_eq!(a.len(), b.len());
        let worst = a.iter().zip(&b).map(|(p, q)| (0..3).map(|k| (p[k] - q[k]).abs()).fold(0.0, f32::max)).fold(0.0, f32::max);
        assert!(worst < 0.01, "a point moved {worst}");
    }

    /// The Quad Mesh's own quads come out of Displace, Subdivide and Auto UVs exactly, each as four (`RawMesh::quad_id`):
    /// none is guessed from the triangles.
    #[test]
    fn quad_mesh_quads_survive_displace_subdivide_and_auto_uvs_exactly() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-exact-quads");
        let _ = std::fs::remove_dir_all(&dir);
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf").to_string();
        // One run, two outputs: the Quad Mesh's own faces, and the same mesh after Displace, Subdivide and Auto UVs.
        let mut g = Graph::default();
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge: 0.1, method: crate::sdf_quads::QuadMethod::ShapePatches, ..Default::default() }), [0.0; 2]);
        let field = g.add(NodeKind::position(), [0.0; 2]);
        let disp = g.add(NodeKind::Displace(crate::displace_mesh::DisplaceParams { amount: 0.05, midlevel: 0.0 }), [0.0; 2]);
        let sub = g.add(NodeKind::Subdivide(Default::default()), [0.0; 2]);
        let uv = g.add(NodeKind::AutoUv(crate::uvgen::UvParams { patches: true, resolution: 512, ..Default::default() }), [0.0; 2]);
        let direct = g.add(NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: "direct".into(), quads: true, ..Default::default() }), [0.0; 2]);
        let chained = g.add(NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: "chained".into(), quads: true, ..Default::default() }), [0.0; 2]);
        g.connect(quads, disp, 0);
        g.connect(field, disp, 1);
        g.connect(disp, sub, 0);
        g.connect(sub, uv, 0);
        g.connect(quads, direct, 0);
        g.connect(uv, chained, 0);
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.run(&g).unwrap();
        // (quads, triangles) in a written OBJ.
        let count = |name: &str| {
            let text = std::fs::read_to_string(dir.join(format!("{name}.obj"))).unwrap();
            let sizes: Vec<usize> = text.lines().filter_map(|l| l.strip_prefix("f ")).map(|l| l.split_whitespace().count()).collect();
            (sizes.iter().filter(|&&n| n == 4).count(), sizes.iter().filter(|&&n| n == 3).count())
        };
        let ((quads, triangles), (after, lone)) = (count("direct"), count("chained"));
        assert!(quads > 100);
        // Every quad is four; a filler triangle is four triangles, which the guess may pair among themselves.
        assert!(after >= 4 * quads && 2 * (after - 4 * quads) + lone == 4 * triangles, "{quads} quads and {triangles} triangles became {after} and {lone}");
    }

    /// Quad Mesh (Shape patches) into Subdivide into Auto UVs with the patches as islands: the patch borders ride along.
    fn patch_uvs(file: String, join: bool) -> Option<(Vec<String>, String)> {
        patch_uvs_with(file, join, 1.3)
    }

    fn patch_uvs_with(file: String, join: bool, max_stretch: f32) -> Option<(Vec<String>, String)> {
        let gpu = crate::gpu_tests::gpu()?;
        let dir = std::env::temp_dir().join("geode-patch-uvs");
        let _ = std::fs::remove_dir_all(&dir);
        let mut g = Graph::default();
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge: 0.1, ..Default::default() }), [0.0; 2]);
        let sub = g.add(NodeKind::Subdivide(Default::default()), [0.0; 2]);
        let uv = g.add(NodeKind::AutoUv(crate::uvgen::UvParams { patches: std::env::var_os("GEODE_UV_AUTO").is_none(), smoothing: std::env::var("GEODE_UV_SMOOTH").ok().and_then(|v| v.parse().ok()).unwrap_or(3), join_patches: join, max_stretch, min_border: std::env::var("GEODE_UV_BORDER").ok().and_then(|v| v.parse().ok()).unwrap_or(10.0), resolution: 2048, ..Default::default() }), [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: "patches".into(), ..Default::default() }), [0.0; 2]);
        g.connect(quads, sub, 0);
        g.connect(sub, uv, 0);
        g.connect(uv, out, 0);
        let mut cache = MeshCache::default();
        let mut lines = Vec::new();
        let mut note = |s: &str| lines.push(s.to_string());
        let written = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut note, batch_file: None, max_triangles: None, tags: Default::default() }.run(&g).unwrap();
        Some((lines, std::fs::read_to_string(&written[0]).unwrap()))
    }

    #[test]
    fn a_second_run_reuses_what_nodes_made_and_an_edit_remakes_only_what_follows_it() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-reuse");
        let _ = std::fs::remove_dir_all(&dir);
        let mut g = Graph::default();
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf").to_string();
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge: 0.1, ..Default::default() }), [0.0; 2]);
        let sub = g.add(NodeKind::Subdivide(Default::default()), [0.0; 2]);
        let uv = g.add(NodeKind::AutoUv(crate::uvgen::UvParams { patches: true, resolution: 512, ..Default::default() }), [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: "reuse".into(), ..Default::default() }), [0.0; 2]);
        g.connect(quads, sub, 0);
        g.connect(sub, uv, 0);
        g.connect(uv, out, 0);
        let mut cache = MeshCache::default();
        let mut run = |g: &Graph| {
            let mut lines = Vec::new();
            let mut note = |s: &str| lines.push(s.to_string());
            Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut note, batch_file: None, max_triangles: None, tags: Default::default() }.run(g).unwrap();
            let reused = [quads, sub, uv].map(|id| lines.iter().any(|l| l.contains(&format!("node {id}: reused"))));
            (reused, cache.last_shown.take())
        };
        let (reused, shown) = run(&g);
        assert_eq!(reused, [false, false, false]);
        // What the run wrote is kept for the view, with its UVs and the borders between patches.
        let Some(Shown::Uv(first)) = shown else { panic!("the view gets the mesh with UVs") };
        assert!(!first.patch_edges.is_empty());
        // The last node's result is reused, so nothing before it is asked for.
        let (reused, _) = run(&g);
        assert_eq!(reused, [false, false, true]);
        // A change to the Auto UVs settings leaves the nodes before it as they were.

        if let NodeKind::AutoUv(p) = &mut g.nodes.get_mut(&uv).unwrap().kind {
            p.join_patches = false;
        }
        let (reused, shown) = run(&g);
        assert_eq!(reused, [false, true, false]);
        let Some(Shown::Uv(second)) = shown else { panic!("UVs") };
        assert!(second.positions.len() > first.positions.len() || second.positions.len() != first.positions.len() || second.uvs != first.uvs, "not joining makes other islands");
        // A change upstream of everything makes everything again.
        if let NodeKind::QuadMesh(p) = &mut g.nodes.get_mut(&quads).unwrap().kind {
            p.edge = 0.12;
        }
        let (reused, _) = run(&g);
        assert_eq!(reused, [false, false, false]);
    }

    #[test]
    fn shape_patches_become_uv_islands_after_a_subdivide() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf").to_string();
        let Some((lines, obj)) = patch_uvs(file, true) else { return eprintln!("no GPU adapter: skipped") };
        assert!(obj.lines().any(|l| l.starts_with("vt ")), "no UVs written");
        let line = lines.iter().find(|l| l.contains("patches joined into")).expect("the node says what the islands came to");
        eprintln!("{line}");
    }

    /// `GEODE_PANEL_SDF=file.sdf cargo test --release patch_uvs_of_a_file -- --ignored --nocapture`
    #[test]
    #[ignore = "reads a file named by GEODE_PANEL_SDF"]
    fn patch_uvs_of_a_file() {
        let Ok(file) = std::env::var("GEODE_PANEL_SDF") else { return };
        let only: Option<usize> = std::env::var("GEODE_UV_RUN").ok().and_then(|v| v.parse().ok());
        for (k, (join, limit)) in [(false, 1.3), (true, 1.0001), (true, 1.3)].into_iter().enumerate() {
            if only.is_some_and(|o| o != k) {
                continue;
            }
            let t = std::time::Instant::now();
            let Some((lines, _)) = patch_uvs_with(file.clone(), join, limit) else { return eprintln!("no GPU adapter: skipped") };
            eprintln!("join {join} limit {limit}: {:?}", t.elapsed());
            lines.iter().filter(|l| l.contains("took") || l.contains("islands") || l.contains("UVs") || l.contains("stretch") || l.contains("coverage") || l.contains("xatlas")).for_each(|l| eprintln!("{l}"));
        }
    }

    /// `GEODE_PANEL_SDF=file.sdf [GEODE_QUAD_EDGE=0.1] cargo test --release quad_mesh_node_alone -- --ignored --nocapture`: the Quad Mesh
    /// node alone at its default settings, end to end (the node's own "took: .. s to make the quad mesh" line and the wall time).
    #[test]
    #[ignore = "reads a file named by GEODE_PANEL_SDF"]
    fn quad_mesh_node_alone() {
        let Ok(file) = std::env::var("GEODE_PANEL_SDF") else { return };
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-quad-alone");
        let _ = std::fs::remove_dir_all(&dir);
        let mut g = Graph::default();
        let edge = std::env::var("GEODE_QUAD_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.1);
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge, ..Default::default() }), [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: "quads".into(), ..Default::default() }), [0.0; 2]);
        g.connect(quads, out, 0);
        let mut cache = MeshCache::default();
        let mut lines = Vec::new();
        let mut note = |s: &str| lines.push(s.to_string());
        let t = std::time::Instant::now();
        Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut note, batch_file: None, max_triangles: None, tags: Default::default() }.run(&g).unwrap();
        lines.iter().filter(|l| l.contains("took")).for_each(|l| eprintln!("{l}"));
        eprintln!("QUADNODE wall {:.2} s", t.elapsed().as_secs_f64());
    }

    /// `GEODE_PANEL_SDF=file.sdf cargo test --release quad_mesh_node_in_the_workers -- --ignored --nocapture`: what the app's
    /// background workers do with a graph that has a Quad Mesh node (the wire labels, the preview), and how long they take.
    #[test]
    #[ignore = "reads a file named by GEODE_PANEL_SDF"]
    fn quad_mesh_node_in_the_workers() {
        let Ok(file) = std::env::var("GEODE_PANEL_SDF") else { return };
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let mut g = Graph::default();
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, ..Default::default() }), [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(Default::default()), [0.0; 2]);
        g.connect(quads, out, 0);
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        let t = std::time::Instant::now();
        let labels = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: std::env::temp_dir(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.wire_ranges(&g);
        eprintln!("wire ranges: {:?} in {:?}", labels.as_ref().map(|l| l.len()), t.elapsed());
        let t = std::time::Instant::now();
        let mesh = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: std::env::temp_dir(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: Some(u32::MAX), tags: Default::default() }.preview(&g, None);
        eprintln!("preview: {:?} in {:?}", mesh.as_ref().map(|m| m.triangles.len()), t.elapsed());
        let t = std::time::Instant::now();
        let view = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: std::env::temp_dir(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.field_view(&g);
        eprintln!("field view: {:?} in {:?}", view.as_ref().map(|_| "a view").map_err(|e| e.clone()), t.elapsed());
    }

    #[test]
    fn float_and_vector_wires_get_their_ranges() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-wire-ranges");
        std::fs::create_dir_all(&dir).unwrap();
        let ball = crate::mesh::shapes::icosphere(1.0, 3);
        crate::surface::RawMesh { normals: ball.positions.clone(), positions: ball.positions, triangles: ball.triangles, ..Default::default() }.write_obj(&dir.join("ball.obj")).unwrap();
        let mut g = Graph::default();
        let mesh = g.add(NodeKind::LoadMesh(LoadMeshParams { path: "ball.obj".into(), resolution: 48, ..Default::default() }), [0.0; 2]);
        let two = g.add(NodeKind::Float(2.0), [0.0; 2]);
        let position = g.add(NodeKind::position(), [0.0; 2]);
        let sum = g.add(NodeKind::Math { op: crate::graph::MathOp::Add, a: 0.0, b: 0.0, c: 0.5 }, [0.0; 2]);
        let remesh = g.add(NodeKind::Remesh { triangles: 1000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(Default::default()), [0.0; 2]);
        g.connect(mesh, remesh, 0);
        g.connect(remesh, out, 0);
        g.connect(two, sum, 0);
        g.connect(position, sum, 1);
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        let labels = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir, seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.wire_ranges(&g).unwrap();
        assert_eq!(labels.get(&(two, 0)).map(String::as_str), Some("≈ +2.00 / +2.00"), "{labels:?}");
        let vector = labels.get(&(position, 0)).expect("the position wire has a label");
        assert!(vector.starts_with("X: -") && vector.lines().count() == 3, "{vector}");
    }
}

#[cfg(test)]
mod tint_tests {
    use super::*;

    #[test]
    fn a_previewed_node_colours_the_field_view() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-tint");
        std::fs::create_dir_all(&dir).unwrap();
        let ball = crate::mesh::shapes::icosphere(1.0, 3);
        crate::surface::RawMesh { normals: ball.positions.clone(), positions: ball.positions, triangles: ball.triangles, ..Default::default() }.write_obj(&dir.join("ball.obj")).unwrap();
        let mut g = Graph::default();
        let mesh = g.add(NodeKind::LoadMesh(LoadMeshParams { path: "ball.obj".into(), resolution: 48, ..Default::default() }), [0.0; 2]);
        let half = g.add(NodeKind::Float(0.5), [0.0; 2]);
        let remesh = g.add(NodeKind::Remesh { triangles: 1000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(Default::default()), [0.0; 2]);
        g.connect(mesh, remesh, 0);
        g.connect(remesh, out, 0);
        // The ball grown by -0.4: a shape of its own that nothing reads.
        let shrunk = g.add(NodeKind::Math { op: crate::graph::MathOp::Add, a: 0.0, b: 0.4, c: 0.0 }, [0.0; 2]);
        g.connect(mesh, shrunk, 0);
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        let mut runner = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() };
        let cam = crate::meshexport::MarchCamera { origin: [-1.5, 1.5, 3.0], step_x: [0.1, 0.0, 0.0], step_y: [0.0, -0.1, 0.0], direction: [0.0, 0.0, -1.0], light: [0.0, 0.0, 1.0], t_max: 6.0, hit: 1e-3, gradient_step: 2e-3, clip: None, max_steps: crate::meshexport::MARCH_STEPS };
        let plain = runner.view(&g, None, None).unwrap().march(&cam, 31, 31);
        let tinted = runner.view(&g, None, Some(half)).unwrap().march(&cam, 31, 31);
        let hits: Vec<usize> = (0..plain.len()).filter(|&i| plain[i][3] > 0.5).collect();
        assert!(hits.len() > 100, "the ball is in the picture");
        for &i in &hits {
            let [r, gr, b, _] = tinted[i];
            assert!(gr > 0.1 && r < 0.02 && b < 0.02, "0.5 is green: {:?}", tinted[i]);
        }
        assert!((0..plain.len()).filter(|i| !hits.contains(i)).all(|i| tinted[i] == plain[i]), "the background is untouched");
        // Shown instead: a node with no shape in it leaves the view as it was, a shape node is drawn by itself.
        assert_eq!(runner.view(&g, Some(half), None).unwrap().march(&cam, 31, 31), plain);
        let smaller = runner.view(&g, Some(shrunk), None).unwrap().march(&cam, 31, 31);
        let count = smaller.iter().filter(|p| p[3] > 0.5).count();
        assert!(count > 0 && count < hits.len(), "the shrunk ball is smaller: {count} of {}", hits.len());
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    /// A ball mesh, cached, with a downstream Subtract: the field view reads the cache, close to the real field; an edit
    /// downstream does not bake it again; runs never read it.
    #[test]
    fn a_cached_node_is_baked_once_and_only_for_the_view() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let dir = std::env::temp_dir().join("geode-cache");
        std::fs::create_dir_all(&dir).unwrap();
        let ball = crate::mesh::shapes::icosphere(1.0, 3);
        crate::surface::RawMesh { normals: ball.positions.clone(), positions: ball.positions, triangles: ball.triangles, ..Default::default() }.write_obj(&dir.join("ball.obj")).unwrap();
        let mut g = Graph::default();
        let mesh = g.add(NodeKind::LoadMesh(LoadMeshParams { path: "ball.obj".into(), resolution: 48, ..Default::default() }), [0.0; 2]);
        let grow = g.add(NodeKind::Math { op: crate::graph::MathOp::Subtract, a: 0.0, b: 0.05, c: 0.0 }, [0.0; 2]);
        let remesh = g.add(NodeKind::Remesh { triangles: 1000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(Default::default()), [0.0; 2]);
        g.connect(mesh, grow, 0);
        g.connect(grow, remesh, 0);
        g.connect(remesh, out, 0);
        g.nodes.get_mut(&mesh).unwrap().cache = Some(0);
        let pts: Vec<[f32; 3]> = (0..200).map(|i| {
            let t = i as f32 * 0.37;
            let r = 0.6 + 0.9 * ((i * 7 % 13) as f32 / 13.0);
            [r * t.cos() * (0.3 * t).sin(), r * (0.3 * t).cos(), r * t.sin() * (0.3 * t).sin()]
        }).collect();
        let d = crate::meshexport::Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let mut cache = MeshCache::default();
        let mut lines: Vec<String> = Vec::new();
        let (cached, real, runs_grids);
        {
            let mut log = |m: &str| lines.push(m.to_string());
            let mut runner = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut log, batch_file: None, max_triangles: None, tags: Default::default() };
            cached = runner.view(&g, None, None).unwrap().0.ev.distances(d, &pts);
            if let NodeKind::Math { b, .. } = &mut g.nodes.get_mut(&grow).unwrap().kind {
                *b = 0.1;
            }
            let again = runner.view(&g, None, None).unwrap().0.ev.distances(d, &pts);
            for (a, b) in cached.iter().zip(&again) {
                assert!((a - 0.05 - b).abs() < 1e-5, "the edit downstream shows: {a} then {b}");
            }
            let lowered = lowered_mesh(&g, &dir).unwrap();
            let run_field = runner.field(&g, &lowered, (grow, 0), true, false, false).unwrap();
            runs_grids = run_field.ev.grids.len();
            real = run_field.ev.distances(d, &pts);
        }
        assert_eq!(lines.iter().filter(|l| l.starts_with("cache: node")).count(), 1, "baked once: {lines:?}");
        assert_eq!(runs_grids, 0, "a run reads the real field");
        // The real field had b = 0.1, the first view 0.05.
        // Inside the box (to 1.15) and near the surface the grid is close; further out it stays above the surface.
        let worst = pts.iter().zip(cached.iter().zip(&real)).filter(|(p, _)| p.iter().all(|c| c.abs() < 1.1)).map(|(_, (c, r))| (c - 0.05 - r).abs()).fold(0.0, f32::max);
        assert!(cached.iter().zip(&real).all(|(c, r)| c - 0.05 >= r - 0.01), "outside the box the cache never reads below the field");
        assert!(worst < 0.01, "the cached view is close to the real field: off by up to {worst}");
    }
}

#[cfg(test)]
mod wire_range_timing {
    use super::*;

    /// Times the wire labels of the Rough vase example (run by hand with --ignored --nocapture).
    #[test]
    #[ignore]
    fn time_the_vase_wire_ranges() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/Mesh Graphs/Rough vase.meshgraph");
        let mut g = Graph::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for node in g.nodes.values_mut() {
            if let NodeKind::LoadSdf(p) = &mut node.kind {
                p.file = path.parent().unwrap().join(&p.file).to_string_lossy().into_owned();
            }
            // GEODE_OP picks another operator, so the driver has not seen the shader before (cold compile timing).
            if let (NodeKind::Math { op, .. }, Ok(name)) = (&mut node.kind, std::env::var("GEODE_OP")) {
                *op = crate::graph::MathOp::ALL.into_iter().find(|o| format!("{o:?}") == name).unwrap_or(*op);
            }
        }
        let mut cache = MeshCache::default();
        let mut quiet = |_: &str| {};
        for pass in 0..2 {
            let start = std::time::Instant::now();
            let labels = Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: path.parent().unwrap().to_path_buf(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.wire_ranges(&g).unwrap();
            eprintln!("pass {pass}: {} labels in {:.2} s: {labels:?}", labels.len(), start.elapsed().as_secs_f64());
        }
    }
}
