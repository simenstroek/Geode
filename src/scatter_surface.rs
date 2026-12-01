//! The Scatter on Surface node (Mesh graph): plants copies of an SDF shape on the surface of any field (barnacles on a
//! rock), where a mask allows. Space is cut into cubic cells; each cell may hold one copy (a hash of the cell and the seed
//! decides), at a random point of the cell moved onto the surface. A copy is kept when that point stays in its own cell
//! (so none is counted twice) and the mask there, 0 to 1, lets it.
//!
//! Inputs: 0 the surface field, 1 an optional displacement that roughens only the copies, 2 an optional mask. The surface
//! and the mask are read at the copies' points, not at the sample, so a mask is any graph: the surface's Normal dotted
//! with a direction (tops only), another Load SDF (inside a shape), Position (a gradient), multiplied together.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScatterSurfaceParams {
    /// The SDF Composer file to plant.
    pub file: String,
    pub seed: u32,
    /// Cell size: about the distance between copies, in the field's units. Copies should not be much bigger.
    pub cell: f32,
    /// The chance a cell the surface passes through holds a copy, 0 to 1 (times the mask).
    pub density: f32,
    /// A copy's longest side is a random size in this range.
    pub size: [f32; 2],
    /// How far a copy's starting point strays from the middle of its cell, 0 to 1 of the cell.
    pub jitter: f32,
    /// Stand each copy along the surface's normal (barnacles); off, copies stay upright (+Z), like trees on a boulder.
    pub align: bool,
    /// Turn every copy a random angle about its up.
    pub spin: bool,
    /// Copies shrink with the mask, not only thin out.
    pub size_by_mask: bool,
    /// How far into the surface a copy is pushed, as a fraction of its size.
    pub sink: f32,
    /// Width of the smooth blend between the copies and the surface.
    pub blend: f32,
    /// Cut the copies out of the surface (pits, holes) instead of adding them.
    pub subtract: bool,
    /// How much of the displacement input roughens a copy (the input times this, in field units).
    pub roughen: f32,
}

impl Default for ScatterSurfaceParams {
    fn default() -> Self {
        ScatterSurfaceParams { file: String::new(), seed: 1, cell: 0.1, density: 0.6, size: [0.03, 0.06], jitter: 0.8, align: true, spin: true, size_by_mask: false, sink: 0.1, blend: 0.005, subtract: false, roughen: 1.0 }
    }
}

/// How many shader parameters the node uses (see `shader_params`).
pub const SLOTS: usize = 28;

impl ScatterSurfaceParams {
    pub fn shader_params(&self) -> [f32; SLOTS] {
        let (inv, centre, half) = crate::scatter::shape_fit(&self.file);
        [
            self.seed as f32,
            self.cell.max(1e-6),
            self.density,
            self.size[0],
            self.size[1].max(self.size[0]),
            self.jitter,
            if self.align { 1.0 } else { 0.0 },
            if self.spin { 1.0 } else { 0.0 },
            if self.size_by_mask { 1.0 } else { 0.0 },
            self.sink,
            self.blend,
            if self.subtract { 1.0 } else { 0.0 },
            self.roughen,
            inv,
            centre[0],
            centre[1],
            centre[2],
            half,
            // The cells around a sample that can hold a copy reaching it: 3 x 3 x 3, more when copies are taller than a cell.
            // Read from here so the shader compiler cannot unroll the loop.
            ((2 * self.search_radius() + 1) as f32).powi(3),
            // Four rounds of five surface readings (three steps onto the surface, then its value and normal there).
            20.0,
            // The copies placed before the run (`place`): where the cell index and the copies start in the parameters, the
            // first cell and the index's size. 0: none, the shader places them itself (`MeshEvaluator::set_scatter_table`).
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ]
    }

    /// How many cells away a copy can reach a sample: a copy stands up to about 1.4 of its size from its point (half its
    /// height, then its reach), so tall copies reach past the next cell. Capped: each step costs a cube more cells.
    pub fn search_radius(&self) -> i32 {
        let extent = self.size[1].max(self.size[0]) * 1.5 + self.blend;
        ((extent / self.cell.max(1e-6)).ceil() as i32).clamp(1, 4)
    }

    /// How far the copies reach out of the surface: the bounds of a mesh made from it grow by this much.
    pub fn reach(&self) -> f32 {
        if self.subtract { 0.0 } else { self.size[1].max(self.size[0]) * 1.9 + self.blend }
    }
}

