//! Subdivision of a triangle mesh: the Mesh graph's Subdivide node.
//!
//! Three methods. Midpoint splits every triangle into four at its edges' midpoints and keeps the shape exactly. Smooth
//! is Loop subdivision, which also rounds the surface (and shrinks it a little). Edge length splits only the edges
//! longer than a limit, again and again, so large triangles end up the size of small ones: the surface is not changed
//! and a displacement after it has even detail to work with.

use crate::surface::RawMesh;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

type V3 = [f32; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubdivideMethod {
    /// Four triangles for each, the surface unchanged.
    #[default]
    Midpoint,
    /// Loop subdivision: four for each, the surface rounded.
    Smooth,
    /// Only edges longer than a limit are split, until none is.
    EdgeLength,
}

impl SubdivideMethod {
    pub const ALL: [SubdivideMethod; 3] = [SubdivideMethod::Midpoint, SubdivideMethod::Smooth, SubdivideMethod::EdgeLength];

    pub fn label(self) -> &'static str {
        match self {
            SubdivideMethod::Midpoint => "Midpoint (shape kept)",
            SubdivideMethod::Smooth => "Smooth (Loop)",
            SubdivideMethod::EdgeLength => "Edge length (even triangles)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubdivideParams {
    pub method: SubdivideMethod,
    /// Midpoint and smooth: how many times every triangle is split in four.
    pub levels: u32,
    /// Edge length: the longest edge left, in the mesh's units.
    pub edge_length: f32,
    /// The run stops with an error rather than make more triangles than this.
    pub max_triangles: u32,
}

impl Default for SubdivideParams {
    fn default() -> Self {
        SubdivideParams { method: SubdivideMethod::Midpoint, levels: 1, edge_length: 0.05, max_triangles: 4_000_000 }
    }
}

fn edge_key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

fn length(a: V3, b: V3) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn middle(a: V3, b: V3) -> V3 {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5]
}

fn unit(v: V3) -> V3 {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-20 { [v[0] / l, v[1] / l, v[2] / l] } else { [0.0; 3] }
}

/// `mesh` subdivided as `params` say. The normals are rough: recompute them after.
pub fn subdivide(mesh: &RawMesh, params: &SubdivideParams) -> Result<RawMesh, String> {
    let limit = params.max_triangles.max(1) as usize;
    let too_many = |count: usize| format!("that would make {count} triangles, more than the limit of {limit} (raise the limit, or subdivide less)");
    match params.method {
        SubdivideMethod::Midpoint | SubdivideMethod::Smooth => {
            let mut current = mesh.clone();
            for _ in 0..params.levels.clamp(1, 8) {
                if current.triangles.len() * 4 > limit {
                    return Err(too_many(current.triangles.len() * 4));
                }
                current = if params.method == SubdivideMethod::Smooth { smooth_level(&current) } else { midpoint_level(&current).0 };            }
            Ok(current)
        }
        SubdivideMethod::EdgeLength => {
            if !(params.edge_length > 0.0) {
                return Err("the edge length must be above 0".into());
            }
            let mut current = mesh.clone();
            // Each pass at least halves the edges that are too long, so a few dozen passes reach any limit.
            for _ in 0..40 {
                let Some(next) = split_long_edges(&current, params.edge_length) else { return Ok(current) };
                if next.triangles.len() > limit {
                    return Err(too_many(next.triangles.len()));
                }
                current = next;
            }
            Err("the edge length is too small: the triangles would never get that short".into())
        }
    }
}

/// Every triangle in four, with the new vertices at the edges' midpoints; also the index of the vertex of each edge.
fn midpoint_level(mesh: &RawMesh) -> (RawMesh, HashMap<(u32, u32), u32>) {
    let mut out = RawMesh { positions: mesh.positions.clone(), normals: mesh.normals.clone(), triangles: Vec::with_capacity(mesh.triangles.len() * 4), ..Default::default() };
    let mut mids: HashMap<(u32, u32), u32> = HashMap::with_capacity(mesh.triangles.len() * 3 / 2);
    let mut mid = |out: &mut RawMesh, a: u32, b: u32| -> u32 {
        *mids.entry(edge_key(a, b)).or_insert_with(|| {
            let p = middle(out.positions[a as usize], out.positions[b as usize]);
            let (na, nb) = (out.normals[a as usize], out.normals[b as usize]);
            out.positions.push(p);
            out.normals.push(unit([na[0] + nb[0], na[1] + nb[1], na[2] + nb[2]]));
            out.positions.len() as u32 - 1
        })
    };
    let mut quads = QuadSplit::new(mesh);
    for (t, &[a, b, c]) in mesh.triangles.iter().enumerate() {
        let (ab, bc, ca) = (mid(&mut out, a, b), mid(&mut out, b, c), mid(&mut out, c, a));
        out.triangles.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
        quads.split(t, &mut out.quad_id);
    }
    out.patch_edges = halve_edges(&mesh.patch_edges, &mids);
    (out, mids)
}

/// Maps `RawMesh::quad_id` through a split. A quad (two triangles on its diagonal) whose triangles are each cut in four,
/// corner children and a centre, is four quads, one at each of its corners: the two children at a corner of the
/// diagonal, and the child at the far corner of each triangle with that triangle's centre. Fresh ids are numbered from 0.
struct QuadSplit<'a> {
    mesh: &'a RawMesh,
    partner: Vec<Option<u32>>,
    fresh: HashMap<(u32, u32), u32>,
}

