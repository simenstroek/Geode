//! An SDF Modeler composition as a mesh, so the Mesh graph's Load Mesh node (and everything else that reads meshes)
//! can take a `.sdf` file. The visible layers are sampled on a grid and the surface is extracted with surface nets. The
//! graphs' viewers are Y up like the file, so the mesh keeps the file's axes; the exported OBJ and PLY files are Z up,
//! like the PLY files SDF Modeler exports: file `(x, y, z)` becomes `(x, -z, y)`.

use crate::mesh::Mesh;
use crate::sdf_file::SdfFile;
use crate::sdf_model::layer_fields;
use crate::surface::{RawMesh, surface_nets};
use rayon::prelude::*;
use std::path::Path;

/// Samples along the longest side of the grid the composition is extracted from (a preference).
static RESOLUTION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(160);

pub fn set_resolution(samples: usize) {
    RESOLUTION.store(samples.clamp(32, 400), std::sync::atomic::Ordering::Relaxed);
}

pub fn load(path: &Path) -> Result<Mesh, String> {
    mesh_from_file(&SdfFile::load(path)?, RESOLUTION.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn mesh_from_file(file: &SdfFile, resolution: usize) -> Result<Mesh, String> {
    let raw = raw_mesh_from_file(file, resolution)?;
    let positions = raw.positions.iter().map(|p| [p[0], p[2], -p[1]]).collect();
    Ok(Mesh { positions, triangles: raw.triangles, colors: Vec::new(), uvs: Vec::new() })
}

/// The same mesh with its normals, ready to be written as OBJ or PLY.
pub fn raw_mesh_from_file(file: &SdfFile, resolution: usize) -> Result<RawMesh, String> {
    let fields: Vec<_> = layer_fields(file).into_iter().filter(|field| !field.hidden).collect();
    raw_mesh_from_fields(&fields, resolution, &|| false)
}

/// The same of these layers, hidden or not. Once `give_up` says so the rest is not sampled and the mesh is useless.
pub fn raw_mesh_from_fields(fields: &[crate::sdf_model::LayerField], resolution: usize, give_up: &dyn Fn() -> bool) -> Result<RawMesh, String> {
    raw_mesh_core(fields, resolution, give_up, false, true)
}

/// `raw_mesh_from_fields` for a mesh that is its own mirror image where the field is: the samples lie on the coordinate
/// planes through 0, and every quad is split along a diagonal that a mirror maps to the diagonal of the mirrored quad
/// (the shorter, else the one through the vertex nearest the origin). Phase 2 of docs/quad-filler-plan.md.
pub fn raw_mesh_symmetric(fields: &[crate::sdf_model::LayerField], resolution: usize, give_up: &dyn Fn() -> bool) -> Result<RawMesh, String> {
    let mut mesh = raw_mesh_core(fields, resolution, give_up, true, true)?;
    split_quads_symmetrically(&mut mesh);
    Ok(mesh)
}

/// The proxy samples along the longest side that a Shell wall needs: at least `SHEET_STEPS` across it. Thinner, the mesher
/// tears the sheet and its rims, and its two sides run together.
const SHEET_STEPS: f64 = 3.0;
/// The finest proxy `resolution_for_sheets` asks for.
const MOST_RESOLUTION: usize = 1000;

/// The longest side of the layers' bounds and its padding, as `raw_mesh_core` samples it.
fn padded_longest(fields: &[crate::sdf_model::LayerField]) -> Option<f64> {
    let (lo, hi) = fields.iter().filter_map(|f| f.world_bounds()).reduce(|a, b| ([0, 1, 2].map(|k| a.0[k].min(b.0[k])), [0, 1, 2].map(|k| a.1[k].max(b.1[k]))))?;
    Some((0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(1e-6) * 1.06)
}

/// The thinnest Shell wall the finest proxy (`MOST_RESOLUTION`) still holds, in world units.
pub fn thinnest_meshable_wall(fields: &[crate::sdf_model::LayerField]) -> Option<f64> {
    padded_longest(fields).map(|longest| SHEET_STEPS * longest / MOST_RESOLUTION as f64)
}

/// The samples along the longest side so that the thinnest Shell wall (of a shape or a group) of these layers is at least
/// `SHEET_STEPS` samples thick: `resolution`, or more, up to `MOST_RESOLUTION`. Only Shell walls: thin added shapes
/// (DemoCharacterOutfit01's cuffs) gave a finer proxy that resolved shallow reliefs into more narrow patches and tangles.
pub fn resolution_for_sheets(fields: &[crate::sdf_model::LayerField], resolution: usize) -> usize {
    let thinnest = fields.iter().flat_map(|f| f.shell_walls()).filter(|t| *t > 0.0).fold(f64::INFINITY, f64::min);
    let Some(longest) = padded_longest(fields) else { return resolution };
    let wanted = (SHEET_STEPS * longest / thinnest).ceil();
    if wanted.is_finite() && wanted > resolution as f64 { (wanted as usize).min(MOST_RESOLUTION).max(resolution) } else { resolution }
}

/// The two triangles `surface_nets` emits for each quad ([q0,q1,q2], [q0,q2,q3]) re-cut along the shorter diagonal, a tie
/// (within 0.1%) along the one through the vertex nearest the origin: a rule a mirror about a plane through the origin keeps.
fn split_quads_symmetrically(mesh: &mut RawMesh) {
    let at = |i: u32| mesh.positions[i as usize].map(f64::from);
    let dist = |a: u32, b: u32| {
        let (p, q) = (at(a), at(b));
        ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
    };
    let radius = |a: u32| at(a).iter().map(|x| x * x).sum::<f64>();
    let mut out = Vec::with_capacity(mesh.triangles.len());
    for pair in mesh.triangles.chunks(2) {
        let [a, b] = match pair {
            [a, b] if a[0] == b[0] && a[2] == b[1] => [*a, *b],
            _ => {
                out.extend_from_slice(pair);
                continue;
            }
        };
        let q = [a[0], a[1], a[2], b[2]];
        let (d02, d13) = (dist(q[0], q[2]), dist(q[1], q[3]));
        let second = if (d02 - d13).abs() > 1e-3 * d02.max(d13) {
            d13 < d02
        } else {
            let nearest = (0..4).min_by(|&i, &j| radius(q[i]).total_cmp(&radius(q[j]))).unwrap();
            nearest % 2 == 1
        };
        if second {
            out.extend([[q[1], q[2], q[3]], [q[1], q[3], q[0]]]);
        } else {
            out.extend([a, b]);
        }
    }
    mesh.triangles = out;
}

fn raw_mesh_core(fields: &[crate::sdf_model::LayerField], resolution: usize, give_up: &dyn Fn() -> bool, aligned: bool, band: bool) -> Result<RawMesh, String> {
    let mut bounds: Option<([f64; 3], [f64; 3])> = None;
    for field in fields {
        if let Some((lo, hi)) = field.world_bounds() {
            let (min, max) = bounds.get_or_insert((lo, hi));
            for axis in 0..3 {
                min[axis] = min[axis].min(lo[axis]);
                max[axis] = max[axis].max(hi[axis]);
            }
        }
    }
    let Some((mut lo, mut hi)) = bounds else {
        return Err("this .sdf file has nothing to draw: no visible shapes".into());
    };
    let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(1e-6);
    let pad = longest * 0.03;
    for axis in 0..3 {
        lo[axis] -= pad;
        hi[axis] += pad;
    }
    let step = (longest + 2.0 * pad) / resolution.max(8) as f64;
    if aligned {
        // Samples on the coordinate planes through 0: a field mirrored about one is sampled mirrored.
        for axis in 0..3 {
            lo[axis] = (lo[axis] / step).floor() * step;
        }
    }
    let dims: [usize; 3] = std::array::from_fn(|a| ((hi[a] - lo[a]) / step).ceil() as usize + 1);
    let (nx, ny, nz) = (dims[0], dims[1], dims[2]);
    let sample = |p: [f64; 3]| fields.iter().filter_map(|field| field.distance(p)).fold(f64::INFINITY, f64::min);
    // Narrow band: a coarse grid every COARSE samples first; a coarse cell whose corners all lie on one side, further from
    // the surface than `margin`, holds no fine cell the surface crosses, so its fine samples only need that sign (surface
    // nets reads values only in cells with a sign change). The margin allows a field steeper than a distance by 2x.
    const COARSE: usize = 4;
    let cd: [usize; 3] = std::array::from_fn(|a| (dims[a] - 1) / COARSE + 2);
    let coarse: Vec<f32> = (0..cd[0] * cd[1] * cd[2]).into_par_iter().map(|n| {
        let (i, j, k) = (n % cd[0], n / cd[0] % cd[1], n / (cd[0] * cd[1]));
        sample([lo[0] + (i * COARSE) as f64 * step, lo[1] + (j * COARSE) as f64 * step, lo[2] + (k * COARSE) as f64 * step]) as f32
    }).collect();
    let margin = (2.0 * 3f64.sqrt() * (COARSE + 1) as f64 * step) as f32;
    let far: Vec<f32> = (0..(cd[0] - 1) * (cd[1] - 1) * (cd[2] - 1)).into_par_iter().map(|n| {
        let (i, j, k) = (n % (cd[0] - 1), n / (cd[0] - 1) % (cd[1] - 1), n / ((cd[0] - 1) * (cd[1] - 1)));
        let c: [f32; 8] = std::array::from_fn(|b| coarse[(i + (b & 1)) + (j + (b >> 1 & 1)) * cd[0] + (k + (b >> 2 & 1)) * cd[0] * cd[1]]);
        let same = c.iter().all(|&x| x > 0.0) || c.iter().all(|&x| x < 0.0);
        if band && same && c.iter().all(|x| x.abs() > margin) { margin.copysign(c[0]) } else { 0.0 }
    }).collect();
    let raw = surface_nets(nx, ny, nz, |k| {
        let mut values = vec![0.0f32; nx * ny];
        if give_up() {
            return values;
        }
        values.par_chunks_mut(nx).enumerate().for_each(|(j, row)| {
            for (i, value) in row.iter_mut().enumerate() {
                let known = far[i / COARSE + j / COARSE * (cd[0] - 1) + k / COARSE * (cd[0] - 1) * (cd[1] - 1)];
                *value = if known != 0.0 { known } else { sample([lo[0] + i as f64 * step, lo[1] + j as f64 * step, lo[2] + k as f64 * step]) as f32 };
            }
        });
        values
    });
    let positions = raw
        .positions
        .iter()
        .map(|p| {
            let file = [lo[0] + p[0] as f64 * step, lo[1] + p[1] as f64 * step, lo[2] + p[2] as f64 * step];
            [file[0] as f32, -file[2] as f32, file[1] as f32]
        })
        .collect();
    let normals = raw.normals.iter().map(|n| [n[0], -n[2], n[1]]).collect();
    Ok(RawMesh { positions, normals, triangles: raw.triangles, ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sphere_becomes_a_round_mesh_in_the_files_axes() {
        // A sphere of radius 1 centred at height 2 (file y), in a layer shifted by one unit along x.
        let json = r#"{"version":[0,6,1],"environment":{},
            "assemblies":[{"resolution":5,"shapes":[{"name":"","hidden":false,"type":"shape","position":[0,2,0],"rotation":[0,0,0],
              "scale":[2,2,2],"color":[1,1,1],"mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,
              "mirror_z":false,"mirror_blend":0,"brush":"sphere","bevel":0,"round":0.1,"thickness":1,"cone":0,"star":0,"points":6,
              "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}]}],
            "layers":[{"name":"L","assembly":0,"hidden":false,"position":[1,0,0],"rotation":[0,0,0],"scale":[1,1,1]}]}"#;
        let mesh = mesh_from_file(&SdfFile::from_json(json).unwrap(), 64).unwrap();
        assert!(mesh.triangles.len() > 500);
        for p in &mesh.positions {
            // The centre is file (1, 2, 0).
            let d = ((p[0] - 1.0).powi(2) + (p[1] - 2.0).powi(2) + p[2].powi(2)).sqrt();
            assert!((d - 1.0).abs() < 0.03, "vertex {p:?} is {d} from the centre");
        }
    }

    #[test]
    fn a_sample_file_loads_through_the_mesh_loader() {
        let Ok(home) = std::env::var("USERPROFILE") else { return };
        let path = std::path::Path::new(&home).join("Documents").join("SDF Modeler").join("sdfs").join("robot.sdf");
        if !path.exists() {
            return;
        }
        let mesh = crate::meshformats::load(&path).unwrap();
        assert!(mesh.triangles.len() > 5000 && mesh.positions.len() > 2000, "{} triangles", mesh.triangles.len());
    }

    /// GEODE_SDF (and GEODE_RES): the narrow band gives the same proxy as sampling every point.
    #[test]
    #[ignore = "reads a file named by GEODE_SDF"]
    fn the_narrow_band_changes_nothing() {
        let Ok(path) = std::env::var("GEODE_SDF") else { return };
        let res = std::env::var("GEODE_RES").ok().and_then(|v| v.parse().ok()).unwrap_or(420);
        let fields: Vec<_> = layer_fields(&SdfFile::load(Path::new(&path)).unwrap()).into_iter().filter(|f| !f.hidden).collect();
        for aligned in [true, false] {
            let t = std::time::Instant::now();
            let band = raw_mesh_core(&fields, res, &|| false, aligned, true).unwrap();
            let banded = t.elapsed().as_secs_f32();
            let t = std::time::Instant::now();
            let full = raw_mesh_core(&fields, res, &|| false, aligned, false).unwrap();
            eprintln!("BAND aligned={aligned} band {banded:.2} s, full {:.2} s, {} vertices", t.elapsed().as_secs_f32(), full.positions.len());
            assert_eq!(band.positions, full.positions);
            assert_eq!(band.triangles, full.triangles);
            assert_eq!(band.normals, full.normals);
        }
    }

    /// A shape hollowed to a 0.02 Shell wall, the sphere `scale` across: the same sphere with its Shell and without.
    fn shell_file(shell: bool) -> SdfFile {
        let shape = |mode: &str, brush: &str, scale: f64| format!(r#"{{"name":"","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0,0,0],
            "scale":[{scale},{scale},{scale}],"color":[1,1,1],"mode":"{mode}","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,
            "mirror_z":false,"mirror_blend":0,"brush":"{brush}","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,
            "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}}"#);
        let mut shapes = vec![shape("add", "sphere", 2.0)];
        if shell {
            // Radius 0.0095: a 0.02 wall (2 (0.0095 + SHELL_MIN_HALF)).
            shapes.push(shape("shell", "cube", 1.5).replace(r#""blend_strength":0,"#, r#""blend_strength":0.0095,"#));
        }
        let json = format!(r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{}]}}],
            "layers":[{{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#, shapes.join(","));
        SdfFile::from_json(&json).unwrap()
    }

    /// A seam round a ball meshes as one closed piece, with no wall inside where the seam's shape runs through it.
    #[test]
    fn a_seam_leaves_the_mesh_in_one_closed_piece() {
        for chamfer in [false, true] {
            let mut file = shell_file(true);
            let cutter = &mut file.assemblies[0].shapes[1];
            cutter.scale = [3.0, 0.5, 3.0];
            cutter.rotation = [0.0, 0.0, 0.4];
            for (key, value) in [("mode", serde_json::Value::from("seam")), ("blend", 0.15.into()), ("chamfer", chamfer.into())] {
                cutter.set(key, value);
            }
            let mesh = raw_mesh_core(&layer_fields(&file), 90, &|| false, false, true).unwrap();
            let mut uses = std::collections::HashMap::new();
            let mut piece: Vec<usize> = (0..mesh.positions.len()).collect();
            fn root(piece: &mut [usize], mut i: usize) -> usize {
                while piece[i] != i {
                    piece[i] = piece[piece[i]];
                    i = piece[i];
                }
                i
            }
            for t in &mesh.triangles {
                for k in 0..3 {
                    let (a, b) = (t[k] as usize, t[(k + 1) % 3] as usize);
                    *uses.entry((a.min(b), a.max(b))).or_insert(0) += 1;
                    let (ra, rb) = (root(&mut piece, a), root(&mut piece, b));
                    piece[ra] = rb;
                }
            }
            let count = |n: i32| uses.values().filter(|&&u| u == n).count();
            assert!(uses.values().all(|&n| n % 2 == 0), "chamfer {chamfer}: closed; edges used once {}, 3 times {}, 4 times {} of {}", count(1), count(3), count(4), uses.len());
            let first = root(&mut piece, mesh.triangles[0][0] as usize);
            assert!(mesh.triangles.iter().all(|t| root(&mut piece, t[0] as usize) == first), "chamfer {chamfer}: one piece");
            let nearest = mesh.positions.iter().map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()).fold(f32::MAX, f32::min);
            assert!(nearest > 0.8, "chamfer {chamfer}: nothing inside ({nearest})");
        }
    }

    #[test]
    fn a_thin_shell_wall_gets_a_finer_proxy() {
        let res = |shell| resolution_for_sheets(&layer_fields(&shell_file(shell)), 64);
        assert_eq!(res(false), 64);
        // 3 samples across 0.02 over about 2.1 units.
        assert!((300..=340).contains(&res(true)), "{}", res(true));
    }

    #[test]
    fn a_shell_thinner_than_the_finest_proxy_is_meshed_thicker() {
        let mut fields = layer_fields(&shell_file(true));
        let walls = fields[0].shell_walls();
        assert_eq!(walls.len(), 1);
        assert!((walls[0] - 0.02).abs() < 1e-9, "{walls:?}");
        // About 3 samples of 1000 over 2.1 units: 0.0064, under the 0.02 wall, so nothing changes.
        let least = thinnest_meshable_wall(&fields).unwrap();
        assert!((0.005..0.008).contains(&least), "{least}");
        assert_eq!(fields[0].thicken_shells(least), 0);
        assert_eq!(fields[0].thicken_shells(0.05), 1);
        assert!((fields[0].shell_walls()[0] - 0.05).abs() < 1e-9);
    }

    #[test]
    fn the_narrow_band_gives_the_full_grids_mesh() {
        let fields = layer_fields(&shell_file(true));
        for aligned in [true, false] {
            let band = raw_mesh_core(&fields, 150, &|| false, aligned, true).unwrap();
            let full = raw_mesh_core(&fields, 150, &|| false, aligned, false).unwrap();
            assert!(full.triangles.len() > 1000);
            assert_eq!((band.positions, band.triangles), (full.positions, full.triangles));
        }
    }

    /// GEODE_SDF: prints the proxy resolution `resolution_for_sheets` picks for the file's visible layers.
    #[test]
    #[ignore = "reads a file named by GEODE_SDF"]
    fn sheet_resolution_of_a_file() {
        let Ok(path) = std::env::var("GEODE_SDF") else { return };
        let fields: Vec<_> = layer_fields(&SdfFile::load(Path::new(&path)).unwrap()).into_iter().filter(|f| !f.hidden).collect();
        eprintln!("RES {} {path}", resolution_for_sheets(&fields, 420));
    }

    #[test]
    fn a_file_with_nothing_to_draw_is_an_error() {
        let json = r#"{"version":[0,6,1],"environment":{},"assemblies":[{"resolution":5,"shapes":[]}],
            "layers":[{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}]}"#;
        assert!(mesh_from_file(&SdfFile::from_json(json).unwrap(), 32).is_err());
    }

    #[test]
    fn the_exported_mesh_has_outward_normals_and_can_be_written() {
        let json = r#"{"version":[0,6,1],"environment":{},
            "assemblies":[{"resolution":5,"shapes":[{"name":"","hidden":false,"type":"shape","position":[0,2,0],"rotation":[0,0,0],
              "scale":[2,2,2],"color":[1,1,1],"mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,
              "mirror_z":false,"mirror_blend":0,"brush":"sphere","bevel":0,"round":0.1,"thickness":1,"cone":0,"star":0,"points":6,
              "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}]}],
            "layers":[{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}]}"#;
        let mesh = raw_mesh_from_file(&SdfFile::from_json(json).unwrap(), 48).unwrap();
        assert_eq!(mesh.normals.len(), mesh.positions.len());
        // The centre is file (0, 2, 0), which is (0, 0, 2) Z up; every normal points away from it.
        for (p, n) in mesh.positions.iter().zip(&mesh.normals) {
            let out = [p[0], p[1], p[2] - 2.0];
            let dot = out[0] * n[0] + out[1] * n[1] + out[2] * n[2];
            assert!(dot > 0.8, "normal {n:?} at {p:?} points inwards (dot {dot})");
        }
        let dir = std::env::temp_dir();
        for name in ["geode_export_test.obj", "geode_export_test.ply"] {
            let path = dir.join(name);
            if name.ends_with("obj") { mesh.write_obj(&path).unwrap() } else { mesh.write_ply(&path).unwrap() }
            assert!(std::fs::metadata(&path).unwrap().len() > 1000);
        }
    }
}