/// The shader function `ssurf{id}(p, base, displace)` for a node whose parameters start at `slot`. `surf` and `mask`
/// name functions of a point: the surface field and the mask; `eps` is the step its gradient is taken over. The shape's interpreter
/// (`sdf{id}_at`) must be embedded with z up.
pub fn wgsl(id: u32, slot: usize, surf: &str, mask: &str, eps: f32) -> String {
    let p = |i: usize| format!("P[{}]", slot + i);
    let (seed, cell, density, size_lo, size_hi, jitter, align, spin, by_mask, sink, blend, subtract, roughen, inv) =
        (p(0), p(1), p(2), p(3), p(4), p(5), p(6), p(7), p(8), p(9), p(10), p(11), p(12), p(13));
    let (cx, cy, cz, half, cells, steps) = (p(14), p(15), p(16), p(17), p(18), p(19));
    let (table, entries, ox, oy, oz, dx, dy, dz) = (p(20), p(21), p(22), p(23), p(24), p(25), p(26), p(27));
    format!(
        "
struct SSurf{id} {{ q: vec3f, n: vec3f, size: f32, spin: f32 }}
fn ssurf{id}_smin(a: f32, b: f32, k: f32) -> f32 {{
    if (k <= 0.0) {{ return min(a, b); }}
    let h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}}
// The distance from `p` to the copy standing at surface point `q` with normal `n`.
fn ssurf{id}_one(p: vec3f, q: vec3f, n: vec3f, size: f32, spin: f32) -> f32 {{
    let up = select(vec3f(0.0, 0.0, 1.0), n, {align} > 0.5);
    let sc = size * {inv};
    let centre = q + up * ({half} * sc - {sink} * size);
    let rel = p - centre;
    let reach = size * 0.9;
    let dist = length(rel);
    if (dist > reach + {blend}) {{ return dist - reach; }}
    // A frame round `up`, turned by the copy's spin: the shape's up (+Y in the Composer, +Z here) goes along `up`.
    let helper = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), abs(up.x) > 0.9);
    let t0 = normalize(cross(helper, up));
    let b0 = cross(up, t0);
    let a = spin * 6.2831853 * {spin};
    let t = cos(a) * t0 + sin(a) * b0;
    let b = cross(up, t);
    let local = vec3f(dot(rel, t), dot(rel, b), dot(rel, up));
    return sdf{id}_at(centre + local, centre, sc, vec3f({cx}, {cy}, {cz}));
}}
// The copy cell `id3` holds, placed live: a random point of the cell stepped onto the surface (size 0: none).
fn ssurf{id}_place(id3: vec3i, seed: u32, cell: f32) -> SSurf{id} {{
    var none = SSurf{id}(vec3f(0.0), vec3f(0.0, 0.0, 1.0), 0.0, 0.0);
    let r = hash01(id3, seed);
    if (r.x > {density}) {{ return none; }}
    let r2 = hash01(id3, seed + 1u);
    // Rounds of five readings (the value, then a tetrahedron round it for the gradient), each round a Newton step onto
    // the surface. The surface is read at this one place: the shader compiler copies a shape's interpreter into every
    // call, and with a call per step the compile took minutes.
    var q = (vec3f(id3) + vec3f(0.5) + (r2 - vec3f(0.5)) * {jitter}) * cell;
    var d = 0.0;
    var g = vec3f(0.0);
    let steps = i32({steps});
    for (var j = 0; j < steps; j++) {{
        let s = j % 5;
        let o = tetra(u32(max(s - 1, 0)));
        let v = {surf}(select(q + o * {eps:e}, q, s == 0));
        if (s == 0) {{
            d = v;
            g = vec3f(0.0);
            // The start is in the cell, so further than its diagonal the surface does not pass through it.
            if (j == 0 && abs(v) > 1.74 * cell) {{ return none; }}
        }} else {{
            g += o * v;
        }}
        if (s == 4 && j < steps - 1) {{ q -= d * safe_normalize(g); }}
    }}
    if (abs(d) > 0.02 * cell || any(vec3i(floor(q / cell)) != id3)) {{ return none; }}
    let m = clamp({mask}(q), 0.0, 1.0);
    let r3 = hash01(id3, seed + 2u);
    if (r3.x >= m) {{ return none; }}
    var size = mix({size_lo}, {size_hi}, r3.y);
    if ({by_mask} > 0.5) {{ size = size * m; }}
    return SSurf{id}(q, safe_normalize(g), size, r3.z);
}}
fn ssurf{id}(p: vec3f, base: f32, displace: f32) -> f32 {{
    // A copy is never further from the surface than this, so further out the surface alone decides (the result stays a
    // lower bound of the distance, which keeps ray marching safe).
    let extent = {size_hi} * 1.9 + {blend};
    if (abs(base) > extent + {cell}) {{
        if ({subtract} > 0.5 || base < 0.0) {{ return base; }}
        return base - extent;
    }}
    let seed = u32({seed});
    let cell = {cell};
    let c0 = vec3i(floor(p / cell));
    let cells = i32({cells});
    let org = vec3i(i32({ox}), i32({oy}), i32({oz}));
    let dims = vec3i(i32({dx}), i32({dy}), i32({dz}));
    var near = 1.0e6;
    let side = i32(round(pow(f32(cells), 1.0 / 3.0)));
    let r = side / 2;
    for (var k = 0; k < cells; k++) {{
        let id3 = c0 + vec3i(k % side - r, (k / side) % side - r, k / (side * side) - r);
        var c = SSurf{id}(vec3f(0.0), vec3f(0.0, 0.0, 1.0), 0.0, 0.0);
        if ({table} > 0.5) {{
            // Copies placed before the run: a cell index (0: empty, else 1 + the copy) and eight numbers per copy.
            let rel = id3 - org;
            if (any(rel < vec3i(0)) || any(rel >= dims)) {{ continue; }}
            let e = u32(P[u32({table}) + u32(rel.x + dims.x * (rel.y + dims.y * rel.z))]);
            if (e == 0u) {{ continue; }}
            let b = u32({entries}) + (e - 1u) * 8u;
            c = SSurf{id}(vec3f(P[b], P[b + 1u], P[b + 2u]), vec3f(P[b + 3u], P[b + 4u], P[b + 5u]), P[b + 6u], P[b + 7u]);
        }} else {{
            c = ssurf{id}_place(id3, seed, cell);
        }}
        if (c.size > 0.0) {{ near = min(near, ssurf{id}_one(p, c.q, c.n, c.size, c.spin)); }}
    }}
    let shapes = near + displace * {roughen};
    if ({subtract} > 0.5) {{ return -ssurf{id}_smin(-base, shapes, {blend}); }}
    return ssurf{id}_smin(base, shapes, {blend});
}}
"
    )
}

