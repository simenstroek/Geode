//! Reference meshes: the bundled human, and OBJ and FBX files. The desktop's `src/meshformats.rs` also reads PLY, STL
//! and glTF, but drags in its mesher and glTF crate.
// shortcut: OBJ and FBX only, add PLY/STL/glTF when someone has a reference in one.

use crate::mesh::{Mesh, V3};
use std::path::Path;

/// The "path" that means the bundled human.
pub const HUMAN: &str = "human";

/// CharacterPreview.fbx, converted by the ignored test `convert_the_human` below.
const HUMAN_BIN: &[u8] = include_bytes!("../assets/human.bin");

pub fn is_mesh_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("obj") || e.eq_ignore_ascii_case("fbx"))
}

pub fn load(path: &Path) -> Result<Mesh, String> {
    if path == Path::new(HUMAN) {
        return unpack(HUMAN_BIN);
    }
    let mut mesh = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("fbx")) {
        load_fbx(path)?
    } else {
        let bytes = std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
        parse_obj(&String::from_utf8_lossy(&bytes))
    };
    let (n, positions) = (mesh.positions.len(), &mesh.positions);
    mesh.triangles.retain(|t| t.iter().all(|&i| (i as usize) < n && positions[i as usize].iter().all(|x| x.is_finite())));
    if mesh.triangles.is_empty() {
        return Err(format!("{} has no triangles", path.display()));
    }
    Ok(mesh)
}

/// Vertices and faces (fanned into triangles); everything else in the file is ignored.
fn parse_obj(text: &str) -> Mesh {
    let mut mesh = Mesh::default();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let v: Vec<f32> = words.take(3).filter_map(|w| w.parse().ok()).collect();
                // A bad line still takes its number, so later faces point where they should.
                mesh.positions.push(if v.len() == 3 { [v[0], v[1], v[2]] } else { [f32::NAN; 3] });
            }
            Some("f") => {
                // `7`, `7/1/2` or `-1` (counted from the last vertex so far).
                let n = mesh.positions.len() as i64;
                let corners: Vec<u32> = words
                    .filter_map(|w| w.split('/').next()?.parse::<i64>().ok())
                    .map(|i| u32::try_from(if i < 0 { n + i } else { i - 1 }).unwrap_or(u32::MAX))
                    .collect();
                for k in 1..corners.len().saturating_sub(1) {
                    mesh.triangles.push([corners[0], corners[k], corners[k + 1]]);
                }
            }
            _ => {}
        }
    }
    mesh
}

/// As the desktop's: every visible mesh node (the first of a level-of-detail group) with its world transform, in the
/// file's own units and axes.
fn load_fbx(path: &Path) -> Result<Mesh, String> {
    let scene = ufbx::load_file(&path.to_string_lossy(), ufbx::LoadOpts::default()).map_err(|e| format!("could not read {}: {e:?}", path.display()))?;
    let mut mesh = Mesh::default();
    let mut corners = Vec::new();
    for node in scene.nodes.iter() {
        let Some(m) = node.mesh.as_ref() else { continue };
        if !node.visible {
            continue;
        }
        if let Some(parent) = node.parent.as_ref().filter(|p| p.attrib_type == ufbx::ElementType::LodGroup)
            && parent.children.iter().position(|c| c.element.element_id == node.element.element_id) != Some(0)
        {
            continue;
        }
        let w = &node.geometry_to_world;
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(m.vertices.iter().map(|v| {
            let p = ufbx::transform_position(w, *v);
            [p.x as f32, p.y as f32, p.z as f32]
        }));
        // A mirroring transform turns the triangles inside out.
        let det = w.m00 * (w.m11 * w.m22 - w.m21 * w.m12) - w.m01 * (w.m10 * w.m22 - w.m20 * w.m12) + w.m02 * (w.m10 * w.m21 - w.m20 * w.m11);
        for face in m.faces.iter() {
            ufbx::triangulate_face_vec(&mut corners, m, *face);
            for t in corners.as_chunks::<3>().0 {
                let mut tri = *t;
                if det < 0.0 {
                    tri.swap(1, 2);
                }
                mesh.triangles.push(tri.map(|c| base + m.vertex_indices[c as usize]));
            }
        }
    }
    Ok(mesh)
}

