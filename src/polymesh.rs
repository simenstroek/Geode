//! A mesh of polygons (mostly quads): what the quad output of the Mesh graph writes. Triangles of a `RawMesh` are paired
//! into quads where two of them make a well-shaped, flat one; the rest stay triangles.

use crate::surface::RawMesh;
use std::collections::HashMap;
use std::io::Write;

#[derive(Clone, Debug, Default)]
pub struct PolyMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Each face lists its corners counter-clockwise seen from outside, three or more.
    pub faces: Vec<Vec<u32>>,
}

/// How square the quad `a, b, c, d` is, 1 for a square, at most 0 when it is bent, concave or degenerate.
pub(crate) fn quad_quality(p: [[f32; 3]; 4]) -> f32 {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let length = |a: [f32; 3]| dot(a, a).sqrt();
    // The quad's own normal: the sum of the corner normals.
    let corner_normals: Vec<[f32; 3]> = (0..4).map(|i| cross(sub(p[(i + 1) % 4], p[i]), sub(p[(i + 3) % 4], p[i]))).collect();
    let total = [0, 1, 2].map(|a| corner_normals.iter().map(|n| n[a]).sum::<f32>());
    let total_length = length(total);
    if total_length < 1e-20 {
        return 0.0;
    }
    let mut worst = 0.0f32;
    for n in &corner_normals {
        let l = length(*n);
        // A corner turned the wrong way is a concave quad; a corner out of the plane makes it bent.
        if l < 1e-20 || dot(*n, total) <= 0.0 || dot(*n, total) / (l * total_length) < 0.9 {
            return 0.0;
        }
    }
    for i in 0..4 {
        let (u, v) = (sub(p[(i + 1) % 4], p[i]), sub(p[(i + 3) % 4], p[i]));
        let c = dot(u, v) / (length(u) * length(v)).max(1e-20);
        worst = worst.max(c.abs());
    }
    1.0 - worst
}

/// For each triangle, the other half of its quad by `RawMesh::quad_id`: the one other triangle with that id, when the
/// two share an edge.
pub(crate) fn quad_partners(mesh: &RawMesh) -> Vec<Option<u32>> {
    let mut partner = vec![None; mesh.triangles.len()];
    if mesh.quad_id.len() != mesh.triangles.len() {
        return partner;
    }
    let mut members: HashMap<u32, Vec<u32>> = HashMap::new();
    for (t, &q) in mesh.quad_id.iter().enumerate() {
        if q != u32::MAX {
            members.entry(q).or_default().push(t as u32);
        }
    }
    for m in members.values() {
        if let [x, y] = m[..]
            && mesh.triangles[x as usize].iter().filter(|v| mesh.triangles[y as usize].contains(v)).count() == 2
        {
            partner[x as usize] = Some(y);
            partner[y as usize] = Some(x);
        }
    }
    partner
}

/// The pairing before chains (e2c7115) and quad ids: best quads first only. For pictures that compare the pairings.
#[cfg(test)]
pub(crate) fn best_first_only(mesh: &RawMesh) -> PolyMesh {
    let chain = CHAIN_ON.replace(false);
    let poly = PolyMesh::from_triangles(&RawMesh { quad_id: Vec::new(), ..mesh.clone() });
    CHAIN_ON.set(chain);
    poly
}

