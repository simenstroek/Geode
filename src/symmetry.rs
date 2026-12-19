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

/// The panel part shared by the nodes. With `Err(why)` the control is greyed out (it shows None) and `why` is its tooltip.
pub fn ui(ui: &mut eframe::egui::Ui, p: &mut SymmetryParams, supported: Result<(), &str>) {
    if let Err(why) = supported {
        let tip = format!("Not available for this node. {why}");
        // Drawn like a setting row, but not one (the node has no symmetry setting to edit).
        ui.add_enabled_ui(false, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(14.0 + ui.spacing().item_spacing.x);
                crate::param_label(ui, "symmetry", &tip);
                eframe::egui::ComboBox::from_id_salt("symmetry unavailable").selected_text(Symmetry::None.label()).width(ui.available_width() - 8.0).show_ui(ui, |_| {});
            });
        })
        .response
        .on_disabled_hover_text(tip);
        return;
    }
    let d = SymmetryParams::default();
    let options: Vec<(Symmetry, &str)> = Symmetry::ALL.into_iter().map(|m| (m, m.label())).collect();
    crate::param_choice(ui, "symmetry/mode", "symmetry", "Mesh only the half (quarter, eighth) of the shape on the positive side of the plane(s) and mirror it: the result is exactly symmetric, closed, and faster to make. The shape should be symmetric, or its positive half is what you get. See docs/symmetry-mode.md.", &mut p.mode, d.mode, &options);
    if p.is_on() {
        let on = p.mode.axes();
        let tip = "Where the mirror plane crosses this axis, in the units of the node (the file's for Quad Mesh, the field's for Remesh). 0 is the origin.";
        for (a, name) in ["x", "y", "z"].into_iter().enumerate() {
            if on[a] {
                crate::param_row(ui, &format!("symmetry/offset/{a}"), &format!("plane {name} at"), tip, &mut p.offset[a], 0.0, |ui, v| {
                    crate::fill(ui, crate::numexpr::drag(v).update_while_editing(false).speed(0.01)).on_hover_text(tip);
                });
            }
        }
    }
}

