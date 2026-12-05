//! Symmetry mode of the meshing nodes: mesh one half of the shape, mirror it, close the seam.
//!
//! The shared mechanism (see `docs/symmetry-mode.md`):
//! 1. the node's field (or the `.sdf` file, for Quad Mesh) is intersected with the half space `coordinate >= offset` of each
//!    chosen axis, so the cut plane becomes a flat cap on the shape;
//! 2. the node meshes that half, cap included;
//! 3. `mirror_close` removes the cap faces, snaps the points of the open border to the plane, and appends the mirror image
//!    with reversed winding, sharing the points on the plane (so there is exactly one point there, by construction).
//!
//! The kept half is the positive one. A shape that is not symmetric comes out as its positive half twice.

use serde::{Deserialize, Serialize};

/// Which planes the mesh is mirrored in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Symmetry {
    #[default]
    None,
    X,
    Y,
    Z,
    XY,
    XZ,
    YZ,
    XYZ,
}

impl Symmetry {
    pub const ALL: [Symmetry; 8] = [Symmetry::None, Symmetry::X, Symmetry::Y, Symmetry::Z, Symmetry::XY, Symmetry::XZ, Symmetry::YZ, Symmetry::XYZ];

    pub fn label(self) -> &'static str {
        match self {
            Symmetry::None => "None",
            Symmetry::X => "X (mirror left/right)",
            Symmetry::Y => "Y",
            Symmetry::Z => "Z",
            Symmetry::XY => "XY",
            Symmetry::XZ => "XZ",
            Symmetry::YZ => "YZ",
            Symmetry::XYZ => "XYZ (an eighth is meshed)",
        }
    }

    /// Which of the axes x, y, z are mirrored.
    pub fn axes(self) -> [bool; 3] {
        match self {
            Symmetry::None => [false; 3],
            Symmetry::X => [true, false, false],
            Symmetry::Y => [false, true, false],
            Symmetry::Z => [false, false, true],
            Symmetry::XY => [true, true, false],
            Symmetry::XZ => [true, false, true],
            Symmetry::YZ => [false, true, true],
            Symmetry::XYZ => [true; 3],
        }
    }
}

/// The symmetry setting of a meshing node. Old graphs have none and load as `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SymmetryParams {
    pub mode: Symmetry,
    /// Where each mirror plane crosses its axis, in the node's units (the field's for Remesh, the file's for Quad Mesh). 0
    /// is the origin of the file or the world.
    pub offset: [f32; 3],
}

impl SymmetryParams {
    pub fn is_on(&self) -> bool {
        self.mode != Symmetry::None
    }

    /// The mirror planes as (axis, coordinate), in the order x, y, z.
    pub fn planes(&self) -> Vec<(usize, f64)> {
        let on = self.mode.axes();
        (0..3).filter(|&a| on[a]).map(|a| (a, self.offset[a] as f64)).collect()
    }

    /// How many times larger the whole mesh is than the part that gets meshed.
    pub fn parts(&self) -> usize {
        1 << self.planes().len()
    }
}

/// The panel part shared by the nodes. `supported` false greys it out with `why` as the tooltip.
pub fn ui(ui: &mut eframe::egui::Ui, p: &mut SymmetryParams, supported: Result<(), &str>) {
    use eframe::egui;
    let d = SymmetryParams::default();
    ui.add_enabled_ui(supported.is_ok(), |ui| {
        let response = ui.scope(|ui| {
            crate::setting(ui, "symmetry", &mut p.mode, d.mode, |ui, v| {
                egui::ComboBox::from_label("symmetry").selected_text(v.label()).show_ui(ui, |ui| {
                    for m in Symmetry::ALL {
                        ui.selectable_value(v, m, m.label());
                    }
                });
            });
        });
        response.response.on_hover_text("Meshes only the half (quarter, eighth) of the shape on the positive side of the plane(s) and mirrors it, so the result is exactly symmetric, closed, and faster to make. The shape should be symmetric: otherwise its positive half is mirrored.");
        if p.is_on() {
            let on = p.mode.axes();
            for (a, name) in ["x", "y", "z"].into_iter().enumerate() {
                if on[a] {
                    crate::setting(ui, &format!("symmetry_offset_{name}"), &mut p.offset[a], 0.0, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).speed(0.01).prefix(format!("plane {name} = "))).on_hover_text("Where the mirror plane crosses this axis."));
                }
            }
        }
    });
    if let Err(why) = supported {
        ui.weak("Symmetry: not available here.").on_hover_text(why);
    }
}

