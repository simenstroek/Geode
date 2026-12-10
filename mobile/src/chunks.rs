//! Chunked surface nets: space is cut into cubes of `N` cells on one lattice, each meshed on its own from `(N + 2)^3`
//! samples (one sample of padding below, two above), so a chunk can be remeshed alone after an edit and neighbours meet
//! with identical vertices. Phase 1 of docs/android-plan.md.

use crate::sdf_file::SdfFile;
use crate::sdf_model::{LayerField, layer_fields};
use rayon::prelude::*;

/// Cells along a chunk's side.
pub const N: usize = 32;

pub struct Model {
    /// Every layer's field, hidden ones too (the GPU scene skips those itself).
    pub fields: Vec<LayerField>,
    /// The file layer of each field.
    pub layer_of: Vec<usize>,
}

impl Model {
    pub fn load(path: &std::path::Path) -> Result<Model, String> {
        Ok(Model::of(&SdfFile::load(path)?))
    }

    pub fn of(file: &SdfFile) -> Model {
        // `layer_fields` leaves out exactly the layers whose assembly index is out of range.
        let layer_of = file.layers.iter().enumerate().filter(|(_, l)| l.assembly < file.assemblies.len()).map(|(i, _)| i).collect();
        Model { fields: layer_fields(file), layer_of }
    }

    fn visible(&self) -> impl Iterator<Item = &LayerField> {
        self.fields.iter().filter(|f| !f.hidden)
    }

    pub fn distance(&self, p: [f64; 3]) -> f64 {
        self.visible().filter_map(|f| f.distance(p)).fold(f64::INFINITY, f64::min)
    }

    pub fn bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        self.visible().filter_map(|f| f.world_bounds()).reduce(|a, b| ([0, 1, 2].map(|k| a.0[k].min(b.0[k])), [0, 1, 2].map(|k| a.1[k].max(b.1[k]))))
    }

    /// The field (index) and tree path of the node that shapes the surface nearest `p`.
    /// The point of the surface next to `p` (which is near it) and the normal there, from the field's slope over `h`.
    pub fn surface_at(&self, p: [f64; 3], h: f64) -> ([f64; 3], [f64; 3]) {
        let slope = [0, 1, 2].map(|a| {
            let (mut low, mut high) = (p, p);
            low[a] -= h;
            high[a] += h;
            self.distance(high) - self.distance(low)
        });
        let l = slope.iter().map(|x| x * x).sum::<f64>().sqrt();
        let n = if l > 1e-12 { slope.map(|x| x / l) } else { [0.0, 1.0, 0.0] };
        let d = self.distance(p);
        ([0, 1, 2].map(|a| p[a] - n[a] * d), n)
    }

    pub fn owner(&self, p: [f64; 3]) -> Option<(usize, Vec<usize>)> {
        let (index, field) = self.fields.iter().enumerate().filter(|(_, f)| !f.hidden).filter_map(|(i, f)| f.distance(p).map(|d| (i, f, d))).min_by(|a, b| a.2.total_cmp(&b.2)).map(|(i, f, _)| (i, f))?;
        Some((index, field.owner(field.to_assembly(p))?))
    }

    /// One node's own distance at `p`, in file units.
    pub fn node_distance(&self, field: usize, path: &[usize], p: [f64; 3]) -> Option<f64> {
        let f = self.fields.get(field)?;
        f.node_distance(path, f.to_assembly(p)).map(|d| d * f.layer_scale())
    }
}

/// The lattice: sample (i, j, k) is at `lo + (i, j, k) * step`; chunk c owns the cells and edges starting at `c * N ..`.
#[derive(Clone, Copy, Debug)]
pub struct Lattice {
    pub lo: [f64; 3],
    pub step: f64,
    pub chunks: [usize; 3],
    /// Cells along a chunk's side (`N` on the lattice the view keeps; half that on the coarse one used while dragging).
    pub n: usize,
}

impl Lattice {
    /// `resolution` cells along the longest side of the bounds (padded by 3%, as sdf_mesh.rs does).
    pub fn around(lo: [f64; 3], hi: [f64; 3], resolution: usize) -> Lattice {
        let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(1e-6);
        let pad = longest * 0.03;
        let step = (longest + 2.0 * pad) / resolution.max(8) as f64;
        let lo = lo.map(|x| x - pad);
        let chunks = std::array::from_fn(|a| (((hi[a] + pad - lo[a]) / step).ceil() as usize).div_ceil(N).max(1));
        Lattice { lo, step, chunks, n: N }
    }