/// A polygon mesh in the form the mirroring works on. `edges` rides along (the Quad Mesh patch borders): it is filtered and
/// mirrored with the points.
#[derive(Clone, Debug, Default)]
pub struct PolyCut {
    pub positions: Vec<[f64; 3]>,
    pub faces: Vec<Vec<u32>>,
    pub edges: Vec<(u32, u32)>,
    /// Merge points that end up in the same place on a plane (a mesh whose method parts coincident points on purpose, as Shape
    /// patches does against edges on four faces, leaves them).
    pub merge_twins: bool,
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
/// mesh. A face is a cap when it lies in the plane (all its points within 0.15 `size`) and faces along it, or is a sliver; the cap
/// then grows over neighbouring faces that face along the plane and stay within 0.6 `size` of it (a cap's corner next to the rim
/// is often a little off the plane). Faces that only happen to lie parallel to the plane, not touching its cap, stay.
pub fn mirror_close(mesh: &mut PolyCut, planes: &[(usize, f64)], size: f64) -> MirrorReport {
    let mut caps: Vec<Vec<bool>> = Vec::new();
    for &(axis, c) in planes {
        let facing: Vec<(bool, bool)> = mesh
            .faces
            .iter()
            .map(|f| {
                let n = newell(&mesh.positions, f);
                let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                // A sliver at the corner where a cap meets the surface has no normal worth reading: its place decides.
                (len < 0.1 * size * size, n[axis].abs() > 0.8 * len)
            })
            .collect();
        let within = |f: &[u32], limit: f64| f.iter().all(|&i| (mesh.positions[i as usize][axis] - c).abs() < limit);
        let mut cap: Vec<bool> = mesh.faces.iter().enumerate().map(|(i, f)| within(f, 0.15 * size) && (facing[i].0 || facing[i].1)).collect();
        // Grow across shared edges.
        let mut by_edge: std::collections::HashMap<(u32, u32), Vec<usize>> = Default::default();
        for (i, f) in mesh.faces.iter().enumerate() {
            for k in 0..f.len() {
                let (a, b) = (f[k], f[(k + 1) % f.len()]);
                by_edge.entry((a.min(b), a.max(b))).or_default().push(i);
            }
        }
        let mut frontier: Vec<usize> = (0..cap.len()).filter(|&i| cap[i]).collect();
        while let Some(i) = frontier.pop() {
            let f = &mesh.faces[i];
            for k in 0..f.len() {
                let (a, b) = (f[k], f[(k + 1) % f.len()]);
                for &j in &by_edge[&(a.min(b), a.max(b))] {
                    if !cap[j] && within(&mesh.faces[j], 0.6 * size) && (facing[j].0 || facing[j].1) {
                        cap[j] = true;
                        frontier.push(j);
                    }
                }
            }
        }
        caps.push(cap);
    }
    mirror_close_with_caps(mesh, planes, size, &caps)
}

/// `mirror_close` when the caller knows which faces are the cap of each plane (`caps[plane][face]`), as Shape patches does from
/// its patches.
pub fn mirror_close_with_caps(mesh: &mut PolyCut, planes: &[(usize, f64)], size: f64, caps: &[Vec<bool>]) -> MirrorReport {
    let mut report = MirrorReport::default();
    let tol = 0.35 * size;
    // All caps go first: a cap on the second plane must not count as part of the first plane's open border. The points of their
    // rims are remembered per plane.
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
                    if (on_cap[k][i as usize] && (mesh.positions[i as usize][axis] - c).abs() < 2.0 * tol) || (mesh.positions[i as usize][axis] - c).abs() < ON_PLANE {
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
    if mesh.merge_twins {
        // Points that are now in the same place on the plane are one point.
        let mut at: std::collections::HashMap<[i64; 3], Vec<u32>> = Default::default();
        let mut into: Vec<u32> = (0..n as u32).collect();
        for i in 0..n {
            if !weld[i] {
                continue;
            }
            let p = mesh.positions[i];
            let key = p.map(|v| (v / 2e-6).floor() as i64);
            let mut found = None;
            'cells: for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &j in at.get(&[key[0] + dx, key[1] + dy, key[2] + dz]).into_iter().flatten() {
                            if (0..3).all(|a| (mesh.positions[j as usize][a] - p[a]).abs() < 1e-6) {
                                found = Some(j);
                                break 'cells;
                            }
                        }
                    }
                }
            }
            match found {
                Some(j) => into[i] = j,
                None => at.entry(key).or_default().push(i as u32),
            }
        }
        for f in &mut mesh.faces {
            for i in f.iter_mut() {
                *i = into[*i as usize];
            }
        }
        mesh.faces.retain(|f| (0..f.len()).all(|a| (a + 1..f.len()).all(|b| f[a] != f[b])));
        for e in &mut mesh.edges {
            *e = (into[e.0 as usize], into[e.1 as usize]);
        }
        mesh.edges.retain(|e| e.0 != e.1);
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
        merge_twins: true,
    };
    let size = mean_edge(&cut.positions, &cut.faces);
    let report = mirror_close(&mut cut, planes, size);
    mesh.positions = cut.positions.iter().map(|p| p.map(|v| v as f32)).collect();
    mesh.triangles = cut.faces.iter().map(|f| [f[0], f[1], f[2]]).collect();
    mesh.normals = vec![[0.0, 0.0, 1.0]; mesh.positions.len()];
    mesh.recompute_normals();
    report
}