/// The shader's `hash01` (pcg3d): three numbers in [0, 1] for a cell, the same on the CPU as on the GPU.
fn hash01(c: [i32; 3], seed: u32) -> [f32; 3] {
    let mut v = [(c[0] as u32).wrapping_add(seed.wrapping_mul(0x9E37_79B9)), c[1] as u32, c[2] as u32].map(|x| x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
    let mix = |v: &mut [u32; 3]| {
        v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[2]));
        v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
        v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
    };
    mix(&mut v);
    for x in &mut v {
        *x ^= *x >> 16;
    }
    mix(&mut v);
    v.map(|x| x as f32 / 4_294_967_295.0)
}

/// Copies placed before a run, as the shader reads them: a cell index over the cells `origin .. origin + dims` (0 empty,
/// else 1 + the copy), and per copy its surface point, normal, size and spin.
pub struct Table {
    pub origin: [i32; 3],
    pub dims: [usize; 3],
    pub index: Vec<f32>,
    pub copies: Vec<[f32; 8]>,
}

/// More cells than this and the copies are placed live in the shader instead (the index would be too big).
const MAX_CELLS: usize = 4 << 20;

/// Places the copies once, as the shader's `ssurf{id}_place` would, over the cells of the box `lo..hi`. `surface` gives
/// (distance, gradient) at points, `mask` the mask's value; both are batches on the GPU. None when the box holds too many
/// cells.
pub fn place(p: &ScatterSurfaceParams, lo: [f32; 3], hi: [f32; 3], surface: &mut dyn FnMut(&[[f32; 3]]) -> Vec<[f32; 4]>, mask: Option<&mut dyn FnMut(&[[f32; 3]]) -> Vec<[f32; 4]>>) -> Option<Table> {
    let [seed, cell, density, size_lo, size_hi, jitter, _, _, by_mask, ..] = p.shader_params();
    let seed = seed as u32;
    let origin = [0, 1, 2].map(|a| (lo[a] / cell).floor() as i32 - 1);
    let dims = [0, 1, 2].map(|a| ((hi[a] / cell).floor() as i32 + 1 - origin[a] + 1).max(1) as usize);
    let total = dims.iter().product::<usize>();
    if total > MAX_CELLS {
        return None;
    }
    // The cells that roll a copy, and their starting points.
    let mut cells: Vec<[i32; 3]> = Vec::new();
    let mut q: Vec<[f32; 3]> = Vec::new();
    for z in 0..dims[2] {
        for y in 0..dims[1] {
            for x in 0..dims[0] {
                let id = [origin[0] + x as i32, origin[1] + y as i32, origin[2] + z as i32];
                if hash01(id, seed)[0] > density {
                    continue;
                }
                let r2 = hash01(id, seed.wrapping_add(1));
                cells.push(id);
                q.push([0, 1, 2].map(|a| (id[a] as f32 + 0.5 + (r2[a] - 0.5) * jitter) * cell));
            }
        }
    }
    // Three Newton steps onto the surface, then its value and normal there; cells the surface misses drop out first.
    let mut at = surface(&q);
    let keep: Vec<usize> = (0..q.len()).filter(|&i| at[i][0].abs() <= 1.74 * cell).collect();
    cells = keep.iter().map(|&i| cells[i]).collect();
    q = keep.iter().map(|&i| q[i]).collect();
    at = keep.iter().map(|&i| at[i]).collect();
    let unit = |g: [f32; 4]| {
        let l = (g[1] * g[1] + g[2] * g[2] + g[3] * g[3]).sqrt().max(1e-20);
        [g[1] / l, g[2] / l, g[3] / l]
    };
    for _ in 0..3 {
        for (qi, a) in q.iter_mut().zip(&at) {
            let n = unit(*a);
            *qi = [0, 1, 2].map(|k| qi[k] - a[0] * n[k]);
        }
        at = surface(&q);
    }
    let landed: Vec<usize> = (0..q.len()).filter(|&i| at[i][0].abs() <= 0.02 * cell && (0..3).all(|a| (q[i][a] / cell).floor() as i32 == cells[i][a])).collect();
    let landed_q: Vec<[f32; 3]> = landed.iter().map(|&i| q[i]).collect();
    let m: Vec<f32> = match mask {
        Some(mask) => mask(&landed_q).iter().map(|v| v[0].clamp(0.0, 1.0)).collect(),
        None => vec![1.0; landed.len()],
    };
    let mut table = Table { origin, dims, index: vec![0.0; total], copies: Vec::new() };
    for (k, &i) in landed.iter().enumerate() {
        let r3 = hash01(cells[i], seed.wrapping_add(2));
        if r3[0] >= m[k] {
            continue;
        }
        let mut size = size_lo + (size_hi - size_lo) * r3[1];
        if by_mask > 0.5 {
            size *= m[k];
        }
        let n = unit(at[i]);
        let rel = [0, 1, 2].map(|a| (cells[i][a] - origin[a]) as usize);
        table.copies.push([q[i][0], q[i][1], q[i][2], n[0], n[1], n[2], size, r3[2]]);
        table.index[rel[0] + dims[0] * (rel[1] + dims[1] * rel[2])] = table.copies.len() as f32;
    }
    Some(table)
}

