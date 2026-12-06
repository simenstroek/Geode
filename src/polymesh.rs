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

impl PolyMesh {
    /// Pairs the triangles of `mesh` into quads, best quads first; a triangle without a good partner stays a triangle.
    pub fn from_triangles(mesh: &RawMesh) -> PolyMesh {
        // Every edge, by its two corners (low, high), with the triangles that use it.
        let mut edges: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
        for (t, tri) in mesh.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                edges.entry((a.min(b), a.max(b))).or_default().push(t as u32);
            }
        }
        let mut pairs: Vec<(f32, u32, u32, [u32; 4])> = Vec::new();
        for ((lo, hi), users) in &edges {
            let [t1, t2] = users[..] else { continue };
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
            let score = quad_quality(quad.map(|v| mesh.positions[v as usize]));
            if score > 0.0 {
                pairs.push((score, t1, t2, quad));
            }
        }
        pairs.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
        let mut used = vec![false; mesh.triangles.len()];
        let mut faces = Vec::new();
        for (_, t1, t2, quad) in pairs {
            if !used[t1 as usize] && !used[t2 as usize] {
                used[t1 as usize] = true;
                used[t2 as usize] = true;
                faces.push(quad.to_vec());
            }
        }
        for (t, tri) in mesh.triangles.iter().enumerate() {
            if !used[t] {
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
