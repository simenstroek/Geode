//! Quadric error decimation of a closed triangle mesh (Garland and Heckbert).
//!
//! Every vertex carries the sum of the squared distances to the planes of its triangles; collapsing an edge
//! costs the error of the merged vertex against both ends' planes. Moving along a crease costs nothing and
//! moving across one costs a lot, so flat parts lose their triangles first and edges and corners stay sharp,
//! where an isotropic remesher rounds them. A collapse is refused when it would pinch the surface (the link
//! of the two ends must be the two triangles of the edge), turn a triangle over, or make a needle.

use crate::surface::RawMesh;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

type D3 = [f64; 3];

/// Symmetric 4 x 4 matrix of a sum of squared plane distances: a², ab, ac, ad, b², bc, bd, c², cd, d².
type Quadric = [f64; 10];

/// A collapse is refused when a triangle around it would turn by more than this (the cosine of the angle).
const MIN_TURN_COSINE: f64 = 0.7;
/// A collapse is refused when two neighbouring triangles would end up with normals this close to opposite (the cosine).
const MIN_FOLD_COSINE: f64 = -0.5;
/// A collapse is refused when it makes a triangle thinner than this (1 is equilateral) and thinner than it was.
const MIN_QUALITY: f64 = 0.03;

fn plane_quadric(a: D3, b: D3, c: D3) -> Quadric {
    let n = cross(sub(b, a), sub(c, a));
    let area = 0.5 * dot(n, n).sqrt();
    if area <= 0.0 {
        return [0.0; 10];
    }
    let n = scale(n, 1.0 / (2.0 * area));
    let d = -dot(n, a);
    let w = area;
    [w * n[0] * n[0], w * n[0] * n[1], w * n[0] * n[2], w * n[0] * d, w * n[1] * n[1], w * n[1] * n[2], w * n[1] * d, w * n[2] * n[2], w * n[2] * d, w * d * d]
}

fn add_quadric(a: &Quadric, b: &Quadric) -> Quadric {
    std::array::from_fn(|i| a[i] + b[i])
}

fn error(q: &Quadric, p: D3) -> f64 {
    let (x, y, z) = (p[0], p[1], p[2]);
    (q[0] * x * x + 2.0 * q[1] * x * y + 2.0 * q[2] * x * z + 2.0 * q[3] * x + q[4] * y * y + 2.0 * q[5] * y * z + 2.0 * q[6] * y + q[7] * z * z + 2.0 * q[8] * z + q[9]).max(0.0)
}

/// The point of least error, when the quadric pins all three directions down.
fn optimum(q: &Quadric) -> Option<D3> {
    let m = [[q[0], q[1], q[2]], [q[1], q[4], q[5]], [q[2], q[5], q[7]]];
    let rhs = [-q[3], -q[6], -q[8]];
    let c = [
        [m[1][1] * m[2][2] - m[1][2] * m[2][1], m[0][2] * m[2][1] - m[0][1] * m[2][2], m[0][1] * m[1][2] - m[0][2] * m[1][1]],
        [m[1][2] * m[2][0] - m[1][0] * m[2][2], m[0][0] * m[2][2] - m[0][2] * m[2][0], m[0][2] * m[1][0] - m[0][0] * m[1][2]],
        [m[1][0] * m[2][1] - m[1][1] * m[2][0], m[0][1] * m[2][0] - m[0][0] * m[2][1], m[0][0] * m[1][1] - m[0][1] * m[1][0]],
    ];
    let det = m[0][0] * c[0][0] + m[0][1] * c[1][0] + m[0][2] * c[2][0];
    let trace = m[0][0] + m[1][1] + m[2][2];
    if !(det.abs() > 1e-7 * trace * trace * trace) {
        return None;
    }
    Some(std::array::from_fn(|r| (c[r][0] * rhs[0] + c[r][1] * rhs[1] + c[r][2] * rhs[2]) / det))
}

fn sub(a: D3, b: D3) -> D3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: D3, b: D3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: D3, b: D3) -> D3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn scale(a: D3, s: f64) -> D3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// 1 for an equilateral triangle, towards 0 for a needle or a sliver.
fn quality(a: D3, b: D3, c: D3) -> f64 {
    let n = cross(sub(b, a), sub(c, a));
    let edges = dot(sub(b, a), sub(b, a)) + dot(sub(c, b), sub(c, b)) + dot(sub(a, c), sub(a, c));
    if edges <= 0.0 { 0.0 } else { 2.0 * 3f64.sqrt() * dot(n, n).sqrt() / edges }
}