    /// The same space at half the resolution: cells twice as large and half as many per chunk, so coarse chunk `c` covers
    /// exactly fine chunk `c` with 1/8 of the samples (for dragging, see viewport.rs).
    pub fn coarse(&self) -> Lattice {
        Lattice { step: self.step * 2.0, n: self.n / 2, ..*self }
    }

    /// Samples along a chunk's side: cells -1..n need samples -1..=n.
    pub fn side(&self) -> usize {
        self.n + 2
    }

    pub fn chunk_list(&self) -> Vec<[usize; 3]> {
        let [x, y, z] = self.chunks;
        (0..x * y * z).map(|n| [n % x, n / x % y, n / (x * y)]).collect()
    }

    /// Where sample `s` (chunk-local, 0..side(), sample 0 is lattice index c*n - 1) lies.
    pub fn sample_pos(&self, c: [usize; 3], s: [usize; 3]) -> [f64; 3] {
        std::array::from_fn(|a| self.lo[a] + ((c[a] * self.n + s[a]) as f64 - 1.0) * self.step)
    }

    pub fn center(&self, c: [usize; 3]) -> [f64; 3] {
        std::array::from_fn(|a| self.lo[a] + (c[a] * self.n) as f64 * self.step + 0.5 * self.n as f64 * self.step)
    }

    /// A chunk whose centre value is further than this from the surface holds none of it (for a field up to 2x steeper
    /// than a distance, as sdf_mesh.rs's band allows), padding included.
    /// The distance from a chunk's centre to the corner of its samples (padding included).
    pub fn radius(&self) -> f64 {
        3f64.sqrt() * 0.5 * (self.n + 3) as f64 * self.step
    }

    pub fn empty_beyond(&self) -> f64 {
        2.0 * 3f64.sqrt() * 0.5 * (self.n + 3) as f64 * self.step
    }
}

/// One chunk's mesh, in world units.
#[derive(Default, Clone)]
pub struct ChunkMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// RGBA8 per vertex, filled in after meshing (`Sampler::colors`).
    pub colors: Vec<u32>,
    pub triangles: Vec<[u32; 3]>,
}

pub fn cpu_samples(model: &Model, lattice: &Lattice, c: [usize; 3]) -> Vec<f32> {
    let side = lattice.side();
    (0..side * side * side).map(|n| model.distance(lattice.sample_pos(c, [n % side, n / side % side, n / (side * side)])) as f32).collect()
}

/// The chunks that may hold surface, by the value at their centres.
pub fn cpu_live_chunks(model: &Model, lattice: &Lattice) -> Vec<[usize; 3]> {
    split_live(model, lattice, &lattice.chunk_list()).0
}

/// `list` as (may hold surface, holds none). One point a chunk, so on the CPU: a GPU round trip costs more than the test
/// (about 3 ms of every drag update on the Tab S7 FE, and 200 round trips for a full mesh at 384).
pub fn split_live(model: &Model, lattice: &Lattice, list: &[[usize; 3]]) -> (Vec<[usize; 3]>, Vec<[usize; 3]>) {
    let far = lattice.empty_beyond();
    let live = |c: &[usize; 3]| model.distance(lattice.center(*c)).abs() <= far;
    // A drag's few dozen points take less than waking the thread pool (2 ms on the tablet).
    if list.len() < 2048 {
        list.iter().copied().partition(live)
    } else {
        list.par_iter().copied().partition(live)
    }
}