/// The bundled format, little endian: vertex and triangle counts (u32), the bounds (6 f32), three u16 a vertex (its
/// place in the bounds), three u16 a triangle.
fn unpack(bytes: &[u8]) -> Result<Mesh, String> {
    let bad = || "the bundled mesh is damaged".to_string();
    let word = |at: usize| -> Result<[u8; 4], String> { bytes.get(at..at + 4).and_then(|b| b.try_into().ok()).ok_or_else(bad) };
    let (nv, nt) = (u32::from_le_bytes(word(0)?) as usize, u32::from_le_bytes(word(4)?) as usize);
    let mut bounds = [0.0f32; 6];
    for (i, b) in bounds.iter_mut().enumerate() {
        *b = f32::from_le_bytes(word(8 + 4 * i)?);
    }
    let shorts: Vec<u16> = bytes.get(32..).ok_or_else(bad)?.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    if shorts.len() != 3 * (nv + nt) {
        return Err(bad());
    }
    let (p, t) = shorts.split_at(3 * nv);
    let positions: Vec<V3> = p.chunks_exact(3).map(|p| [0, 1, 2].map(|a| bounds[a] + (bounds[a + 3] - bounds[a]) * f32::from(p[a]) / 65535.0)).collect();
    let triangles: Vec<[u32; 3]> = t.chunks_exact(3).map(|t| [0, 1, 2].map(|k| u32::from(t[k]))).collect();
    if triangles.iter().flatten().any(|&i| i as usize >= nv) {
        return Err(bad());
    }
    Ok(Mesh { positions, triangles })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn pack(mesh: &Mesh) -> Vec<u8> {
        assert!(mesh.positions.len() <= 65536);
        let (lo, hi) = mesh.bounds();
        let mut out = Vec::new();
        out.extend((mesh.positions.len() as u32).to_le_bytes());
        out.extend((mesh.triangles.len() as u32).to_le_bytes());
        out.extend(lo.iter().chain(&hi).flat_map(|x| x.to_le_bytes()));
        out.extend(mesh.positions.iter().flat_map(|p| [0, 1, 2].map(|a| ((p[a] - lo[a]) / (hi[a] - lo[a]).max(1e-12) * 65535.0).round() as u16)).flat_map(u16::to_le_bytes));
        out.extend(mesh.triangles.iter().flatten().flat_map(|&i| (i as u16).to_le_bytes()));
        out
    }

    /// Vertices in the same cell of a grid become one (their average); triangles that collapse or double are dropped.
    fn clustered(mesh: &Mesh, cell: f32) -> Mesh {
        let mut cells: HashMap<[i64; 3], u32> = HashMap::new();
        let mut sums: Vec<([f32; 3], f32)> = Vec::new();
        let remap: Vec<u32> = mesh
            .positions
            .iter()
            .map(|p| {
                let i = *cells.entry(p.map(|x| (x / cell).floor() as i64)).or_insert_with(|| {
                    sums.push(([0.0; 3], 0.0));
                    sums.len() as u32 - 1
                });
                let s = &mut sums[i as usize];
                s.0 = [0, 1, 2].map(|a| s.0[a] + p[a]);
                s.1 += 1.0;
                i
            })
            .collect();
        let mut seen = std::collections::HashSet::new();
        let triangles = mesh
            .triangles
            .iter()
            .map(|t| t.map(|i| remap[i as usize]))
            .filter(|t| {
                let mut key = *t;
                key.sort();
                t[0] != t[1] && t[1] != t[2] && t[0] != t[2] && seen.insert(key)
            })
            .collect();
        Mesh { positions: sums.iter().map(|(s, n)| s.map(|x| x / n)).collect(), triangles }
    }

    /// Writes `assets/human.bin` from the FBX in `GEODE_REF_FBX` (read only), decimated to about `GEODE_REF_TRIS`.
    #[test]
    #[ignore]
    fn convert_the_human() {
        let path = std::env::var("GEODE_REF_FBX").unwrap();
        let mut full = load(Path::new(&path)).unwrap();
        // This one faces -z; a half turn, so it looks at the front view as the models do.
        full.positions.iter_mut().for_each(|p| *p = [-p[0], p[1], -p[2]]);
        let (lo, hi) = full.bounds();
        eprintln!("source: {} vertices, {} triangles, bounds {lo:?} {hi:?}", full.positions.len(), full.triangles.len());
        let budget: usize = std::env::var("GEODE_REF_TRIS").ok().and_then(|s| s.parse().ok()).unwrap_or(20_000);
        let mut mesh = clustered(&full, (hi[1] - lo[1]) * 1e-6);
        let mut cell = (hi[1] - lo[1]) / 1000.0;
        while mesh.triangles.len() > budget {
            mesh = clustered(&full, cell);
            cell *= 1.05;
        }
        let bytes = pack(&mesh);
        eprintln!("written: {} vertices, {} triangles, {} bytes", mesh.positions.len(), mesh.triangles.len(), bytes.len());
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/human.bin"), bytes).unwrap();
    }

    #[test]
    fn the_bundled_human_stands_upright() {
        let m = load(Path::new(HUMAN)).unwrap();
        assert!(m.triangles.len() > 1000);
        let (lo, hi) = m.bounds();
        let size = [0, 1, 2].map(|a| hi[a] - lo[a]);
        assert!(size[1] > size[0] && size[1] > 2.0 * size[2], "y is not up: {size:?}");
        // A packed mesh reads back.
        let back = unpack(&pack(&m)).unwrap();
        assert_eq!(back.triangles, m.triangles);
        assert!(unpack(&HUMAN_BIN[..40]).is_err());
    }

    #[test]
    fn obj_faces_are_fanned_and_bad_ones_dropped() {
        let dir = std::env::temp_dir().join(format!("geode_obj_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("quad.obj");
        std::fs::write(&path, "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nf 1/1 2/1 3/1 4/1\nf -4 -3 -2\nf 1 2 9\n").unwrap();
        let m = load(&path).unwrap();
        assert_eq!(m.triangles, [[0, 1, 2], [0, 2, 3], [0, 1, 2]]);
        std::fs::write(&path, "hello").unwrap();
        assert!(load(&path).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