struct State {
    positions: Vec<D3>,
    normals: Vec<D3>,
    quadrics: Vec<Quadric>,
    triangles: Vec<[u32; 3]>,
    alive_triangle: Vec<bool>,
    around: Vec<Vec<u32>>,
    alive_vertex: Vec<bool>,
    boundary: Vec<bool>,
    version: Vec<u32>,
}

/// One candidate collapse: where the merged vertex goes and what it costs.
struct Collapse {
    at: D3,
    cost: f64,
}

impl State {
    fn neighbours(&self, v: u32) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::with_capacity(8);
        for &t in &self.around[v as usize] {
            for &u in &self.triangles[t as usize] {
                if u != v && !out.contains(&u) {
                    out.push(u);
                }
            }
        }
        out
    }

    /// The triangles that contain both ends, `None` when the edge is not an interior edge of a manifold.
    fn shared(&self, a: u32, b: u32) -> Option<[u32; 2]> {
        let mut found = Vec::with_capacity(2);
        for &t in &self.around[a as usize] {
            if self.triangles[t as usize].contains(&b) {
                found.push(t);
            }
        }
        (found.len() == 2).then(|| [found[0], found[1]])
    }

    /// Whether the vertex is not an interior point of a manifold: it has an edge with other than two triangles, or its
    /// triangles do not make one fan around it.
    fn touches_boundary(&self, v: u32) -> bool {
        if self.neighbours(v).iter().any(|&u| self.shared(v, u).is_none()) {
            return true;
        }
        let fan = &self.around[v as usize];
        let mut reached = vec![false; fan.len()];
        let mut stack = vec![0usize];
        reached[0] = true;
        let mut count = 1;
        while let Some(i) = stack.pop() {
            for j in 0..fan.len() {
                if reached[j] {
                    continue;
                }
                let (ti, tj) = (self.triangles[fan[i] as usize], self.triangles[fan[j] as usize]);
                if ti.iter().any(|&u| u != v && tj.contains(&u)) {
                    reached[j] = true;
                    count += 1;
                    stack.push(j);
                }
            }
        }
        count != fan.len()
    }

    /// The best merged position of the edge and its cost, `None` when the collapse is not allowed.
    fn plan(&self, a: u32, b: u32) -> Option<Collapse> {
        let shared = self.shared(a, b)?;
        // The link condition: the neighbours both ends have are exactly the two apexes of the edge's triangles.
        let (na, nb) = (self.neighbours(a), self.neighbours(b));
        let common = na.iter().filter(|v| nb.contains(v)).count();
        if common != 2 || self.boundary[a as usize] || self.boundary[b as usize] {
            return None;
        }
        let q = add_quadric(&self.quadrics[a as usize], &self.quadrics[b as usize]);
        let (pa, pb) = (self.positions[a as usize], self.positions[b as usize]);
        let middle = scale([pa[0] + pb[0], pa[1] + pb[1], pa[2] + pb[2]], 0.5);
        let length = dot(sub(pa, pb), sub(pa, pb)).sqrt();
        let mut candidates = vec![pa, pb, middle];
        if let Some(best) = optimum(&q) {
            let off = sub(best, middle);
            if dot(off, off).sqrt() < length {
                candidates.push(best);
            }
        }
        let mut best: Option<Collapse> = None;
        for at in candidates {
            let cost = error(&q, at);
            if best.as_ref().is_some_and(|b| b.cost <= cost) {
                continue;
            }
            if self.keeps_triangles_sound(a, b, at, shared) {
                best = Some(Collapse { at, cost });
            }
        }
        best
    }

    /// No triangle around the edge turns over, turns into a needle or folds back onto a neighbour when the ends merge
    /// at `at`.
    fn keeps_triangles_sound(&self, a: u32, b: u32, at: D3, shared: [u32; 2]) -> bool {
        let moved = |v: u32| if v == a || v == b { at } else { self.positions[v as usize] };
        let normal_after = |tri: [u32; 3]| {
            let p = tri.map(moved);
            cross(sub(p[1], p[0]), sub(p[2], p[0]))
        };
        let mut changed: Vec<u32> = Vec::new();
        for end in [a, b] {
            for &t in &self.around[end as usize] {
                if !shared.contains(&t) && !changed.contains(&t) {
                    changed.push(t);
                }
            }
        }
        for &t in &changed {
            let tri = self.triangles[t as usize];
            let n = normal_after(tri);
            let ln = dot(n, n).sqrt();
            for k in 0..3 {
                let (x, y) = (tri[k], tri[(k + 1) % 3]);
                for &u in &self.around[x as usize] {
                    if u == t || shared.contains(&u) || !self.triangles[u as usize].contains(&y) {
                        continue;
                    }
                    let m = normal_after(self.triangles[u as usize]);
                    if dot(n, m) < MIN_FOLD_COSINE * ln * dot(m, m).sqrt() {
                        return false;
                    }
                }
            }
        }
        for end in [a, b] {
            for &t in &self.around[end as usize] {
                if shared.contains(&t) {
                    continue;
                }
                let tri = self.triangles[t as usize];
                let before: [D3; 3] = tri.map(|v| self.positions[v as usize]);
                let after: [D3; 3] = std::array::from_fn(|i| if tri[i] == end { at } else { before[i] });
                let old = cross(sub(before[1], before[0]), sub(before[2], before[0]));
                let new = cross(sub(after[1], after[0]), sub(after[2], after[0]));
                let (lo, ln) = (dot(old, old).sqrt(), dot(new, new).sqrt());
                if ln <= 1e-18 || dot(old, new) < MIN_TURN_COSINE * lo * ln {
                    return false;
                }
                let q_new = quality(after[0], after[1], after[2]);
                if q_new < MIN_QUALITY && q_new < quality(before[0], before[1], before[2]) {
                    return false;
                }
            }
        }
        true
    }

    fn collapse(&mut self, a: u32, b: u32, at: D3) {
        self.positions[a as usize] = at;
        self.quadrics[a as usize] = add_quadric(&self.quadrics[a as usize], &self.quadrics[b as usize]);
        let (na, nb) = (self.normals[a as usize], self.normals[b as usize]);
        let sum = [na[0] + nb[0], na[1] + nb[1], na[2] + nb[2]];
        let l = dot(sum, sum).sqrt();
        self.normals[a as usize] = if l > 1e-12 { scale(sum, 1.0 / l) } else { na };
        let moved: Vec<u32> = std::mem::take(&mut self.around[b as usize]);
        for t in moved {
            let tri = &mut self.triangles[t as usize];
            if tri.contains(&a) {
                self.alive_triangle[t as usize] = false;
                let others: Vec<u32> = tri.iter().copied().filter(|&v| v != a && v != b).collect();
                for v in others {
                    self.around[v as usize].retain(|&x| x != t);
                }
            } else {
                for v in tri.iter_mut() {
                    if *v == b {
                        *v = a;
                    }
                }
                self.around[a as usize].push(t);
            }
        }
        let alive = &self.alive_triangle;
        self.around[a as usize].retain(|&t| alive[t as usize]);
        self.alive_vertex[b as usize] = false;
        self.version[a as usize] += 1;
    }
}