/// Surface nets over one chunk's samples. A cell vertex sits at the mean of its edge crossings; a quad is emitted for each
/// lattice edge with a sign change whose start sample the chunk owns (local 1..=N on every axis), so chunks share no quad.
pub fn chunk_mesh(samples: &[f32], lattice: &Lattice, c: [usize; 3]) -> ChunkMesh {
    let side = lattice.side();
    let n = lattice.n;
    let cs = side - 1;
    let at = |i: usize, j: usize, k: usize| samples[i + j * side + k * side * side];
    let mut mesh = ChunkMesh::default();
    let mut vertex = vec![u32::MAX; cs * cs * cs];
    const EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
    let corner = |b: usize| [(b & 1) as f32, (b >> 1 & 1) as f32, (b >> 2 & 1) as f32];
    let origin = lattice.sample_pos(c, [0, 0, 0]);
    for k in 0..cs {
        for j in 0..cs {
            for i in 0..cs {
                let v: [f32; 8] = std::array::from_fn(|b| at(i + (b & 1), j + (b >> 1 & 1), k + (b >> 2 & 1)));
                let inside = v.iter().filter(|x| **x < 0.0).count();
                if inside == 0 || inside == 8 {
                    continue;
                }
                let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
                for (a, b) in EDGES {
                    if (v[a] < 0.0) != (v[b] < 0.0) {
                        let t = v[a] / (v[a] - v[b]);
                        let (pa, pb) = (corner(a), corner(b));
                        for d in 0..3 {
                            sum[d] += pa[d] + (pb[d] - pa[d]) * t;
                        }
                        n += 1.0;
                    }
                }
                let local = [i as f32 + sum[0] / n, j as f32 + sum[1] / n, k as f32 + sum[2] / n];
                vertex[i + j * cs + k * cs * cs] = mesh.positions.len() as u32;
                mesh.positions.push(std::array::from_fn(|d| (origin[d] + local[d] as f64 * lattice.step) as f32));
                // The cell's gradient: the mean difference across each axis.
                let g: [f32; 3] = std::array::from_fn(|d| (0..8).map(|b| if b >> d & 1 == 1 { v[b] } else { -v[b] }).sum::<f32>());
                let len = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt().max(1e-12);
                mesh.normals.push(g.map(|x| x / len));
            }
        }
    }
    // Owned edges start at local samples 1..=n; the four cells around an edge along `axis` are the cell below/behind it on
    // the other two axes, all within 0..cs.
    let cell = |i: usize, j: usize, k: usize| vertex[i + j * cs + k * cs * cs];
    for k in 1..=n {
        for j in 1..=n {
            for i in 1..=n {
                let s = at(i, j, k);
                for axis in 0..3 {
                    let e = match axis { 0 => at(i + 1, j, k), 1 => at(i, j + 1, k), _ => at(i, j, k + 1) };
                    if (s < 0.0) == (e < 0.0) {
                        continue;
                    }
                    // The cells sharing the edge, in order around it.
                    let q = match axis {
                        0 => [cell(i, j - 1, k - 1), cell(i, j, k - 1), cell(i, j, k), cell(i, j - 1, k)],
                        1 => [cell(i - 1, j, k - 1), cell(i - 1, j, k), cell(i, j, k), cell(i, j, k - 1)],
                        _ => [cell(i - 1, j - 1, k), cell(i, j - 1, k), cell(i, j, k), cell(i - 1, j, k)],
                    };
                    if q.contains(&u32::MAX) {
                        continue;
                    }
                    // Outward faces: wind one way when the start is inside.
                    let q = if s < 0.0 { q } else { [q[3], q[2], q[1], q[0]] };
                    mesh.triangles.push([q[0], q[1], q[2]]);
                    mesh.triangles.push([q[0], q[2], q[3]]);
                }
            }
        }
    }
    mesh
}

/// Every chunk's mesh as one, with the vertices chunks share along their seams merged (no normals).
pub fn merged<'a>(meshes: impl Iterator<Item = &'a ChunkMesh>) -> ChunkMesh {
    let mut out = ChunkMesh::default();
    let mut index = std::collections::HashMap::new();
    for m in meshes {
        let ids: Vec<u32> = m.positions.iter().enumerate().map(|(i, p)| {
            // The same cell computed by two chunks can differ in the last bits.
            *index.entry(p.map(|x| (x * 1e5).round() as i64)).or_insert_with(|| {
                out.positions.push(*p);
                out.colors.push(m.colors.get(i).copied().unwrap_or(u32::MAX));
                out.positions.len() as u32 - 1
            })
        }).collect();
        out.triangles.extend(m.triangles.iter().map(|t| t.map(|i| ids[i as usize])));
    }
    out
}

/// As OBJ (Y up, the file's axes).
pub fn write_obj(out: &mut impl std::io::Write, m: &ChunkMesh) -> std::io::Result<()> {
    for p in &m.positions {
        writeln!(out, "v {} {} {}", p[0], p[1], p[2])?;
    }
    for t in &m.triangles {
        writeln!(out, "f {} {} {}", t[0] + 1, t[1] + 1, t[2] + 1)?;
    }
    Ok(())
}

/// As binary PLY with a colour per vertex.
fn write_ply(out: &mut impl std::io::Write, m: &ChunkMesh) -> std::io::Result<()> {
    write!(out, "ply\nformat binary_little_endian 1.0\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\n", m.positions.len())?;
    write!(out, "property uchar red\nproperty uchar green\nproperty uchar blue\nelement face {}\nproperty list uchar uint vertex_indices\nend_header\n", m.triangles.len())?;
    for (p, c) in m.positions.iter().zip(&m.colors) {
        for x in p {
            out.write_all(&x.to_le_bytes())?;
        }
        out.write_all(&c.to_le_bytes()[..3])?;
    }
    for t in &m.triangles {
        out.write_all(&[3])?;
        for i in t {
            out.write_all(&i.to_le_bytes())?;
        }
    }
    Ok(())
}