impl<'a> QuadSplit<'a> {
    fn new(mesh: &'a RawMesh) -> Self {
        QuadSplit { mesh, partner: crate::polymesh::quad_partners(mesh), fresh: HashMap::new() }
    }

    /// The id of the quad of old quad `q` at its corner `v` (`u32::MAX` keeps the old quad whole).
    fn id(&mut self, q: u32, v: u32) -> u32 {
        let next = self.fresh.len() as u32;
        *self.fresh.entry((q, v)).or_insert(next)
    }

    /// The ids of the four children of triangle `t` (corner a, b, c, centre, as `midpoint_level` makes them).
    fn split(&mut self, t: usize, ids: &mut Vec<u32>) {
        if self.mesh.quad_id.len() != self.mesh.triangles.len() {
            return;
        }
        let [a, b, c] = self.mesh.triangles[t];
        let Some(p) = self.partner[t] else { return ids.extend([u32::MAX; 4]) };
        let q = self.mesh.quad_id[t];
        let other = self.mesh.triangles[p as usize];
        let far = [a, b, c].into_iter().find(|v| !other.contains(v)).unwrap_or(a);
        ids.extend([self.id(q, a), self.id(q, b), self.id(q, c), self.id(q, far)]);
    }

    /// Triangle `t` left whole: it stays half of its quad when its partner is whole too (`whole` says which are).
    fn keep(&mut self, t: usize, whole: &dyn Fn(usize) -> bool, ids: &mut Vec<u32>) {
        if self.mesh.quad_id.len() != self.mesh.triangles.len() {
            return;
        }
        let id = match self.partner[t] {
            Some(p) if whole(p as usize) => self.id(self.mesh.quad_id[t], u32::MAX),
            _ => u32::MAX,
        };
        ids.push(id);
    }

    /// Triangle `t` cut some other way: its pieces are no quad's.
    fn cut(&mut self, pieces: usize, ids: &mut Vec<u32>) {
        if self.mesh.quad_id.len() == self.mesh.triangles.len() {
            ids.extend(std::iter::repeat_n(u32::MAX, pieces));
        }
    }
}

/// The marked edges after some were split at a new vertex (`splits`): each split one becomes its two halves.
fn halve_edges(marked: &[(u32, u32)], splits: &HashMap<(u32, u32), u32>) -> Vec<(u32, u32)> {
    marked.iter().flat_map(|&(a, b)| match splits.get(&edge_key(a, b)) {
        Some(&m) => vec![edge_key(a, m), edge_key(m, b)],
        None => vec![edge_key(a, b)],
    }).collect()
}