/// `mirror_triangles` for a mesh that reaches past each plane instead of ending in a cap: the triangles are cut at the planes (the
/// kept side is the positive one), the cut points lie on the plane exactly and are shared between neighbouring triangles, and
/// the rest is mirrored. For a mesher whose triangle size follows curvature, which would shrink them along a cap's sharp rim.
pub fn mirror_triangles_clipped(mesh: &mut crate::surface::RawMesh, planes: &[(usize, f64)]) -> MirrorReport {
    let mut positions: Vec<[f64; 3]> = mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect();
    let mut faces: Vec<Vec<u32>> = mesh.triangles.iter().map(|t| t.to_vec()).collect();
    for &(axis, c) in planes {
        let mut on_edge: std::collections::HashMap<(u32, u32), u32> = Default::default();
        let mut cut_point = |positions: &mut Vec<[f64; 3]>, a: u32, b: u32| -> u32 {
            let key = (a.min(b), a.max(b));
            if let Some(&i) = on_edge.get(&key) {
                return i;
            }
            let (p, q) = (positions[key.0 as usize], positions[key.1 as usize]);
            let t = (c - p[axis]) / (q[axis] - p[axis]);
            let mut point = [0.0; 3];
            for k in 0..3 {
                point[k] = p[k] + t * (q[k] - p[k]);
            }
            point[axis] = c;
            positions.push(point);
            let i = positions.len() as u32 - 1;
            on_edge.insert(key, i);
            i
        };
        let mut next: Vec<Vec<u32>> = Vec::with_capacity(faces.len());
        for f in &faces {
            let inside: Vec<bool> = f.iter().map(|&i| positions[i as usize][axis] >= c).collect();
            let count = inside.iter().filter(|&&x| x).count();
            match count {
                3 => next.push(f.clone()),
                0 => {}
                _ => {
                    // Walk the triangle's outline, keeping the points on the positive side and adding the ones where it crosses.
                    let mut polygon: Vec<u32> = Vec::new();
                    for k in 0..3 {
                        let (a, b) = (f[k], f[(k + 1) % 3]);
                        let (ia, ib) = (inside[k], inside[(k + 1) % 3]);
                        if ia {
                            polygon.push(a);
                        }
                        if ia != ib {
                            polygon.push(cut_point(&mut positions, a, b));
                        }
                    }
                    for k in 1..polygon.len().saturating_sub(1) {
                        next.push(vec![polygon[0], polygon[k], polygon[k + 1]]);
                    }
                }
            }
        }
        faces = next;
    }
    let mut cut = PolyCut { positions, faces, edges: Vec::new(), merge_twins: true };
    let size = mean_edge(&cut.positions, &cut.faces);
    let no_caps: Vec<Vec<bool>> = planes.iter().map(|_| vec![false; cut.faces.len()]).collect();
    let report = mirror_close_with_caps(&mut cut, planes, size, &no_caps);
    mesh.positions = cut.positions.iter().map(|p| p.map(|v| v as f32)).collect();
    mesh.triangles = cut.faces.iter().map(|f| [f[0], f[1], f[2]]).collect();
    mesh.normals = vec![[0.0, 0.0, 1.0]; mesh.positions.len()];
    mesh.recompute_normals();
    report
}

/// Whether the cutting box's face sits exactly on the plane or a hair inside the kept side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nudge {
    None,
    /// For the Shape patches method, whose marching cubes proxy goes degenerate with a cap exactly on a sample plane.
    Inside,
}