/// Writes `name.obj` or `name.ply` into `dir`, or `name 2`, `name 3` ...: never over a file that is there.
pub fn export(dir: &std::path::Path, name: &str, ply: bool, mesh: &ChunkMesh) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    let ext = if ply { "ply" } else { "obj" };
    let fail = |path: &std::path::Path, e: std::io::Error| format!("cannot export to {}: {e}", path.display());
    std::fs::create_dir_all(dir).map_err(|e| fail(dir, e))?;
    let mut n = 1;
    let (path, file) = loop {
        let path = dir.join(if n == 1 { format!("{name}.{ext}") } else { format!("{name} {n}.{ext}") });
        match std::fs::File::create_new(&path) {
            Ok(file) => break (path, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(fail(&path, e)),
        }
    };
    let mut out = std::io::BufWriter::new(file);
    let written = if ply { write_ply(&mut out, mesh) } else { write_obj(&mut out, mesh) }.and_then(|()| out.flush());
    if let Err(e) = written {
        // The half-written file is ours: it was just created.
        let _ = std::fs::remove_file(&path);
        return Err(fail(&path, e));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sphere's field meshed as many chunks has the same triangles as one chunk over the whole lattice would; here: the
    /// chunked mesh is closed (every edge shared by exactly two triangles, after merging equal positions).
    /// What is written has the mesh's vertices and faces, closed across the chunks' seams, and no file is overwritten.
    #[test]
    fn an_export_holds_the_mesh_and_overwrites_nothing() {
        let model = Model::of(&SdfFile::from_json(crate::viewport::EXAMPLES[1].1).unwrap());
        let (lo, hi) = model.bounds().unwrap();
        let lattice = Lattice::around(lo, hi, 70);
        let chunks: Vec<ChunkMesh> = cpu_live_chunks(&model, &lattice).into_iter().map(|c| chunk_mesh(&cpu_samples(&model, &lattice, c), &lattice, c)).collect();
        let mesh = merged(chunks.iter());
        assert_eq!(mesh.triangles.len(), chunks.iter().map(|m| m.triangles.len()).sum::<usize>());
        assert!(mesh.positions.len() < chunks.iter().map(|m| m.positions.len()).sum::<usize>(), "no seam was merged");
        let dir = std::env::temp_dir().join(format!("geode_export_{}", std::process::id()));
        let first = export(&dir, "Snowman", false, &mesh).unwrap();
        let text = std::fs::read_to_string(&first).unwrap();
        let count = |start| text.lines().filter(|l: &&str| l.starts_with(start)).count();
        assert_eq!((count("v "), count("f ")), (mesh.positions.len(), mesh.triangles.len()));
        let second = export(&dir, "Snowman", false, &mesh).unwrap();
        assert_eq!(second, dir.join("Snowman 2.obj"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), text);
        let ply = std::fs::read(export(&dir, "Snowman", true, &mesh).unwrap()).unwrap();
        let body = ply.windows(11).position(|w| w == b"end_header\n").unwrap() + 11;
        assert_eq!(ply.len() - body, mesh.positions.len() * 15 + mesh.triangles.len() * 13);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn chunked_sphere_is_closed() {
        let lattice = Lattice::around([-1.0; 3], [1.0; 3], 70);
        assert!(lattice.chunks.iter().all(|&c| c >= 2));
        let mut index = std::collections::HashMap::new();
        let mut edges = std::collections::HashMap::<(u32, u32), u32>::new();
        let mut triangles = 0;
        for c in lattice.chunk_list() {
            let side = lattice.side();
            let samples: Vec<f32> = (0..side * side * side).map(|n| {
                let p = lattice.sample_pos(c, [n % side, n / side % side, n / (side * side)]);
                ((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 0.8) as f32
            }).collect();
            let m = chunk_mesh(&samples, &lattice, c);
            let ids: Vec<u32> = m.positions.iter().map(|p| {
                let key = p.map(|x| (x * 1e5).round() as i64);
                let next = index.len() as u32;
                *index.entry(key).or_insert(next)
            }).collect();
            for t in &m.triangles {
                triangles += 1;
                for e in 0..3 {
                    let (a, b) = (ids[t[e] as usize], ids[t[(e + 1) % 3] as usize]);
                    *edges.entry((a.min(b), a.max(b))).or_default() += 1;
                }
            }
        }
        assert!(triangles > 1000);
        assert!(edges.values().all(|&n| n == 2), "open or non-manifold edges");
    }
}