#[cfg(test)]
thread_local! {
    static CHAIN_ON: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// The longest alternating chain (in pairs changed) a lone triangle is paired again along.
const CHAIN: usize = 12;

impl PolyMesh {
    /// Pairs the triangles of `mesh` into quads. Two triangles with the same `quad_id` that share an edge are that quad,
    /// whatever its shape. The others are paired by a guess: best quads first, then lone triangles along alternating
    /// chains; a triangle without a good partner stays a triangle.
    pub fn from_triangles(mesh: &RawMesh) -> PolyMesh {
        // Every edge, by its two corners (low, high), with the triangles that use it.
        let mut edges: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        for (t, tri) in mesh.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                edges.entry((a.min(b), a.max(b))).or_default().push(t as u32);
            }
        }
        let partner = quad_partners(mesh);
        let mut pairs: Vec<(f32, u32, u32, [u32; 4])> = Vec::new();
        for ((lo, hi), users) in &edges {
            let [t1, t2] = users[..] else { continue };
            // A marked triangle pairs with its own partner only, and that pair goes before any guess.
            let exact = partner[t1 as usize] == Some(t2);
            if !exact && (partner[t1 as usize].is_some() || partner[t2 as usize].is_some()) {
                continue;
            }
            let (first, second) = (mesh.triangles[t1 as usize], mesh.triangles[t2 as usize]);
            // `first` runs a to b along the shared edge and `second` runs b to a, when both wind the same way.
            let Some(k) = (0..3).find(|&k| first[k] == *lo && first[(k + 1) % 3] == *hi || first[k] == *hi && first[(k + 1) % 3] == *lo) else { continue };
            let (a, b, c) = (first[k], first[(k + 1) % 3], first[(k + 2) % 3]);
            let Some(d) = second.iter().copied().find(|v| *v != a && *v != b) else { continue };
            let runs_back = (0..3).any(|j| second[j] == b && second[(j + 1) % 3] == a);
            if !runs_back {
                continue;
            }
            let quad = [a, d, b, c];
            let score = if exact { 2.0 } else { quad_quality(quad.map(|v| mesh.positions[v as usize])) };
            if score > 0.0 {
                pairs.push((score, t1, t2, quad));
            }
        }
        pairs.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
        let count = mesh.triangles.len();
        // The pairs each triangle may be in (index into `pairs`), and the pair it is in.
        let mut options: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (i, &(_, t1, t2, _)) in pairs.iter().enumerate() {
            options[t1 as usize].push(i);
            options[t2 as usize].push(i);
        }
        let mut mate: Vec<Option<usize>> = vec![None; count];
        for (i, &(_, t1, t2, _)) in pairs.iter().enumerate() {
            if mate[t1 as usize].is_none() && mate[t2 as usize].is_none() {
                mate[t1 as usize] = Some(i);
                mate[t2 as usize] = Some(i);
            }
        }
        // Best first leaves triangles alone where a quad took one half of each of two quads (an edge turned): such a
        // triangle is paired again along a short alternating chain (alone, paired, ..., alone), which gives every
        // triangle on it a partner.
        let other = |i: usize, t: usize| if pairs[i].1 as usize == t { pairs[i].2 as usize } else { pairs[i].1 as usize };
        #[cfg(test)]
        let count = if CHAIN_ON.get() { count } else { 0 };
        for start in 0..count {
            if mate[start].is_some() {
                continue;
            }
            // Breadth-first over the triangles reached at the end of a chain, each with how it was reached.
            let mut from: HashMap<usize, (usize, usize)> = HashMap::new();
            let mut frontier = vec![start];
            let mut found = None;
            'search: for _ in 0..CHAIN {
                // A mesh with many triangles that pair with nothing (not from quads) is not searched far.
                if from.len() > 4 * CHAIN * CHAIN {
                    break;
                }
                let mut next = Vec::new();
                for &x in &frontier {
                    for &i in &options[x] {
                        let y = other(i, x);
                        if y == start || from.contains_key(&y) {
                            continue;
                        }
                        match mate[y] {
                            None => {
                                from.insert(y, (x, i));
                                found = Some(y);
                                break 'search;
                            }
                            Some(j) => {
                                let z = other(j, y);
                                if z == start || from.contains_key(&z) {
                                    continue;
                                }
                                from.insert(y, (x, i));
                                from.insert(z, (y, j));
                                next.push(z);
                            }
                        }
                    }
                }
                frontier = next;
            }
            // Along the chain back to the start, every second pair goes in and the others out.
            let Some(mut at) = found else { continue };
            loop {
                let (x, i) = from[&at];
                mate[at] = Some(i);
                mate[x] = Some(i);
                if x == start {
                    break;
                }
                at = from[&x].0;
            }
        }
        let mut faces = Vec::new();
        for (i, &(_, t1, _, quad)) in pairs.iter().enumerate() {
            if mate[t1 as usize] == Some(i) && mate[pairs[i].2 as usize] == Some(i) {
                faces.push(quad.to_vec());
            }
        }
        for (t, tri) in mesh.triangles.iter().enumerate() {
            if mate[t].is_none() {
                faces.push(tri.to_vec());
            }
        }
        PolyMesh { positions: mesh.positions.clone(), normals: mesh.normals.clone(), faces }
    }

    pub fn quad_count(&self) -> usize {
        self.faces.iter().filter(|f| f.len() == 4).count()
    }

    /// Wavefront OBJ with vertex normals.
    pub fn write_obj(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path)?);
        writeln!(w, "# Geode")?;
        for p in &self.positions {
            writeln!(w, "v {} {} {}", p[0], p[1], p[2])?;
        }
        for n in &self.normals {
            writeln!(w, "vn {} {} {}", n[0], n[1], n[2])?;
        }
        for face in &self.faces {
            write!(w, "f")?;
            for v in face {
                write!(w, " {}//{}", v + 1, v + 1)?;
            }
            writeln!(w)?;
        }
        w.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat grid of `n` x `n` quads, each cut into two triangles, one way or the other.
    fn grid(n: u32) -> RawMesh {
        let mut mesh = RawMesh::default();
        for j in 0..=n {
            for i in 0..=n {
                mesh.positions.push([i as f32, j as f32, 0.0]);
                mesh.normals.push([0.0, 0.0, 1.0]);
            }
        }
        for j in 0..n {
            for i in 0..n {
                let at = |a: u32, b: u32| b * (n + 1) + a;
                let (p, q, r, s) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
                if (i + j) % 2 == 0 {
                    mesh.triangles.extend([[p, q, r], [p, r, s]]);
                } else {
                    mesh.triangles.extend([[p, q, s], [q, r, s]]);
                }
            }
        }
        mesh
    }

    /// Points moved about make some quads of halves of two neighbours squarer than the true ones: best first alone then
    /// leaves lone triangles in chains; the alternating chains pair most of them back.
    #[test]
    fn a_jittered_grid_pairs_back_into_quads() {
        let mut mesh = grid(12);
        let mut seed = 12345u32;
        for p in mesh.positions.iter_mut() {
            if p[0] > 0.0 && p[0] < 12.0 && p[1] > 0.0 && p[1] < 12.0 {
                for c in 0..2 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    p[c] += 0.9 * ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5);
                }
            }
        }
        let poly = PolyMesh::from_triangles(&mesh);
        // Best first alone leaves 22 triangles here (133 quads); some of the cut quads are concave and cannot pair.
        let lone = poly.faces.len() - poly.quad_count();
        assert!(lone <= 10, "{lone} triangles");
    }

    /// The same jittered grid with each quad's triangles marked: every quad comes back, also the concave ones.
    #[test]
    fn marked_triangles_pair_exactly() {
        let mut mesh = grid(12);
        let mut seed = 12345u32;
        for p in mesh.positions.iter_mut() {
            if p[0] > 0.0 && p[0] < 12.0 && p[1] > 0.0 && p[1] < 12.0 {
                for c in 0..2 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    p[c] += 0.9 * ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5);
                }
            }
        }
        mesh.quad_id = (0..mesh.triangles.len() as u32).map(|t| t / 2).collect();
        let poly = PolyMesh::from_triangles(&mesh);
        assert_eq!((poly.faces.len(), poly.quad_count()), (144, 144));
        // Each face is the quad its two triangles make.
        for f in &poly.faces {
            let t = mesh.triangles.iter().position(|t| t.iter().all(|v| f.contains(v))).unwrap();
            let q = mesh.quad_id[t];
            assert!(mesh.triangles.iter().zip(&mesh.quad_id).filter(|&(_, &id)| id == q).all(|(t, _)| t.iter().all(|v| f.contains(v))));
        }
        // An unmarked triangle in among them is paired by the guess, with an unmarked neighbour only.
        mesh.quad_id[0] = u32::MAX;
        mesh.quad_id[1] = u32::MAX;
        assert_eq!(PolyMesh::from_triangles(&mesh).quad_count(), 144);
    }

    #[test]
    fn a_grid_cut_into_triangles_pairs_back_into_quads() {
        let poly = PolyMesh::from_triangles(&grid(6));
        assert_eq!(poly.faces.len(), 36);
        assert_eq!(poly.quad_count(), 36);
    }

    #[test]
    fn paired_quads_keep_the_winding_of_their_triangles() {
        let poly = PolyMesh::from_triangles(&grid(3));
        for face in &poly.faces {
            let p: Vec<[f32; 3]> = face.iter().map(|&v| poly.positions[v as usize]).collect();
            let area: f32 = (0..p.len()).map(|i| p[i][0] * p[(i + 1) % p.len()][1] - p[(i + 1) % p.len()][0] * p[i][1]).sum();
            assert!(area > 0.0, "{face:?} runs the wrong way");
        }
    }

    #[test]
    fn a_bent_pair_stays_two_triangles() {
        let mesh = RawMesh { positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.0, 1.0, 0.0]], normals: vec![[0.0, 0.0, 1.0]; 4], triangles: vec![[0, 1, 2], [0, 2, 3]], ..Default::default() };
        assert_eq!(PolyMesh::from_triangles(&mesh).faces.len(), 2);
    }

    #[test]
    fn a_long_thin_pair_is_not_a_good_quad_but_still_pairs_when_flat() {
        let mesh = RawMesh { positions: vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 1.0, 0.0], [0.0, 1.0, 0.0]], normals: vec![[0.0, 0.0, 1.0]; 4], triangles: vec![[0, 1, 2], [0, 2, 3]], ..Default::default() };
        let poly = PolyMesh::from_triangles(&mesh);
        assert_eq!(poly.faces.len(), 1);
    }
}