/// Loop subdivision: the midpoint topology with the vertices moved by Loop's rules (boundaries stay curves, vertices
/// where more than two triangles meet on an edge stay where they are).
fn smooth_level(mesh: &RawMesh) -> RawMesh {
    // The vertices opposite each edge, over its triangles.
    let mut opposite: HashMap<(u32, u32), Vec<u32>> = HashMap::with_capacity(mesh.triangles.len() * 3 / 2);
    for &[a, b, c] in &mesh.triangles {
        opposite.entry(edge_key(a, b)).or_default().push(c);
        opposite.entry(edge_key(b, c)).or_default().push(a);
        opposite.entry(edge_key(c, a)).or_default().push(b);
    }
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); mesh.positions.len()];
    for &(a, b) in opposite.keys() {
        around[a as usize].push(b);
        around[b as usize].push(a);
    }
    let at = |v: u32| mesh.positions[v as usize];
    let (mut out, mids) = midpoint_level(mesh);
    for (&(a, b), &index) in &mids {
        let p = match opposite[&(a, b)].as_slice() {
            &[c, d] => std::array::from_fn(|i| 0.375 * (at(a)[i] + at(b)[i]) + 0.125 * (at(c)[i] + at(d)[i])),
            _ => middle(at(a), at(b)),
        };
        out.positions[index as usize] = p;
    }
    for v in 0..mesh.positions.len() as u32 {
        let neighbours = &around[v as usize];
        let count = neighbours.len();
        let edges_of = |n: u32| opposite[&edge_key(v, n)].len();
        if count == 0 || neighbours.iter().any(|&n| edges_of(n) > 2) {
            continue;
        }
        let border: Vec<u32> = neighbours.iter().copied().filter(|&n| edges_of(n) == 1).collect();
        let p = at(v);
        out.positions[v as usize] = match border.len() {
            0 => {
                let beta = if count == 3 { 3.0 / 16.0 } else { 3.0 / (8.0 * count as f32) };
                std::array::from_fn(|i| (1.0 - count as f32 * beta) * p[i] + beta * neighbours.iter().map(|&n| at(n)[i]).sum::<f32>())
            }
            2 => std::array::from_fn(|i| 0.75 * p[i] + 0.125 * (at(border[0])[i] + at(border[1])[i])),
            _ => p,
        };
    }
    out
}