/// The `.sdf` file with every layer's assembly cut to the positive side of the planes (a copy of the assembly per layer, with an
/// intersecting box added whose face lies in each plane). The planes are in the file's coordinates; a rotated layer cannot be cut
/// along them and is refused.
pub fn half_file(file: &crate::sdf_file::SdfFile, planes: &[(usize, f64)], nudge: Nudge) -> Result<crate::sdf_file::SdfFile, String> {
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
            // A hair inside the kept side: a cap exactly on the symmetric grids the meshers lay over a symmetric shape (the sample
            // points of a marching cubes pass through the plane) makes their surface degenerate. The border is snapped back to the
            // plane afterwards.
            let plane = (c - layer.position[axis]) / s + if nudge == Nudge::Inside { 0.0009 * longest } else { 0.0 };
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
        PolyCut { positions: p, faces, edges: Vec::new(), merge_twins: false }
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
            // Only on a plane: a method may part coincident points elsewhere on purpose.
            if planes.iter().any(|&(axis, c)| (p[axis] - c).abs() < 1e-6) {
                twins += near(p).len() - 1;
            }
            for &(axis, c) in planes {
                let mut q = *p;
                q[axis] = 2.0 * c - q[axis];
                assert!(!near(&q).is_empty(), "no mirror image of {p:?} about axis {axis} at {c}");
            }
        }
        assert!(twins <= allowed_twins, "{twins} points on a plane have another point within 1e-6 (at most {allowed_twins} allowed)");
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
        let half = half_file(&file, &[(0, 0.5)], Nudge::None).unwrap();
        let field = crate::sdf_model::layer_fields(&half).remove(0);
        // The plane x = 0.5 of the file is at x = 0 of the assembly: inside on the positive side only.
        assert!(field.distance([0.9, 0.0, 0.0]).unwrap() < 0.0);
        assert!(field.distance([0.2, 0.0, 0.0]).unwrap() > 0.0);
        file.layers[0].rotation = [0.0, 0.3, 0.0];
        assert!(half_file(&file, &[(0, 0.5)], Nudge::None).is_err());
    }

    #[test]
    fn shape_patches_mirrored_in_x_and_xz_are_closed_and_symmetric() {
        let file = load("boxcyl.sdf");
        let full = crate::quadfield::shape_patches_file_mirrored(&file, 0.1, "", true, 2.5, 60, false, &[], &mut quiet(), &|_| {}).unwrap().1.len();
        for planes in [vec![(0usize, 0.0f64)], vec![(0, 0.0), (2, 0.0)]] {
            let half = half_file(&file, &planes, Nudge::Inside).unwrap();
            let (mesh, faces, borders) = crate::quadfield::shape_patches_file_mirrored(&half, 0.1, "", true, 2.5, 60, false, &planes, &mut quiet(), &|_| {}).unwrap();
            let (positions, _) = polys(&mesh);
            assert_mirrored(&positions, &faces, &planes, 0);
            let edges: std::collections::BTreeSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
            assert!(!borders.is_empty() && borders.iter().all(|&(a, b)| edges.contains(&(a.min(b), a.max(b)))));
            eprintln!("shape patches {planes:?}: {} faces against {full} without symmetry", faces.len());
            assert!(faces.len() < full * 2 && faces.len() * 2 > full, "a mirrored mesh has about as many faces as the whole shape (a cut surface rounds its arcs up)");
        }
    }

    /// GEODE_SDF, GEODE_SYM (axes, e.g. "z" or "xz"), GEODE_LAYOUT_EDGE: Shape patches of the whole file and of its mirrored
    /// half, timed, with their face counts. For measuring what the mode saves; it checks that both close.
    #[test]
    #[ignore]
    fn shape_patches_of_a_file_whole_and_mirrored() {
        let Ok(path) = std::env::var("GEODE_SDF") else { return };
        let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
        let edge: f64 = std::env::var("GEODE_LAYOUT_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.05);
        let planes: Vec<(usize, f64)> = std::env::var("GEODE_SYM").unwrap_or("z".into()).chars().filter_map(|c| "xyz".find(c)).map(|axis| (axis, 0.0)).collect();
        let mut log = |line: &str| eprintln!("{line}");
        let started = std::time::Instant::now();
        let whole = crate::quadfield::shape_patches_file_mirrored(&file, edge, "", true, 2.5, 60, true, &[], &mut log, &|_| {}).unwrap().1.len();
        let whole_time = started.elapsed().as_secs_f64();
        let started = std::time::Instant::now();
        let half = half_file(&file, &planes, Nudge::Inside).unwrap();
        let mirrored = crate::quadfield::shape_patches_file_mirrored(&half, edge, "", true, 2.5, 60, true, &planes, &mut log, &|_| {}).unwrap().1.len();
        eprintln!("SYMTIME whole {whole} faces in {whole_time:.1} s; mirrored {planes:?} {mirrored} faces in {:.1} s", started.elapsed().as_secs_f64());
    }

    #[test]
    fn field_aligned_mirrored_is_closed_and_symmetric() {
        let file = load("boxcyl.sdf");
        let planes = vec![(0usize, 0.0f64), (2, 0.0)];
        let half = half_file(&file, &planes, Nudge::None).unwrap();
        let (mesh, faces) = crate::quadfield::mesh_file_mirrored(&half, 0.1, "", false, true, true, &planes, &|p| p, &mut quiet(), &|_| {}).unwrap();
        let positions: Vec<[f64; 3]> = mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect();
        assert_mirrored(&positions, &faces, &planes, 0);
        let (_, triangles) = polys(&mesh);
        assert_mirrored(&positions, &triangles, &planes, 0);
    }

    /// A Load SDF of a file into Remesh with the given mesher and symmetry, as the mesh the graph makes (None without a GPU).
    fn remesh(file: &str, mesher: crate::graph::Mesher, symmetry: SymmetryParams, triangles: u32) -> Option<crate::surface::RawMesh> {
        use crate::graph::{Graph, NodeKind};
        let gpu = crate::gpu_tests::gpu()?;
        let mut g = Graph::default();
        let path = if std::path::Path::new(file).is_absolute() { file.to_string() } else { format!("{}/tests/shape_quads/{file}", env!("CARGO_MANIFEST_DIR")) };
        let load = g.add(NodeKind::LoadSdf(crate::sdf_node::LoadSdfParams { file: path, fit: false, ..Default::default() }), [0.0; 2]);
        let remesh = g.add(NodeKind::Remesh { triangles, adaptivity: 1.0, mesher, auto_detail: false, symmetry }, [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(Default::default()), [0.0; 2]);
        g.connect(load, remesh, 0);
        g.connect(remesh, out, 0);
        let mut cache = crate::meshgraph::MeshCache::default();
        let mut log = Vec::new();
        let mut note = |s: &str| log.push(s.to_string());
        let started = std::time::Instant::now();
        let mesh = crate::meshgraph::Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: std::env::temp_dir(), seed: 0, progress: Default::default(), log: &mut note, batch_file: None, max_triangles: Some(u32::MAX), tags: Default::default() }
            .preview(&g, None)
            .unwrap_or_else(|e| panic!("{e}
{log:?}"));
        eprintln!("remesh {mesher:?} {:?}: {} triangles in {:.2} s; {}", symmetry.mode, mesh.triangles.len(), started.elapsed().as_secs_f32(), log.iter().filter(|l| l.contains("symmetry")).cloned().collect::<Vec<_>>().join(" / "));
        Some(mesh)
    }

    #[test]
    fn remesh_mirrored_is_closed_and_symmetric_with_every_mesher() {
        use crate::graph::Mesher;
        for mesher in [Mesher::Adaptive, Mesher::SurfaceNets, Mesher::MarchingTets, Mesher::DualContouring, Mesher::DualContouringQuads] {
            let symmetry = SymmetryParams { mode: Symmetry::XZ, offset: [0.0; 3] };
            let Some(mesh) = remesh("boxcyl.sdf", mesher, symmetry, 4000) else { return eprintln!("no GPU adapter: skipped") };
            let (positions, triangles) = polys(&mesh);
            assert_mirrored(&positions, &triangles, &symmetry.planes(), 0);
            assert!(mesh.triangles.len() > 2000 && mesh.triangles.len() < 9000, "{mesher:?}: {} triangles for 4000 asked", mesh.triangles.len());
        }
    }

    #[test]
    fn remesh_without_symmetry_is_what_it_was() {
        let Some(mesh) = remesh("boxcyl.sdf", crate::graph::Mesher::SurfaceNets, SymmetryParams::default(), 4000) else { return eprintln!("no GPU adapter: skipped") };
        assert!(mesh.triangles.len() > 2000);
    }

    const WATER_BASIN: &str = "G:/My Drive/NoiserLibrary/SDFs/WaterBasin.sdf";

    /// Mirror symmetric about the X and Z planes through its centre: both methods that support it, XZ.
    #[test]
    fn water_basin_is_mirrored_by_every_quad_method() {
        let Ok(file) = SdfFile::load(std::path::Path::new(WATER_BASIN)) else { return eprintln!("{WATER_BASIN} is not here: skipped") };
        let planes = vec![(0usize, 0.0f64), (2, 0.0)];
        let edge = 0.12;
        let half = half_file(&file, &planes, Nudge::None).unwrap();
        let (mesh, faces) = crate::quadfield::mesh_file_mirrored(&half, edge, "", false, true, true, &planes, &|p| p, &mut quiet(), &|_| {}).unwrap();
        let positions: Vec<[f64; 3]> = mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect();
        assert_mirrored(&positions, &faces, &planes, 0);
        eprintln!("water basin field-aligned XZ: {} faces", faces.len());
        let half = half_file(&file, &planes, Nudge::Inside).unwrap();
        match crate::quadfield::shape_patches_file_mirrored(&half, edge, "", true, 2.5, 60, false, &planes, &mut quiet(), &|_| {}) {
            Ok((mesh, faces, _)) => {
                let (positions, _) = polys(&mesh);
                assert_mirrored(&positions, &faces, &planes, 0);
                eprintln!("water basin shape patches XZ: {} faces", faces.len());
            }
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn water_basin_remesh_is_mirrored() {
        if !std::path::Path::new(WATER_BASIN).is_file() {
            return eprintln!("{WATER_BASIN} is not here: skipped");
        }
        let symmetry = SymmetryParams { mode: Symmetry::XZ, offset: [0.0; 3] };
        for mesher in [crate::graph::Mesher::Adaptive, crate::graph::Mesher::SurfaceNets, crate::graph::Mesher::DualContouring] {
            // Twice each: the first run of a graph pays for compiling its shader.
            for _ in 0..2 {
                let _ = remesh(WATER_BASIN, mesher, SymmetryParams::default(), 6000);
                let _ = remesh(WATER_BASIN, mesher, symmetry, 6000);
            }
            let Some(mesh) = remesh(WATER_BASIN, mesher, symmetry, 6000) else { return eprintln!("no GPU adapter: skipped") };
            let (positions, triangles) = polys(&mesh);
            assert_mirrored(&positions, &triangles, &symmetry.planes(), 0);
        }
    }

    #[test]
    fn old_graphs_load_with_no_symmetry() {
        use crate::graph::NodeKind;
        let old: NodeKind = serde_json::from_str(r#"{"Remesh":{"triangles":1000,"adaptivity":1.0,"mesher":"Adaptive","auto_detail":false}}"#).unwrap();
        assert!(matches!(old, NodeKind::Remesh { symmetry, .. } if symmetry == SymmetryParams::default() && !symmetry.is_on()));
        let old: NodeKind = serde_json::from_str(r#"{"QuadMesh":{"file":"a.sdf","edge":0.2}}"#).unwrap();
        assert!(matches!(old, NodeKind::QuadMesh(p) if !p.symmetry.is_on()));
    }

    /// The Quad Mesh node in a graph, writing quads: closed (every edge once each way) and symmetric.
    #[test]
    fn quad_mesh_node_with_symmetry_writes_a_closed_symmetric_obj() {
        use crate::graph::{Graph, NodeKind};
        use crate::sdf_quads::{QuadMeshParams, QuadMethod};
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
        for method in [QuadMethod::FieldAligned, QuadMethod::ShapePatches] {
            let dir = std::env::temp_dir().join(format!("geode-symmetry-{method:?}"));
            let _ = std::fs::remove_dir_all(&dir);
            let mut g = Graph::default();
            let file = format!("{}/tests/shape_quads/boxcyl.sdf", env!("CARGO_MANIFEST_DIR"));
            let symmetry = SymmetryParams { mode: Symmetry::XZ, offset: [0.0; 3] };
            let quads = g.add(NodeKind::QuadMesh(QuadMeshParams { file, edge: 0.1, method, symmetry, ..Default::default() }), [0.0; 2]);
            let out = g.add(NodeKind::OutMesh(crate::meshgraph::OutParams { folder: dir.to_string_lossy().into_owned(), name: "mirrored".into(), quads: true, centre: false, ..Default::default() }), [0.0; 2]);
            g.connect(quads, out, 0);
            let mut cache = crate::meshgraph::MeshCache::default();
            let mut log = Vec::new();
            let mut note = |s: &str| log.push(s.to_string());
            let written = crate::meshgraph::Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut note, batch_file: None, max_triangles: None, tags: Default::default() }
                .run(&g)
                .unwrap_or_else(|e| panic!("{e}
{log:?}"));
            let text = std::fs::read_to_string(&written[0]).unwrap();
            let positions: Vec<[f64; 3]> = text.lines().filter_map(|l| l.strip_prefix("v ")).map(|l| { let v: Vec<f64> = l.split_whitespace().map(|n| n.parse().unwrap()).collect(); [v[0], v[1], v[2]] }).collect();
            let faces: Vec<Vec<u32>> = text.lines().filter_map(|l| l.strip_prefix("f ")).map(|l| l.split_whitespace().map(|n| n.split('/').next().unwrap().parse::<u32>().unwrap() - 1).collect()).collect();
            // The file is written to six digits, so the mirror images are checked to that.
            let planes = [(0usize, 0.0f64), (2, 0.0)];
            let (open, many, same_way) = edge_defects(&faces);
            assert_eq!((open, many, same_way), (0, 0, 0), "{method:?}");
            let quads = faces.iter().filter(|f| f.len() == 4).count();
            assert!(quads * 10 > faces.len() * 8, "{method:?}: mostly quads");
            for p in &positions {
                for &(axis, c) in &planes {
                    let mut q = *p;
                    q[axis] = 2.0 * c - q[axis];
                    assert!(positions.iter().any(|r| (0..3).all(|a| (r[a] - q[a]).abs() < 2e-6)), "{method:?}: no mirror image of {p:?}");
                }
            }
            eprintln!("{method:?}: {} quads of {} faces, closed and symmetric", quads, faces.len());
        }
    }

    /// The meshers' grids meet the plane differently at different sizes: closed and symmetric at every one.
    #[test]
    fn remesh_grid_meshers_are_closed_at_every_resolution() {
        use crate::graph::Mesher;
        let symmetry = SymmetryParams { mode: Symmetry::XZ, offset: [0.0; 3] };
        for triangles in [700, 1000, 1500, 2300, 3100, 4700, 6000] {
            // Dual contouring decimates what it meshes (seconds each): its first sizes are the ones that failed without the nudge.
            let meshers: &[Mesher] = if triangles <= 1500 { &[Mesher::SurfaceNets, Mesher::DualContouring, Mesher::MarchingTets, Mesher::DualContouringQuads] } else { &[Mesher::SurfaceNets, Mesher::MarchingTets, Mesher::DualContouringQuads] };
            for &mesher in meshers {
                let Some(mesh) = remesh("boxcyl.sdf", mesher, symmetry, triangles) else { return eprintln!("no GPU adapter: skipped") };
                let (positions, faces) = polys(&mesh);
                assert_mirrored(&positions, &faces, &symmetry.planes(), 0);
            }
        }
    }

    /// A plane that is not at the origin: the shape moved 0.3 along x is mirrored about x = 0.3.
    #[test]
    fn a_plane_away_from_the_origin_is_where_the_mirror_is() {
        use crate::graph::Mesher;
        let symmetry = SymmetryParams { mode: Symmetry::X, offset: [0.3, 0.0, 0.0] };
        let mut shifted = load("boxcyl.sdf");
        shifted.layers[0].position = [0.3, 0.0, 0.0];
        let moved = std::env::temp_dir().join("geode-symmetry-moved.sdf");
        shifted.save(&moved).unwrap();
        for mesher in [Mesher::Adaptive, Mesher::SurfaceNets] {
            let Some(mesh) = remesh(&moved.to_string_lossy(), mesher, symmetry, 3000) else { return eprintln!("no GPU adapter: skipped") };
            let (positions, faces) = polys(&mesh);
            assert_mirrored(&positions, &faces, &symmetry.planes(), 0);
            let lowest = positions.iter().map(|p| p[0]).fold(f64::MAX, f64::min);
            assert!((lowest - (-0.2)).abs() < 0.05, "the box spans x from -0.2 to 0.8, not {lowest}");
        }
        // Quad Mesh: the layer moved 0.3, the plane at 0.3.
        let mut file = load("boxcyl.sdf");
        file.layers[0].position = [0.3, 0.0, 0.0];
        let planes = vec![(0usize, 0.3f64)];
        let half = half_file(&file, &planes, Nudge::Inside).unwrap();
        let (mesh, faces, _) = crate::quadfield::shape_patches_file_mirrored(&half, 0.1, "", true, 2.5, 60, false, &planes, &mut quiet(), &|_| {}).unwrap();
        let (positions, _) = polys(&mesh);
        assert_mirrored(&positions, &faces, &planes, 0);
        let half = half_file(&file, &planes, Nudge::None).unwrap();
        let (mesh, faces) = crate::quadfield::mesh_file_mirrored(&half, 0.1, "", false, true, true, &planes, &|p| p, &mut quiet(), &|_| {}).unwrap();
        let positions: Vec<[f64; 3]> = mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect();
        assert_mirrored(&positions, &faces, &planes, 0);
    }

    /// Y, and all three axes, on a box.
    #[test]
    fn y_and_xyz_on_a_box() {
        use crate::graph::Mesher;
        for mode in [Symmetry::Y, Symmetry::XYZ] {
            let symmetry = SymmetryParams { mode, offset: [0.0; 3] };
            let planes = symmetry.planes();
            for mesher in [Mesher::Adaptive, Mesher::SurfaceNets] {
                let Some(mesh) = remesh("box.sdf", mesher, symmetry, 3000) else { return eprintln!("no GPU adapter: skipped") };
                let (positions, faces) = polys(&mesh);
                assert_mirrored(&positions, &faces, &planes, 0);
            }
            let file = load("box.sdf");
            let half = half_file(&file, &planes, Nudge::Inside).unwrap();
            let (mesh, faces, _) = crate::quadfield::shape_patches_file_mirrored(&half, 0.1, "", true, 2.5, 60, false, &planes, &mut quiet(), &|_| {}).unwrap();
            let (positions, _) = polys(&mesh);
            assert_mirrored(&positions, &faces, &planes, 0);
            let half = half_file(&file, &planes, Nudge::None).unwrap();
            let (mesh, faces) = crate::quadfield::mesh_file_mirrored(&half, 0.1, "", false, true, true, &planes, &|p| p, &mut quiet(), &|_| {}).unwrap();
            let positions: Vec<[f64; 3]> = mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect();
            assert_mirrored(&positions, &faces, &planes, 0);
        }
    }

    /// "Show patches only" with symmetry: the proxy mesh is mirrored with its border lines.
    #[test]
    fn the_patch_layout_is_mirrored_with_its_lines() {
        let file = load("boxcyl.sdf");
        let planes = vec![(0usize, 0.0f64), (2, 0.0)];
        let half = half_file(&file, &planes, Nudge::Inside).unwrap();
        let (mesh, lines) = crate::quadfield::shape_layout_file_mirrored(&half, 0.1, "", true, 2.5, 60, false, &planes, &mut quiet(), &|_| {}).unwrap();
        let (positions, faces) = polys(&mesh);
        // The layout mesh has parted points (where the surface touches itself), so twins on a plane may stay.
        assert_mirrored(&positions, &faces, &planes, usize::MAX);
        assert!(!lines.is_empty() && lines.iter().all(|l| l.len() == 2 && l.iter().all(|&i| (i as usize) < positions.len())));
    }
}