/// A polygon mesh in the form the mirroring works on. `edges` rides along (the Quad Mesh patch borders): it is filtered and
/// mirrored with the points.
#[derive(Clone, Debug, Default)]
pub struct PolyCut {
    pub positions: Vec<[f64; 3]>,
    pub faces: Vec<Vec<u32>>,
    pub edges: Vec<(u32, u32)>,
}

/// What `mirror_close` did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorReport {
    /// Faces lying in a plane (the caps) that were taken away.
    pub removed: usize,
    /// Points moved onto a plane and shared with their mirror image.
    pub welded: usize,
    /// Faces that lay in a plane with all their points on the open border without being read as cap faces: dropped with the cap.
    pub flat_leftovers: usize,
}

/// A point this close to a plane is on it.
const ON_PLANE: f64 = 5e-7;

fn newell(positions: &[[f64; 3]], face: &[u32]) -> [f64; 3] {
    let mut n = [0.0; 3];
    for k in 0..face.len() {
        let a = positions[face[k] as usize];
        let b = positions[face[(k + 1) % face.len()] as usize];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    n
}

/// Removes the cap on each plane, then mirrors in each plane in turn, welding the border. `size` is the typical edge length of the
/// mesh: a face is a cap when all its points are within 0.35 `size` of the plane and it faces along it (or is a sliver).
pub fn mirror_close(mesh: &mut PolyCut, planes: &[(usize, f64)], size: f64) -> MirrorReport {
    let mut report = MirrorReport::default();
    // All caps go first: a cap on the second plane must not count as part of the first plane's open border.
    let mut caps: Vec<Vec<bool>> = Vec::new();
    let tol = 0.35 * size;
    for &(axis, c) in planes {
        let cap: Vec<bool> = mesh
            .faces
            .iter()
            .map(|f| {
                if !f.iter().all(|&i| (mesh.positions[i as usize][axis] - c).abs() < tol) {
                    return false;
                }
                let n = newell(&mesh.positions, f);
                let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                // A sliver at the corner where a cap meets the surface has no normal worth reading: its place decides.
                len < 0.1 * size * size || n[axis].abs() > 0.9 * len
            })
            .collect();
        caps.push(cap);
    }
    // Faces that are a cap of any plane are dropped now; the points of their rims are remembered per plane.
    let mut on_cap: Vec<Vec<bool>> = vec![vec![false; mesh.positions.len()]; planes.len()];
    let mut kept = Vec::new();
    for (index, f) in mesh.faces.iter().enumerate() {
        match (0..planes.len()).find(|&k| caps[k][index]) {
            Some(k) => {
                report.removed += 1;
                for &i in f {
                    on_cap[k][i as usize] = true;
                }
            }
            None => kept.push(f.clone()),
        }
    }
    mesh.faces = kept;
    for (k, &(axis, c)) in planes.iter().enumerate() {
        mirror_in(mesh, axis, c, tol, &mut on_cap, k, &mut report);
    }
    report
}

fn mirror_in(mesh: &mut PolyCut, axis: usize, c: f64, tol: f64, on_cap: &mut [Vec<bool>], k: usize, report: &mut MirrorReport) {
    let n = mesh.positions.len();
    // The open border: points of edges used once (in one direction only) that are also on this plane's removed cap. A face left
    // with all its points on the border lies in the plane too: it is part of the cap, and the border moves in past it.
    let mut weld = vec![false; n];
    loop {
        let mut directed: std::collections::HashSet<(u32, u32)> = Default::default();
        for f in &mesh.faces {
            for j in 0..f.len() {
                directed.insert((f[j], f[(j + 1) % f.len()]));
            }
        }
        weld = vec![false; n];
        for &(a, b) in &directed {
            if !directed.contains(&(b, a)) {
                for i in [a, b] {
                    if on_cap[k][i as usize] && (mesh.positions[i as usize][axis] - c).abs() < 2.0 * tol {
                        weld[i as usize] = true;
                    }
                }
            }
        }
        let before = mesh.faces.len();
        let mut kept = Vec::with_capacity(before);
        for f in std::mem::take(&mut mesh.faces) {
            if f.iter().all(|&i| weld[i as usize]) {
                report.flat_leftovers += 1;
                for &i in &f {
                    on_cap[k][i as usize] = true;
                }
            } else {
                kept.push(f);
            }
        }
        mesh.faces = kept;
        if mesh.faces.len() == before {
            break;
        }
    }
    for (i, w) in weld.iter().enumerate() {
        if *w {
            mesh.positions[i][axis] = c;
            report.welded += 1;
        }
    }
    // A point that already sits on the plane is its own mirror image, border or not: a copy next to it would be a duplicate. Unless
    // it shares an inner edge with another welded point: that edge would then lie on four faces.
    let mut inner: std::collections::HashMap<(u32, u32), usize> = Default::default();
    for f in &mesh.faces {
        for j in 0..f.len() {
            let (a, b) = (f[j], f[(j + 1) % f.len()]);
            *inner.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut neighbours: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (&(a, b), &uses) in &inner {
        if uses > 1 {
            neighbours[a as usize].push(b);
            neighbours[b as usize].push(a);
        }
    }
    for i in 0..n {
        if !weld[i] && (mesh.positions[i][axis] - c).abs() < ON_PLANE && neighbours[i].iter().all(|&j| !weld[j as usize]) {
            weld[i] = true;
            mesh.positions[i][axis] = c;
            report.welded += 1;
        }
    }
    // Only the points that kept faces use (and cap-less edge rims) are carried over.
    let mut used = vec![false; n];
    for f in &mesh.faces {
        for &i in f {
            used[i as usize] = true;
        }
    }
    let mut new_index = vec![u32::MAX; n];
    let mut positions: Vec<[f64; 3]> = Vec::new();
    for i in 0..n {
        if used[i] {
            new_index[i] = positions.len() as u32;
            positions.push(mesh.positions[i]);
        }
    }
    let mut mirror_index = vec![u32::MAX; n];
    for i in 0..n {
        if !used[i] {
            continue;
        }
        if weld[i] {
            mirror_index[i] = new_index[i];
        } else {
            let mut p = mesh.positions[i];
            p[axis] = 2.0 * c - p[axis];
            mirror_index[i] = positions.len() as u32;
            positions.push(p);
        }
    }
    let mut faces: Vec<Vec<u32>> = mesh.faces.iter().map(|f| f.iter().map(|&i| new_index[i as usize]).collect()).collect();
    for f in &mesh.faces {
        faces.push(f.iter().rev().map(|&i| mirror_index[i as usize]).collect());
    }
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for &(a, b) in &mesh.edges {
        if used[a as usize] && used[b as usize] {
            edges.push((new_index[a as usize], new_index[b as usize]));
            let m = (mirror_index[a as usize], mirror_index[b as usize]);
            if m != (new_index[a as usize], new_index[b as usize]) {
                edges.push(m);
            }
        }
    }
    // The other planes' bookkeeping follows the points: the mirror image of a point on a cap is on the mirror image of it.
    for (j, flags) in on_cap.iter_mut().enumerate() {
        if j == k {
            continue;
        }
        let mut next = vec![false; positions.len()];
        for i in 0..n {
            if used[i] && flags[i] {
                next[new_index[i] as usize] = true;
                next[mirror_index[i] as usize] = true;
            }
        }
        *flags = next;
    }
    on_cap[k] = vec![false; positions.len()];
    mesh.positions = positions;
    mesh.faces = faces;
    mesh.edges = edges;
}

/// The mean edge length of a polygon mesh, for the tolerance of `mirror_close`.
pub fn mean_edge(positions: &[[f64; 3]], faces: &[Vec<u32>]) -> f64 {
    let (mut total, mut count) = (0.0, 0usize);
    for f in faces {
        for k in 0..f.len() {
            let (a, b) = (positions[f[k] as usize], positions[f[(k + 1) % f.len()] as usize]);
            total += ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
            count += 1;
        }
    }
    if count == 0 { 0.0 } else { total / count as f64 }
}

/// Open edges (used once), edges on three or more faces, and edges run the same way twice, of a polygon mesh.
pub fn edge_defects(faces: &[Vec<u32>]) -> (usize, usize, usize) {
    let mut directed: std::collections::HashMap<(u32, u32), usize> = Default::default();
    for f in faces {
        for k in 0..f.len() {
            *directed.entry((f[k], f[(k + 1) % f.len()])).or_default() += 1;
        }
    }
    let open = directed.keys().filter(|&&(a, b)| !directed.contains_key(&(b, a))).count();
    let same_way = directed.values().filter(|&&n| n > 1).count();
    let mut undirected: std::collections::HashMap<(u32, u32), usize> = Default::default();
    for (&(a, b), n) in &directed {
        *undirected.entry((a.min(b), a.max(b))).or_default() += n;
    }
    let multi = undirected.values().filter(|&&n| n > 2).count();
    (open, multi, same_way)
}

/// `mirror_close` on a triangle mesh (a Remesh result).
pub fn mirror_triangles(mesh: &mut crate::surface::RawMesh, planes: &[(usize, f64)]) -> MirrorReport {
    let mut cut = PolyCut {
        positions: mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect(),
        faces: mesh.triangles.iter().map(|t| t.to_vec()).collect(),
        edges: Vec::new(),
    };
    let size = mean_edge(&cut.positions, &cut.faces);
    let report = mirror_close(&mut cut, planes, size);
    mesh.positions = cut.positions.iter().map(|p| p.map(|v| v as f32)).collect();
    mesh.triangles = cut.faces.iter().map(|f| [f[0], f[1], f[2]]).collect();
    mesh.normals = vec![[0.0, 0.0, 1.0]; mesh.positions.len()];
    mesh.recompute_normals();
    report
}

/// The `.sdf` file with every layer's assembly cut to the positive side of the planes (a copy of the assembly per layer, with an
/// intersecting box added whose face lies in each plane). The planes are in the file's coordinates; a rotated layer cannot be cut
/// along them and is refused.
pub fn half_file(file: &crate::sdf_file::SdfFile, planes: &[(usize, f64)]) -> Result<crate::sdf_file::SdfFile, String> {
    use serde_json::json;
    let mut out = file.clone();
    let fields = crate::sdf_model::layer_fields(file);
    for li in 0..out.layers.len() {
        let layer = out.layers[li].clone();
        if layer.rotation.iter().any(|r| r.abs() > 1e-9) {
            return Err(format!("symmetry: layer \"{}\" is rotated; the mirror planes are in the file's axes, so rotate the shapes inside the assembly instead", layer.name));
        }
        let Some(assembly) = out.assemblies.get(layer.assembly).cloned() else { continue };
        // The shapes' box in the assembly's frame. The cutting boxes hug it (with a margin): a huge box would stretch every
        // grid the meshers lay over the file.
        let Some((lo, hi)) = fields.get(li).and_then(|f| f.gpu_scene(None).bounds) else { continue };
        let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(1e-6);
        let margin = 0.25 * longest;
        let mut cut = assembly;
        for &(axis, c) in planes {
            let s = if layer.scale[axis] == 0.0 { 1.0 } else { layer.scale[axis] };
            // The plane in the assembly's own frame. A mirrored layer (negative scale) keeps the other side of the file, which
            // mirrors to the same result.
            let plane = (c - layer.position[axis]) / s;
            if hi[axis] < plane {
                return Err(format!("symmetry: the plane at {c} is past layer \"{}\": nothing is left on its positive side", layer.name));
            }
            let mut position = [0.0; 3];
            let mut size = [0.0; 3];
            for a in 0..3 {
                let (from, to) = if a == axis { (plane, hi[a] + margin) } else { (lo[a] - margin, hi[a] + margin) };
                position[a] = 0.5 * (from + to);
                size[a] = to - from;
            }
            let node = crate::sdf_file::Node {
                name: "Symmetry cut".into(),
                hidden: false,
                kind: "shape".into(),
                position,
                rotation: [0.0; 3],
                scale: size,
                color: [0.5; 3],
                params: json!({
                    "mode": "intersect", "chamfer": false, "blend": 0.0, "blend_strength": 0.0,
                    "mirror_x": false, "mirror_y": false, "mirror_z": false, "mirror_blend": 0,
                    "brush": "cube", "bevel": 0.0, "round": 0.0, "thickness": 1, "cone": 0, "star": 0, "points": 6,
                    "repeat_mode": "linear", "linear_repeats": [1, 1, 1], "steps": [1.5, 1.5, 1.5],
                    "radial_repeats": 1, "radius": 1.5, "repeat_axis": "x"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                children: None,
            };
            cut.shapes.push(node);
        }
        out.assemblies.push(cut);
        out.layers[li].assembly = out.assemblies.len() - 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_half() -> PolyCut {
        // The positive half of a unit cube (x from 0 to 1) as quads, with its cap at x = 0 (wound outwards, towards -x).
        let p: Vec<[f64; 3]> = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0]];
        let faces = vec![
            vec![0, 3, 2, 1], // z = 0
            vec![4, 5, 6, 7], // z = 1
            vec![0, 1, 5, 4], // y = 0
            vec![3, 7, 6, 2], // y = 1
            vec![1, 2, 6, 5], // x = 1
            vec![0, 4, 7, 3], // x = 0: the cap
        ];
        PolyCut { positions: p, faces, edges: Vec::new() }
    }

    #[test]
    fn mirroring_a_half_box_closes_it_with_shared_points() {
        let mut m = box_half();
        let r = mirror_close(&mut m, &[(0, 0.0)], 1.0);
        assert_eq!(r.removed, 1);
        assert_eq!(m.positions.len(), 12, "4 on the plane once, 4 + 4 on either side");
        assert_eq!(m.faces.len(), 10);
        assert_eq!(edge_defects(&m.faces), (0, 0, 0));
        for p in &m.positions {
            assert!(m.positions.iter().any(|q| (q[0] + p[0]).abs() < 1e-12 && q[1] == p[1] && q[2] == p[2]));
        }
    }

    #[test]
    fn a_quarter_closes_over_two_planes() {
        // The quadrant x, z >= 0 of a box from -1 to 1 in x and z.
        let mut m = PolyCut::default();
        let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        for y in [0.0, 1.0] {
            for c in corners {
                m.positions.push([c[0], y, c[1]]);
            }
        }
        // Bottom, top, outer sides (x = 1, z = 1), and the two caps (x = 0, z = 0).
        m.faces = vec![vec![0, 1, 2, 3], vec![4, 7, 6, 5], vec![1, 5, 6, 2], vec![2, 6, 7, 3], vec![0, 3, 7, 4], vec![0, 4, 5, 1]];
        mirror_close(&mut m, &[(0, 0.0), (2, 0.0)], 1.0);
        assert_eq!(m.faces.len(), 4 * 4);
        assert_eq!(edge_defects(&m.faces), (0, 0, 0));
    }

    use crate::sdf_file::SdfFile;

    fn load(name: &str) -> SdfFile {
        SdfFile::load(std::path::Path::new(&format!("{}/tests/shape_quads/{name}", env!("CARGO_MANIFEST_DIR")))).unwrap()
    }

    /// Mirror symmetry within 1e-6 about every plane, no two points closer than that, and a closed, consistently wound surface.
    fn assert_mirrored(positions: &[[f64; 3]], faces: &[Vec<u32>], planes: &[(usize, f64)], allowed_twins: usize) {
        let used: std::collections::BTreeSet<u32> = faces.iter().flatten().copied().collect();
        let points: Vec<[f64; 3]> = used.iter().map(|&i| positions[i as usize]).collect();
        let key = |p: &[f64; 3]| p.map(|v| (v / 1e-5).round() as i64);
        let mut cells: std::collections::HashMap<[i64; 3], Vec<usize>> = Default::default();
        for (n, p) in points.iter().enumerate() {
            cells.entry(key(p)).or_default().push(n);
        }
        let near = |q: &[f64; 3]| {
            let k = key(q);
            let mut found = Vec::new();
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &n in cells.get(&[k[0] + dx, k[1] + dy, k[2] + dz]).into_iter().flatten() {
                            if (0..3).all(|a| (points[n][a] - q[a]).abs() < 1e-6) {
                                found.push(n);
                            }
                        }
                    }
                }
            }
            found
        };
        let mut twins = 0;
        for p in &points {
            twins += near(p).len() - 1;
            for &(axis, c) in planes {
                let mut q = *p;
                q[axis] = 2.0 * c - q[axis];
                assert!(!near(&q).is_empty(), "no mirror image of {p:?} about axis {axis} at {c}");
            }
        }
        assert!(twins <= allowed_twins, "{twins} points have another point within 1e-6 (at most {allowed_twins} allowed)");
        let (open, many, same_way) = edge_defects(faces);
        assert_eq!((open, many, same_way), (0, 0, 0), "open edges, edges on 3+ faces, edges wound twice");
    }

    fn polys(mesh: &crate::surface::RawMesh) -> (Vec<[f64; 3]>, Vec<Vec<u32>>) {
        (mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect(), mesh.triangles.iter().map(|t| t.to_vec()).collect())
    }

    fn quiet() -> impl FnMut(&str) {
        |_: &str| {}
    }

    #[test]
    fn half_file_cuts_every_layer_in_its_own_frame() {
        let mut file = load("boxcyl.sdf");
        file.layers[0].position = [0.5, 0.0, 0.0];
        let half = half_file(&file, &[(0, 0.5)]).unwrap();
        let field = crate::sdf_model::layer_fields(&half).remove(0);
        // The plane x = 0.5 of the file is at x = 0 of the assembly: inside on the positive side only.
        assert!(field.distance([0.9, 0.0, 0.0]).unwrap() < 0.0);
        assert!(field.distance([0.2, 0.0, 0.0]).unwrap() > 0.0);
        file.layers[0].rotation = [0.0, 0.3, 0.0];
        assert!(half_file(&file, &[(0, 0.5)]).is_err());
    }

    #[test]
    fn shape_patches_mirrored_in_x_and_xz_are_closed_and_symmetric() {
        let file = load("boxcyl.sdf");
        let full = crate::quadfield::shape_patches_file_mirrored(&file, 0.1, "", true, 2.5, false, 60, &[], &mut quiet(), &|_| {}).unwrap().1.len();
        for planes in [vec![(0usize, 0.0f64)], vec![(0, 0.0), (2, 0.0)]] {
            let half = half_file(&file, &planes).unwrap();
            let (mesh, faces, borders) = crate::quadfield::shape_patches_file_mirrored(&half, 0.1, "", true, 2.5, false, 60, &planes, &mut quiet(), &|_| {}).unwrap();
            let (positions, _) = polys(&mesh);
            assert_mirrored(&positions, &faces, &planes, 8);
            let edges: std::collections::BTreeSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
            assert!(!borders.is_empty() && borders.iter().all(|&(a, b)| edges.contains(&(a.min(b), a.max(b)))));
            eprintln!("shape patches {planes:?}: {} faces against {full} without symmetry", faces.len());
            assert!((faces.len() as f64 / full as f64 - 1.0).abs() < 0.35, "about the same number of faces as the whole shape");
        }
    }

    #[test]
    fn field_aligned_mirrored_is_closed_and_symmetric() {
        let file = load("boxcyl.sdf");
        let planes = vec![(0usize, 0.0f64), (2, 0.0)];
        let half = half_file(&file, &planes).unwrap();
        let (mesh, faces) = crate::quadfield::mesh_file_mirrored(&half, 0.1, "", false, true, true, &planes, &|p| p, &mut quiet(), &|_| {}).unwrap();
        let positions: Vec<[f64; 3]> = mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect();
        assert_mirrored(&positions, &faces, &planes, 0);
        let (_, triangles) = polys(&mesh);
        assert_mirrored(&positions, &triangles, &planes, 0);
    }

    #[test]
    fn patches_mirrored_is_symmetric() {
        let file = load("boxcyl.sdf");
        let planes = vec![(0usize, 0.0f64)];
        let half = half_file(&file, &planes).unwrap();
        let mesh = crate::sdf_quads::mesh_file_mirrored(&half, 0.1, "", &planes, &|p| p, &mut quiet(), &|_| {}).unwrap();
        let (positions, triangles) = polys(&mesh);
        assert_mirrored(&positions, &triangles, &planes, 0);
    }

    #[test]
    #[ignore = "prints sizes"]
    fn sizes() {
        let file = load("boxcyl.sdf");
        let mut log = |_: &str| {};
        for edge in [0.07, 0.1, 0.14, 0.2] {
            let (_, f, _) = crate::quadfield::shape_patches_file_mirrored(&file, edge, "", true, 2.5, false, 60, &[], &mut log, &|_| {}).unwrap();
            let planes = vec![(0usize, 0.0f64)];
            let half = half_file(&file, &planes).unwrap();
            let r = crate::quadfield::shape_patches_file_mirrored(&half, edge, "", true, 2.5, false, 60, &planes, &mut log, &|_| {});
            eprintln!("SIZES edge {edge}: full {} mirrored {:?}", f.len(), r.map(|r| r.1.len()));
        }
    }
}