/// Whether an edge of the mesh belongs to more than two triangles.
pub fn has_shared_edges(mesh: &RawMesh) -> bool {
    let mut edges: std::collections::HashMap<(u32, u32), u8> = std::collections::HashMap::with_capacity(mesh.triangles.len() * 3 / 2);
    for tri in &mesh.triangles {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            let n = edges.entry((a.min(b), a.max(b))).or_default();
            *n = n.saturating_add(1);
            if *n > 2 {
                return true;
            }
        }
    }
    false
}

/// `mesh` with its triangle count brought down to `target` (a closed manifold mesh; one with open edges keeps them).
pub fn decimate(mesh: &RawMesh, target: usize) -> RawMesh {
    if mesh.triangles.len() <= target.max(4) || mesh.positions.is_empty() {
        return mesh.clone();
    }
    let count = mesh.positions.len();
    let positions: Vec<D3> = mesh.positions.iter().map(|p| p.map(f64::from)).collect();
    let mut quadrics = vec![[0.0; 10]; count];
    let mut around = vec![Vec::new(); count];
    for (t, tri) in mesh.triangles.iter().enumerate() {
        let q = plane_quadric(positions[tri[0] as usize], positions[tri[1] as usize], positions[tri[2] as usize]);
        for &v in tri {
            quadrics[v as usize] = add_quadric(&quadrics[v as usize], &q);
            around[v as usize].push(t as u32);
        }
    }
    let mut state = State {
        positions,
        normals: mesh.normals.iter().map(|n| n.map(f64::from)).collect(),
        quadrics,
        triangles: mesh.triangles.clone(),
        alive_triangle: vec![true; mesh.triangles.len()],
        around,
        alive_vertex: vec![true; count],
        boundary: vec![false; count],
        version: vec![0; count],
    };
    state.boundary = (0..count as u32).map(|v| state.touches_boundary(v)).collect();
    // Entries are (cost, ends, versions of the ends when it was planned); a stale entry is dropped when it comes up.
    type Entry = Reverse<(u64, u32, u32, u32, u32)>;
    let mut heap: BinaryHeap<Entry> = BinaryHeap::new();
    let push = |state: &State, heap: &mut BinaryHeap<Entry>, a: u32, b: u32| {
        if let Some(c) = state.plan(a, b) {
            heap.push(Reverse((c.cost.to_bits(), a, b, state.version[a as usize], state.version[b as usize])));
        }
    };
    for a in 0..count as u32 {
        for b in state.neighbours(a) {
            if a < b {
                push(&state, &mut heap, a, b);
            }
        }
    }
    let mut alive = mesh.triangles.len();
    while alive > target {
        let Some(Reverse((_, a, b, va, vb))) = heap.pop() else { break };
        if !state.alive_vertex[a as usize] || !state.alive_vertex[b as usize] || state.version[a as usize] != va || state.version[b as usize] != vb {
            continue;
        }
        // The neighbourhood may have changed under an entry whose ends did not: plan again.
        let Some(c) = state.plan(a, b) else { continue };
        state.collapse(a, b, c.at);
        alive -= 2;
        for n in state.neighbours(a) {
            let (lo, hi) = if a < n { (a, n) } else { (n, a) };
            push(&state, &mut heap, lo, hi);
        }
    }
    let mut map = vec![u32::MAX; count];
    let mut out = RawMesh::default();
    for (t, tri) in state.triangles.iter().enumerate() {
        if !state.alive_triangle[t] {
            continue;
        }
        let mapped = tri.map(|v| {
            if map[v as usize] == u32::MAX {
                map[v as usize] = out.positions.len() as u32;
                out.positions.push(state.positions[v as usize].map(|x| x as f32));
                out.normals.push(state.normals[v as usize].map(|x| x as f32));
            }
            map[v as usize]
        });
        out.triangles.push(mapped);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// How many edges have other than two triangles, and how many neighbouring triangles have nearly opposite normals.
    fn defects(mesh: &RawMesh) -> (usize, usize) {
        let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, t) in mesh.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges.entry((a.min(b), a.max(b))).or_default().push(i);
            }
        }
        let normal = |i: usize| {
            let t = mesh.triangles[i];
            let p: [D3; 3] = t.map(|v| mesh.positions[v as usize].map(f64::from));
            let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
            scale(n, 1.0 / dot(n, n).sqrt().max(1e-30))
        };
        let odd = edges.values().filter(|f| f.len() != 2).count();
        let folds = edges.values().filter(|f| f.len() == 2 && dot(normal(f[0]), normal(f[1])) < -0.5).count();
        (odd, folds)
    }

    fn load(path: &str) -> RawMesh {
        let mut mesh = RawMesh::default();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let p: Vec<&str> = line.split_whitespace().collect();
            if line.starts_with("v ") {
                mesh.positions.push([p[1].parse().unwrap(), p[2].parse().unwrap(), p[3].parse().unwrap()]);
                mesh.normals.push([0.0, 1.0, 0.0]);
            } else if line.starts_with("f ") {
                let i = |s: &str| s.split('/').next().unwrap().parse::<u32>().unwrap() - 1;
                mesh.triangles.push([i(p[1]), i(p[2]), i(p[3])]);
            }
        }
        mesh
    }

    /// A cube of side 2 whose faces are each cut into `n` x `n` squares of two triangles, with shared vertices.
    fn subdivided_cube(n: usize) -> RawMesh {
        let mut mesh = RawMesh::default();
        let mut index: HashMap<[i32; 3], u32> = HashMap::new();
        let mut vertex = |mesh: &mut RawMesh, p: [i32; 3]| -> u32 {
            *index.entry(p).or_insert_with(|| {
                mesh.positions.push(p.map(|c| c as f32 / n as f32 - 1.0));
                mesh.normals.push([0.0, 1.0, 0.0]);
                mesh.positions.len() as u32 - 1
            })
        };
        let m = 2 * n as i32;
        for axis in 0..3 {
            for side in [0, m] {
                for i in 0..m {
                    for j in 0..m {
                        let point = |u: i32, v: i32| {
                            let mut p = [0; 3];
                            p[axis] = side;
                            p[(axis + 1) % 3] = u;
                            p[(axis + 2) % 3] = v;
                            p
                        };
                        let corners = [vertex(&mut mesh, point(i, j)), vertex(&mut mesh, point(i + 1, j)), vertex(&mut mesh, point(i + 1, j + 1)), vertex(&mut mesh, point(i, j + 1))];
                        // The faces at the high side look along +axis, the others along -axis.
                        let quad = if side == m { corners } else { [corners[3], corners[2], corners[1], corners[0]] };
                        mesh.triangles.push([quad[0], quad[1], quad[2]]);
                        mesh.triangles.push([quad[0], quad[2], quad[3]]);
                    }
                }
            }
        }
        mesh
    }

    #[test]
    fn a_subdivided_cube_keeps_its_corners_and_stays_closed() {
        let cube = subdivided_cube(6);
        assert_eq!(defects(&cube), (0, 0));
        let out = decimate(&cube, 60);
        assert!(out.triangles.len() <= 60, "{} triangles", out.triangles.len());
        assert_eq!(defects(&out), (0, 0));
        for p in &out.positions {
            let on_surface = p.iter().any(|c| (c.abs() - 1.0).abs() < 1e-4) && p.iter().all(|c| c.abs() < 1.0 + 1e-4);
            assert!(on_surface, "a vertex left the cube: {p:?}");
        }
        for corner in 0..8 {
            let q = [0, 1, 2].map(|a| if corner >> a & 1 == 1 { 1.0f32 } else { -1.0 });
            let nearest = out.positions.iter().map(|p| (0..3).map(|a| (p[a] - q[a]).powi(2)).sum::<f32>().sqrt()).fold(f32::MAX, f32::min);
            assert!(nearest < 1e-3, "corner {q:?} is {nearest} from the nearest vertex");
        }
    }

    #[test]
    fn a_decimated_sphere_hits_the_count_and_stays_a_closed_manifold() {
        let ball = crate::mesh::shapes::icosphere(1.0, 4);
        let mesh = RawMesh { normals: ball.positions.clone(), positions: ball.positions, triangles: ball.triangles, ..Default::default() };
        assert_eq!(defects(&mesh), (0, 0));
        let out = decimate(&mesh, 400);
        assert_eq!(out.triangles.len(), 400);
        assert_eq!(defects(&out), (0, 0));
        let shortest = out.positions.iter().map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()).fold(f32::MAX, f32::min);
        assert!(shortest > 0.93, "a vertex is {shortest} from the centre");
    }

    /// `GEODE_DECIMATE_OBJ=file.obj GEODE_DECIMATE_TO=20000 cargo test --release decimate_a_file -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn decimate_a_file() {
        let Ok(path) = std::env::var("GEODE_DECIMATE_OBJ") else { return eprintln!("set GEODE_DECIMATE_OBJ") };
        let target: usize = std::env::var("GEODE_DECIMATE_TO").ok().and_then(|v| v.parse().ok()).unwrap_or(20000);
        let mesh = load(&path);
        let started = std::time::Instant::now();
        let out = decimate(&mesh, target);
        eprintln!("{} -> {} triangles in {:.2} s; defects before {:?}, after {:?}", mesh.triangles.len(), out.triangles.len(), started.elapsed().as_secs_f32(), defects(&mesh), defects(&out));
        if let Ok(path) = std::env::var("GEODE_DECIMATE_OUT") {
            let _ = out.write_obj(std::path::Path::new(&path));
        }
    }
}