pub fn props(ui: &mut eframe::egui::Ui, p: &mut ScatterSurfaceParams) {
    use eframe::egui;
    let d = ScatterSurfaceParams::default();
    ui.weak("Plants copies of an SDF shape on the surface of any field: barnacles on a rock. Input 1 is the surface (a Load SDF, a mesh, a union of them); input 2 optionally roughens the copies; input 3 is a mask, 0 to 1, read where each copy would stand. Build masks from nodes: the surface's Normal, Math Dot with a direction and a Select for tops only; another Load SDF and a Select for inside a shape; Position for a gradient; Math Multiply to combine. Units are the field's.");
    crate::setting_ui(ui, "file", |ui| ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut p.file).hint_text("a .sdf file").desired_width(150.0).id_salt("scatter surface sdf path"));
        if ui.button("Browse…").clicked() {
            let mut dialog = crate::library::dialog(crate::library::Kind::Sdf, rfd::FileDialog::new().add_filter("SDF Modeler file", &["sdf"]));
            if let Some(dir) = std::path::Path::new(&p.file).parent().filter(|d| d.is_dir()) {
                dialog = dialog.set_directory(dir);
            }
            if let Some(picked) = dialog.pick_file() {
                p.file = picked.to_string_lossy().into_owned();
            }
        }
    }));
    match crate::sdf_node::load(&p.file).as_ref() {
        _ if crate::multiedit::is_mixed("file") => _ = ui.weak("The selected nodes plant different files."),
        Err(e) if !p.file.is_empty() => _ = ui.colored_label(crate::tone::FAILURE, e),
        Err(_) => _ = ui.colored_label(crate::tone::WARNING, "No file chosen: the node passes its input through."),
        Ok(_) => {}
    }
    crate::setting(ui, "seed", &mut p.seed, d.seed, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).prefix("seed ")).on_hover_text("Another seed plants the copies somewhere else."));
    let step = (p.cell * 0.01).max(1e-4);
    crate::setting(ui, "cell", &mut p.cell, d.cell, |ui, v| {
        ui.add(egui::DragValue::new(v).update_while_editing(false).range(1e-4f32..=1.0e7f32).custom_parser(|s| crate::props::at_least(s, 1e-4)).speed(step).prefix("cell ")).on_hover_text("Space is cut into cubes this big, each holding at most one copy: about the distance between copies. Copies taller than about 0.7 of a cell are fine but slower: each sample then looks further for copies that reach it.");
        ui.weak(crate::meshgraph_ui::metres(*v));
    });
    crate::setting(ui, "density", &mut p.density, d.density, |ui, v| _ = ui.add(egui::Slider::new(v, 0.0..=1.0).text("density")).on_hover_text("The chance a cell the surface passes through holds a copy, times the mask."));
    crate::setting(ui, "jitter", &mut p.jitter, d.jitter, |ui, v| _ = ui.add(egui::Slider::new(v, 0.0..=1.0).text("jitter")).on_hover_text("How far a copy strays from the middle of its cell."));
    crate::setting_ui(ui, "size", |ui| ui.horizontal(|ui| {
        ui.label("size");
        let step = (p.size[1] * 0.01).max(1e-4);
        ui.add(egui::DragValue::new(&mut p.size[0]).update_while_editing(false).range(1e-4f32..=1.0e7f32).custom_parser(|s| crate::props::at_least(s, 1e-4)).speed(step));
        ui.add(egui::DragValue::new(&mut p.size[1]).update_while_editing(false).range(1e-4f32..=1.0e7f32).custom_parser(|s| crate::props::at_least(s, 1e-4)).speed(step));
        ui.weak(format!("{} to {}", crate::meshgraph_ui::metres(p.size[0]).trim_start_matches("= "), crate::meshgraph_ui::metres(p.size[1]).trim_start_matches("= ")));
    }))
    .response
    .on_hover_text("Each copy's longest side is a random size between these.");
    crate::setting(ui, "align", &mut p.align, d.align, |ui, v| _ = ui.checkbox(v, "stand along the surface").on_hover_text("On: each copy's up (+Y in the Composer) follows the surface's normal, like barnacles. Off: copies stay upright (+Z), like trees on a boulder."));
    crate::setting(ui, "spin", &mut p.spin, d.spin, |ui, v| _ = ui.checkbox(v, "random turn").on_hover_text("Turn every copy a random angle about its up."));
    crate::setting(ui, "size_by_mask", &mut p.size_by_mask, d.size_by_mask, |ui, v| _ = ui.checkbox(v, "mask shrinks copies").on_hover_text("Where the mask is between 0 and 1, copies are smaller as well as fewer."));
    crate::setting(ui, "sink", &mut p.sink, d.sink, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).range(-0.5f32..=0.5f32).speed(0.005).prefix("sink ").suffix(" x size")));
    let step = (p.cell * 0.002).max(1e-5);
    crate::setting(ui, "blend", &mut p.blend, d.blend, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).range(0.0f32..=1.0e6f32).speed(step).prefix("blend ")).on_hover_text("Width of the smooth join between the copies and the surface."));
    crate::setting(ui, "subtract", &mut p.subtract, d.subtract, |ui, v| _ = ui.checkbox(v, "cut out of the surface").on_hover_text("Subtract the copies (pits, holes) instead of adding them."));
    crate::setting(ui, "roughen", &mut p.roughen, d.roughen, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).range(0.0f32..=100.0f32).speed(0.01).prefix("roughen × ")).on_hover_text("How much of input 2 (the displacement) is added to the copies' field."));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Graph, MathOp, NodeKind};

    /// Barnacles on the top of a ball: copies stand on the surface where the mask (made of nodes: the ball's Normal, its Z,
    /// greater than 0.5) lets them, and nowhere else.
    /// The ball with copies on its top (see the test below): the graph, the ball node and the mask node.
    fn barnacled_ball(sdf: &str) -> (Graph, crate::graph::NodeId, crate::graph::NodeId) {
        let mut g = Graph::default();
        let rock = g.add(NodeKind::LoadSdf(crate::sdf_node::LoadSdfParams { file: sdf.to_string(), size: 1.0, offset: [0.0; 3], ..Default::default() }), [0.0; 2]);
        let normal = g.add(NodeKind::Normal { flip: false }, [0.0; 2]);
        let split = g.add(NodeKind::Separate, [0.0; 2]);
        let top = g.add(NodeKind::Math { op: MathOp::Greater, a: 0.0, b: 0.5, c: 0.0 }, [0.0; 2]);
        let params = ScatterSurfaceParams { file: sdf.to_string(), cell: 0.15, density: 1.0, size: [0.08, 0.08], sink: 0.0, blend: 0.0, ..Default::default() };
        let scatter = g.add(NodeKind::ScatterSurface(params), [0.0; 2]);
        let out = g.add(NodeKind::OutDensity, [0.0; 2]);
        g.connect(rock, normal, 0);
        g.connect(normal, split, 0);
        g.connect_from(split, 2, top, 0);
        g.connect(rock, scatter, 0);
        g.connect(top, scatter, 2);
        g.connect(scatter, out, 0);
        (g, rock, top)
    }

    #[test]
    fn copies_stand_on_the_surface_only_where_the_mask_lets_them() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let sdf = crate::sdf_node::tests::temp_sphere("noiser_scatter_surface.sdf");
        let (g, _, _) = barnacled_ball(&sdf);
        // Points 0.04 above the ball (radius 0.5), the middle height of a copy 0.08 across standing on it.
        let n = 3000;
        let dirs: Vec<[f32; 3]> = (0..n).map(|i| {
            let z = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - z * z).sqrt();
            let a = i as f32 * 2.399_963;
            [r * a.cos(), r * a.sin(), z]
        }).collect();
        let points: Vec<[f32; 3]> = dirs.iter().map(|d| d.map(|c| c * 0.54)).collect();
        let field = crate::gpu_tests::eval(&gpu, &g, &points);
        let inside = |keep: &dyn Fn(f32) -> bool| dirs.iter().zip(&field).filter(|(d, f)| keep(d[2]) && **f < 0.0).count();
        let on_top = inside(&|z| z > 0.7);
        let below = inside(&|z| z < 0.3);
        assert!(on_top > 30, "copies on the top: {on_top} points inside one");
        assert_eq!(below, 0, "the mask keeps copies off the sides and bottom");
        // Away from the copies the field is the ball's.
        let far = crate::gpu_tests::eval(&gpu, &g, &[[0.0, 0.0, -0.8], [0.0, 0.0, 0.0]]);
        assert!((far[0] - 0.3).abs() < 0.02 && (far[1] + 0.5).abs() < 0.02, "{far:?}");
    }

    /// Copies placed before the run (the CPU's hash and Newton steps, the shader reading the table) make the same field as
    /// copies the shader places itself.
    #[test]
    fn placed_copies_match_the_copies_the_shader_places() {
        use crate::meshexport::{Displace, MeshEvaluator};
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let sdf = crate::sdf_node::tests::temp_sphere("noiser_scatter_surface_table.sdf");
        let (g, rock, top) = barnacled_ball(&sdf);
        let only = |src: crate::graph::NodeId| {
            let mut h = g.clone();
            h.nodes.retain(|_, n| !matches!(n.kind, NodeKind::OutDensity));
            let o = h.add(NodeKind::OutDensity, [0.0; 2]);
            h.connect(src, o, 0);
            MeshEvaluator::new_graph(&gpu.device, &gpu.queue, &h, 0, Vec::new(), true, &Default::default()).unwrap()
        };
        let (surface, mask) = (only(rock), only(top));
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let NodeKind::ScatterSurface(p) = &g.nodes.values().find(|n| matches!(n.kind, NodeKind::ScatterSurface(_))).unwrap().kind else { unreachable!() };
        let table = place(p, [-0.6; 3], [0.6; 3], &mut |q| surface.points(d, q, 0.0015), Some(&mut |q| mask.points(d, q, 0.0015))).unwrap();
        assert!(table.copies.len() > 10, "{} copies", table.copies.len());
        let live = MeshEvaluator::new_graph(&gpu.device, &gpu.queue, &g, 0, Vec::new(), true, &Default::default()).unwrap();
        let mut placed = MeshEvaluator::new_graph(&gpu.device, &gpu.queue, &g, 0, Vec::new(), true, &Default::default()).unwrap();
        let (_, slot) = placed.surface_scatters()[0];
        assert!(placed.set_scatter_table(slot, &table));
        let pts: Vec<[f32; 3]> = (0..4000).map(|i| {
            let z = 1.0 - 2.0 * (i as f32 + 0.5) / 4000.0;
            let r = (1.0 - z * z).sqrt();
            let a = i as f32 * 2.399_963;
            [r * a.cos() * 0.54, r * a.sin() * 0.54, z * 0.54]
        }).collect();
        let (a, b) = (live.points(d, &pts, 0.001), placed.points(d, &pts, 0.001));
        let differ = a.iter().zip(&b).filter(|(x, y)| (x[0] - y[0]).abs() > 2e-3).count();
        let inside = b.iter().filter(|v| v[0] < 0.0).count();
        assert!(inside > 30, "points inside copies: {inside}");
        assert!(differ * 100 < pts.len(), "{differ} of {} points differ", pts.len());
    }

    /// Copies taller than a cell reach past the cells next to theirs; the far end of every copy must still be there.
    #[test]
    fn tall_copies_are_whole() {
        use crate::meshexport::{Displace, MeshEvaluator};
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let sdf = crate::sdf_node::tests::temp_sphere("noiser_scatter_surface_tall.sdf");
        let mut g = Graph::default();
        let rock = g.add(NodeKind::LoadSdf(crate::sdf_node::LoadSdfParams { file: sdf.clone(), size: 1.0, offset: [0.0; 3], ..Default::default() }), [0.0; 2]);
        let params = ScatterSurfaceParams { file: sdf, cell: 0.15, density: 0.5, size: [0.25, 0.25], sink: 0.0, blend: 0.0, ..Default::default() };
        assert!(params.search_radius() >= 2);
        let scatter = g.add(NodeKind::ScatterSurface(params.clone()), [0.0; 2]);
        let out = g.add(NodeKind::OutDensity, [0.0; 2]);
        g.connect(rock, scatter, 0);
        g.connect(scatter, out, 0);
        let mut h = g.clone();
        h.nodes.retain(|_, n| !matches!(n.kind, NodeKind::OutDensity));
        let o = h.add(NodeKind::OutDensity, [0.0; 2]);
        h.connect(rock, o, 0);
        let surface = MeshEvaluator::new_graph(&gpu.device, &gpu.queue, &h, 0, Vec::new(), true, &Default::default()).unwrap();
        let d = Displace { amount: 0.0, tile_size: 1.0, prim_size: 1.0, mask: crate::meshmask::PackedMask::NONE };
        let table = place(&params, [-0.6; 3], [0.6; 3], &mut |q| surface.points(d, q, 0.002), None).unwrap();
        assert!(table.copies.len() > 10, "{} copies", table.copies.len());
        let mut ev = MeshEvaluator::new_graph(&gpu.device, &gpu.queue, &g, 0, Vec::new(), true, &Default::default()).unwrap();
        let (_, slot) = ev.surface_scatters()[0];
        assert!(ev.set_scatter_table(slot, &table));
        // Each copy is a ball 0.25 across standing on its point: 0.2 out along the normal is inside its far end.
        let tips: Vec<[f32; 3]> = table.copies.iter().map(|c| [0, 1, 2].map(|k| c[k] + c[3 + k] * 0.2)).collect();
        let missing = ev.points(d, &tips, 0.001).iter().filter(|v| v[0] >= 0.0).count();
        assert_eq!(missing, 0, "{missing} of {} copies lose their far end", tips.len());
    }
}