/// `mesh` with every edge longer than `longest` split at its midpoint, the triangles around split edges cut to match;
/// `None` when no edge is too long.
pub(crate) fn split_long_edges(mesh: &RawMesh, longest: f32) -> Option<RawMesh> {
    let mut splits: HashMap<(u32, u32), u32> = HashMap::new();
    let mut out = RawMesh { positions: mesh.positions.clone(), normals: mesh.normals.clone(), triangles: Vec::with_capacity(mesh.triangles.len() + mesh.triangles.len() / 2), ..Default::default() };
    let mut split = |out: &mut RawMesh, a: u32, b: u32| -> Option<u32> {
        let key = edge_key(a, b);
        if let Some(&m) = splits.get(&key) {
            return Some(m);
        }
        if length(out.positions[a as usize], out.positions[b as usize]) <= longest {
            return None;
        }
        let (na, nb) = (out.normals[a as usize], out.normals[b as usize]);
        out.positions.push(middle(out.positions[a as usize], out.positions[b as usize]));
        out.normals.push(unit([na[0] + nb[0], na[1] + nb[1], na[2] + nb[2]]));
        let index = out.positions.len() as u32 - 1;
        splits.insert(key, index);
        Some(index)
    };
    let long = |t: usize| {
        let [a, b, c] = mesh.triangles[t].map(|v| mesh.positions[v as usize]);
        [(a, b), (b, c), (c, a)].iter().filter(|&&(x, y)| length(x, y) > longest).count()
    };
    let mut quads = QuadSplit::new(mesh);
    for (t, &[a, b, c]) in mesh.triangles.iter().enumerate() {
        match long(t) {
            0 => quads.keep(t, &|p| long(p) == 0, &mut out.quad_id),
            3 => quads.split(t, &mut out.quad_id),
            1 => quads.cut(2, &mut out.quad_id),
            _ => quads.cut(3, &mut out.quad_id),
        }
        let (mut v, mut m) = ([a, b, c], [split(&mut out, a, b), split(&mut out, b, c), split(&mut out, c, a)]);
        let cut = m.iter().filter(|x| x.is_some()).count();
        // Turn the triangle until the cut edges come first: one cut edge is ab, two are ab and bc.
        let ready = |m: &[Option<u32>; 3]| match cut {
            1 => m[0].is_some(),
            2 => m[0].is_some() && m[1].is_some(),
            _ => true,
        };
        while !ready(&m) {
            v = [v[1], v[2], v[0]];
            m = [m[1], m[2], m[0]];
        }
        let [a, b, c] = v;
        match cut {
            0 => out.triangles.push([a, b, c]),
            1 => {
                let ab = m[0].unwrap();
                out.triangles.extend([[a, ab, c], [ab, b, c]]);
            }
            2 => {
                let (ab, bc) = (m[0].unwrap(), m[1].unwrap());
                out.triangles.push([ab, b, bc]);
                // The rest is the quad a, ab, bc, c: cut along its shorter diagonal.
                let p = &out.positions;
                if length(p[a as usize], p[bc as usize]) <= length(p[ab as usize], p[c as usize]) {
                    out.triangles.extend([[a, ab, bc], [a, bc, c]]);
                } else {
                    out.triangles.extend([[a, ab, c], [ab, bc, c]]);
                }
            }
            _ => {
                let (ab, bc, ca) = (m[0].unwrap(), m[1].unwrap(), m[2].unwrap());
                out.triangles.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
            }
        }
    }
    out.patch_edges = halve_edges(&mesh.patch_edges, &splits);
    (!splits.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball(level: u32) -> RawMesh {
        let ball = crate::mesh::shapes::icosphere(1.0, level);
        RawMesh { normals: ball.positions.clone(), positions: ball.positions, triangles: ball.triangles, ..Default::default() }
    }

    fn area(mesh: &RawMesh) -> f64 {
        mesh.triangles
            .iter()
            .map(|t| {
                let p = t.map(|v| mesh.positions[v as usize].map(f64::from));
                let (u, w) = ([p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]], [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]]);
                let c = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
                0.5 * (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt()
            })
            .sum()
    }

    /// Every edge has two triangles.
    fn is_closed(mesh: &RawMesh) -> bool {
        let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
        for t in &mesh.triangles {
            for k in 0..3 {
                *edges.entry(edge_key(t[k], t[(k + 1) % 3])).or_default() += 1;
            }
        }
        edges.values().all(|&n| n == 2)
    }

    #[test]
    fn midpoint_makes_four_triangles_for_one_and_keeps_the_surface() {
        let mesh = ball(2);
        let out = subdivide(&mesh, &SubdivideParams::default()).unwrap();
        assert_eq!(out.triangles.len(), mesh.triangles.len() * 4);
        assert!(is_closed(&out));
        assert!((area(&out) - area(&mesh)).abs() < 1e-6, "{} against {}", area(&out), area(&mesh));
        let two = subdivide(&mesh, &SubdivideParams { levels: 2, ..Default::default() }).unwrap();
        assert_eq!(two.triangles.len(), mesh.triangles.len() * 16);
    }

    #[test]
    fn smooth_rounds_the_surface_and_stays_closed() {
        let mesh = ball(1);
        let out = subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::Smooth, levels: 2, ..Default::default() }).unwrap();
        assert_eq!(out.triangles.len(), mesh.triangles.len() * 16);
        assert!(is_closed(&out));
        // Loop shrinks a sphere a little but keeps it round.
        let radii: Vec<f32> = out.positions.iter().map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()).collect();
        let (lo, hi) = radii.iter().fold((f32::MAX, f32::MIN), |(a, b), &r| (a.min(r), b.max(r)));
        assert!(lo > 0.85 && hi < 1.02 && hi - lo < 0.1, "radii {lo} to {hi}");
    }

    #[test]
    fn smooth_keeps_the_border_of_an_open_mesh_a_curve() {
        // A flat square of two triangles has four border vertices: they must not move off the square's edges.
        let mesh = RawMesh { positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]], normals: vec![[0.0, 0.0, 1.0]; 4], triangles: vec![[0, 1, 2], [0, 2, 3]], ..Default::default() };
        let out = subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::Smooth, ..Default::default() }).unwrap();
        assert!(out.positions.iter().all(|p| p[2].abs() < 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&p[0]) && (-1e-6..=1.0 + 1e-6).contains(&p[1])));
    }

    #[test]
    fn edge_length_leaves_no_long_edge_and_changes_nothing_else() {
        let mesh = ball(2);
        let longest = 0.08;
        let before = mesh.triangles.iter().flat_map(|t| (0..3).map(|k| length(mesh.positions[t[k] as usize], mesh.positions[t[(k + 1) % 3] as usize]))).fold(0.0f32, f32::max);
        assert!(before > longest, "the test mesh must have long edges ({before})");
        let out = subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::EdgeLength, edge_length: longest, ..Default::default() }).unwrap();
        let after = out.triangles.iter().flat_map(|t| (0..3).map(|k| length(out.positions[t[k] as usize], out.positions[t[(k + 1) % 3] as usize]))).fold(0.0f32, f32::max);
        assert!(after <= longest + 1e-6, "an edge of {after} is left");
        assert!(is_closed(&out));
        assert!((area(&out) - area(&mesh)).abs() < 1e-6);
    }

    #[test]
    fn edge_length_only_splits_where_it_is_needed() {
        // One long triangle next to small ones: the small ones keep their vertices.
        let mesh = RawMesh { positions: vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 1.0, 0.0], [4.0, 1.0, 0.0]], normals: vec![[0.0, 0.0, 1.0]; 4], triangles: vec![[0, 1, 2], [1, 3, 2]], ..Default::default() };
        let out = subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::EdgeLength, edge_length: 2.5, ..Default::default() }).unwrap();
        assert!(out.triangles.len() > 2 && out.triangles.len() < 12, "{} triangles", out.triangles.len());
        assert!((area(&out) - 4.0).abs() < 1e-6);
    }

    /// Quads on a flat grid with corners at `xs` by `ys`, two triangles each (cut either way), marked by `quad_id`.
    fn quad_grid(xs: &[f32], ys: &[f32]) -> RawMesh {
        let mut mesh = RawMesh::default();
        for &y in ys {
            for &x in xs {
                mesh.positions.push([x, y, 0.0]);
                mesh.normals.push([0.0, 0.0, 1.0]);
            }
        }
        let n = xs.len() as u32;
        for j in 0..ys.len() as u32 - 1 {
            for i in 0..n - 1 {
                let (p, q, r, s) = (j * n + i, j * n + i + 1, (j + 1) * n + i + 1, (j + 1) * n + i);
                let id = mesh.quad_id.len() as u32 / 2;
                mesh.triangles.extend(if (i + j) % 2 == 0 { [[p, q, r], [p, r, s]] } else { [[p, q, s], [q, r, s]] });
                mesh.quad_id.extend([id, id]);
            }
        }
        mesh
    }

    /// The quads of `mesh` by its ids, as (smallest x, smallest y, width, height) of their corners, sorted.
    fn quad_boxes(mesh: &RawMesh) -> Vec<[i32; 4]> {
        let poly = crate::polymesh::PolyMesh::from_triangles(&RawMesh { quad_id: mesh.quad_id.clone(), positions: mesh.positions.clone(), triangles: mesh.triangles.clone(), normals: mesh.normals.clone(), ..Default::default() });
        let mut boxes: Vec<[i32; 4]> = poly.faces.iter().filter(|f| f.len() == 4).map(|f| {
            let p: Vec<[f32; 3]> = f.iter().map(|&v| mesh.positions[v as usize]).collect();
            let (x0, x1) = p.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q[0]), b.max(q[0])));
            let (y0, y1) = p.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q[1]), b.max(q[1])));
            [x0, y0, x1 - x0, y1 - y0].map(|v| (v * 1000.0).round() as i32)
        }).collect();
        boxes.sort_unstable();
        boxes
    }

    #[test]
    fn a_quad_split_at_its_midpoints_is_four_quads() {
        let mesh = quad_grid(&[0.0, 1.0, 2.0], &[0.0, 1.0, 2.0]);
        let out = subdivide(&mesh, &SubdivideParams::default()).unwrap();
        assert_eq!(out.quad_id.len(), out.triangles.len());
        let mut expected: Vec<[i32; 4]> = (0..4).flat_map(|j| (0..4).map(move |i| [500 * i, 500 * j, 500, 500])).collect();
        expected.sort_unstable();
        // Every triangle is half of one of the 16 half-size squares: no quad crosses an old quad's diagonal.
        assert_eq!(quad_boxes(&out), expected);
        assert!(crate::polymesh::quad_partners(&out).iter().all(Option::is_some));
        // Loop subdivision splits the same way: the same ids.
        let smooth = subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::Smooth, ..Default::default() }).unwrap();
        assert_eq!(smooth.quad_id, out.quad_id);
        // Two levels: 64 quarter-size squares.
        let two = subdivide(&mesh, &SubdivideParams { levels: 2, ..Default::default() }).unwrap();
        assert_eq!(quad_boxes(&two).len(), 64);
        assert!(quad_boxes(&two).iter().all(|b| b[2] == 250 && b[3] == 250));
        // A triangle of no quad, and a mesh without ids, give none.
        let mut lone = mesh.clone();
        lone.quad_id[0] = u32::MAX;
        let out = subdivide(&lone, &SubdivideParams::default()).unwrap();
        assert_eq!(out.quad_id[..8], [u32::MAX; 8]);
        assert_eq!(crate::polymesh::quad_partners(&out).iter().filter(|p| p.is_some()).count(), 24, "the three marked quads' 12");
        assert!(subdivide(&ball(1), &SubdivideParams::default()).unwrap().quad_id.is_empty());
    }

    #[test]
    fn edge_length_keeps_whole_quads_and_maps_or_drops_split_ones() {
        // Nothing too long: the ids stay as they are (renumbered).
        let mesh = quad_grid(&[0.0, 1.0, 2.0], &[0.0, 1.0, 2.0]);
        let same = subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::EdgeLength, edge_length: 2.0, ..Default::default() }).unwrap();
        assert_eq!(quad_boxes(&same), quad_boxes(&mesh));
        // Everything too long (diagonals too): every quad split as at its midpoints, twice.
        let all = subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::EdgeLength, edge_length: 0.4, ..Default::default() }).unwrap();
        assert_eq!(quad_boxes(&all).len(), 64);
        assert!(quad_boxes(&all).iter().all(|b| b[2] == 250 && b[3] == 250));
        // A wide column: its quads are cut on two edges of each triangle and lose their ids; the unit quads keep theirs.
        let wide = quad_grid(&[0.0, 1.0, 3.0], &[0.0, 1.0, 2.0]);
        let out = subdivide(&wide, &SubdivideParams { method: SubdivideMethod::EdgeLength, edge_length: 1.5, ..Default::default() }).unwrap();
        assert!(out.triangles.len() > wide.triangles.len());
        assert_eq!(quad_boxes(&out).iter().filter(|b| b[0] == 0).cloned().collect::<Vec<_>>(), vec![[0, 0, 1000, 1000], [0, 1000, 1000, 1000]]);
        let partners = crate::polymesh::quad_partners(&out).iter().filter(|p| p.is_some()).count();
        assert_eq!(partners, 4, "only the two unit quads are marked");
    }

    #[test]
    fn limits_and_bad_settings_are_errors() {
        let mesh = ball(2);
        assert!(subdivide(&mesh, &SubdivideParams { levels: 3, max_triangles: 1000, ..Default::default() }).is_err());
        assert!(subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::EdgeLength, edge_length: 0.0, ..Default::default() }).is_err());
        assert!(subdivide(&mesh, &SubdivideParams { method: SubdivideMethod::EdgeLength, edge_length: 0.001, max_triangles: 5000, ..Default::default() }).is_err());
    }
}
