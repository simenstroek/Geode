//! The Noise graph tab's mesh export as a mesh graph (Mesh, "Open as mesh graph"): the same displaced field, built from
//! mesh graph nodes, so the export can move to the Mesh graph tab.
//!
//! The Noise graph tab works in a normalized space: the mesh scaled to radius 1 (`norm`), then by the shape size, and reads
//! the noise at that point over the tile size. Back in the mesh file's units that field is
//! `mesh(x) - amount * s / prim * mask * noise(prim * (x - c) / (s * tile))`, with `c` and `s` the mesh's centre and scale:
//! a Noise Graph node with that frequency and amplitude, reading the position minus the centre, times the mask.

use crate::graph::{Graph, MathOp, NodeId, NodeKind};
use crate::meshexport::{Displace, Settings};
use crate::meshgraph::{LoadMeshParams, NoiseGraphParams, OutParams};
use crate::meshmask::{MaskKind, MaskSettings};

/// What the Noise graph tab exports: the mesh, how its distance grid is baked, the displacement and mask, the noise graph
/// (its file, and its text for when it was never saved), and the export settings.
pub struct NoiseTabExport<'a> {
    pub mesh: &'a std::path::Path,
    pub res: u32,
    pub pad: f32,
    pub combine: crate::meshsdf::Combine,
    pub norm: crate::mesh::Normalization,
    pub d: Displace,
    pub mask: &'a MaskSettings,
    pub noise_file: Option<&'a std::path::Path>,
    pub noise_json: String,
    pub settings: &'a Settings,
}

fn math(g: &mut Graph, op: MathOp, a: f32, b: f32, at: [f32; 2]) -> NodeId {
    g.add(NodeKind::Math { op, a, b, c: 0.5 }, at)
}

/// The mesh graph that makes what the export makes.
pub fn mesh_graph(e: &NoiseTabExport) -> Graph {
    let mut g = Graph::default();
    let (s, c) = (e.norm.scale, e.norm.center);
    let mesh = g.add(NodeKind::LoadMesh(LoadMeshParams { path: e.mesh.to_string_lossy().into_owned(), resolution: e.res, padding: e.pad, combine: e.combine, ..Default::default() }), [0.0, 0.0]);

    // The noise, at the position relative to the mesh's centre.
    let world = g.add(NodeKind::position(), [0.0, 220.0]);
    let centre = g.add(NodeKind::Vec3(c), [0.0, 300.0]);
    let local = math(&mut g, MathOp::Subtract, 0.0, 0.0, [200.0, 240.0]);
    g.connect(world, local, 0);
    g.connect(centre, local, 1);
    let noise = g.add(
        NodeKind::NoiseGraph(NoiseGraphParams {
            file: e.noise_file.map_or(String::new(), |p| p.to_string_lossy().into_owned()),
            embedded: e.noise_json.clone(),
            frequency: e.d.prim_size / (s * e.d.tile_size),
            amplitude: e.d.amount * s / e.d.prim_size,
            detached: e.noise_file.is_none(),
            ..Default::default()
        }),
        [400.0, 240.0],
    );
    g.connect(local, noise, 0);

    // The mask: each term remapped, inverted, raised to its power and weighted, then summed.
    let mut sum: Option<NodeId> = None;
    let mut measure = None;
    let mut normal = None;
    for (i, t) in e.mask.terms.iter().take(crate::meshmask::MAX_TERMS).enumerate() {
        let y = 420.0 + 120.0 * i as f32;
        let term = if t.kind == MaskKind::Constant {
            g.add(NodeKind::Float(t.weight), [600.0, y])
        } else {
            let axis = (t.axis as usize).min(2);
            let raw = match t.kind {
                MaskKind::Position => {
                    let split = g.add(NodeKind::Separate, [200.0, y]);
                    g.connect_from(mesh, 2, split, 0);
                    if t.negative {
                        let flip = math(&mut g, MathOp::Subtract, 1.0, 0.0, [300.0, y]);
                        g.connect_from(split, axis, flip, 1);
                        (flip, 0)
                    } else {
                        (split, axis)
                    }
                }
                MaskKind::Normal => {
                    let n = *normal.get_or_insert_with(|| {
                        let n = g.add(NodeKind::Normal { flip: false }, [200.0, 380.0]);
                        g.connect(mesh, n, 0);
                        n
                    });
                    let split = g.add(NodeKind::Separate, [200.0, y]);
                    g.connect(n, split, 0);
                    if t.negative {
                        let flip = math(&mut g, MathOp::Multiply, 0.0, -1.0, [300.0, y]);
                        g.connect_from(split, axis, flip, 0);
                        (flip, 0)
                    } else {
                        (split, axis)
                    }
                }
                MaskKind::VertexColor if t.axis >= 3 => {
                    let weights = g.add(NodeKind::Vec3([0.2126, 0.7152, 0.0722]), [200.0, y + 40.0]);
                    let luma = math(&mut g, MathOp::Dot, 0.0, 0.0, [300.0, y]);
                    g.connect_from(mesh, 3, luma, 0);
                    g.connect(weights, luma, 1);
                    (luma, 0)
                }
                MaskKind::VertexColor => {
                    let split = g.add(NodeKind::Separate, [200.0, y]);
                    g.connect_from(mesh, 3, split, 0);
                    (split, axis)
                }
                // Curvature, occlusion, thickness.
                kind => {
                    let m = *measure.get_or_insert_with(|| {
                        let m = g.add(NodeKind::SurfaceMeasure { unit: 0.0, radius: 0.0 }, [200.0, 400.0]);
                        g.connect(mesh, m, 0);
                        m
                    });
                    (m, match kind {
                        MaskKind::Occlusion => 1,
                        MaskKind::Thickness => 2,
                        _ => 0,
                    })
                }
            };
            let remap = g.add(NodeKind::Remap { vals: [0.0, t.lo, t.hi, 0.0, 1.0], clamp: true }, [400.0, y]);
            g.connect_from(raw.0, raw.1, remap, 0);
            let mut v = remap;
            if t.invert {
                let inv = math(&mut g, MathOp::Subtract, 1.0, 0.0, [480.0, y]);
                g.connect(v, inv, 1);
                v = inv;
            }
            if t.power != 1.0 {
                let pow = math(&mut g, MathOp::Power, 0.0, t.power, [540.0, y]);
                g.connect(v, pow, 0);
                v = pow;
            }
            let weighted = math(&mut g, MathOp::Multiply, 0.0, t.weight, [600.0, y]);
            g.connect(v, weighted, 0);
            weighted
        };
        sum = Some(match sum {
            None => term,
            Some(prev) => {
                let add = math(&mut g, MathOp::Add, 0.0, 0.0, [700.0, y]);
                g.connect(prev, add, 0);
                g.connect(term, add, 1);
                add
            }
        });
    }
    // The Noise Graph node is already minus the displacement (it pushes outward), so the field adds it.
    let displacement = match sum {
        Some(mask) => {
            let times = math(&mut g, MathOp::Multiply, 0.0, 0.0, [800.0, 240.0]);
            g.connect(noise, times, 0);
            g.connect(mask, times, 1);
            times
        }
        None => noise,
    };
    let field = math(&mut g, MathOp::Add, 0.0, 0.0, [900.0, 100.0]);
    g.connect(mesh, field, 0);
    g.connect(displacement, field, 1);

    // The export: a remesh, UVs and maps when it made them, and the files.
    let stem = e.mesh.file_stem().map_or("mesh".into(), |n| n.to_string_lossy().into_owned());
    let triangles = e.settings.remesh.unwrap_or(50_000) as u32;
    let remesh = g.add(NodeKind::Remesh { triangles, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, [1100.0, 100.0]);
    g.connect(field, remesh, 0);
    let format = OutParams { name: format!("{stem}_displaced"), ply: e.settings.format == crate::meshexport::Format::Ply, centre: false, ..Default::default() };
    let mut last = remesh;
    if e.settings.uv.is_some() || e.settings.bake.is_some() {
        let uv = g.add(NodeKind::AutoUv(e.settings.uv.clone().unwrap_or_default()), [1300.0, 100.0]);
        g.connect(remesh, uv, 0);
        last = uv;
    }
    let out = g.add(NodeKind::OutMesh(format), [1500.0, 100.0]);
    g.connect(last, out, 0);
    if let Some(b) = &e.settings.bake {
        let bake = g.add(NodeKind::Bake(b.clone()), [1300.0, 260.0]);
        g.connect(last, bake, 0);
        g.connect(field, bake, 1);
        let names: Vec<String> = b.channels.iter().map(|c| c.name().to_lowercase()).chain(b.custom.iter().cloned()).collect();
        for (k, name) in names.iter().enumerate() {
            let image = g.add(NodeKind::OutImage(OutParams { name: format!("{stem}_{name}"), ..Default::default() }), [1500.0, 260.0 + 80.0 * k as f32]);
            g.connect_from(bake, k, image, 0);
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meshmask::MaskTerm;

    /// The field the converted graph makes, against the Noise graph tab's own evaluator, at points around the mesh.
    /// The largest difference, relative to the mesh's scale; `convert_mask` is what the converted graph is given.
    fn difference(mask: MaskSettings, convert_mask: &MaskSettings, d: Displace) -> Option<f32> {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return None;
        };
        let dir = std::env::temp_dir().join("geode-convert");
        std::fs::create_dir_all(&dir).unwrap();
        // A lumpy, off-centre shape, so the centre, scale and every mask term matter.
        let mut rock = crate::mesh::shapes::icosphere(1.0, 3);
        for p in rock.positions.iter_mut() {
            let k = 1.0 + 0.25 * (3.0 * p[0]).sin() * (2.0 * p[1]).cos();
            *p = [p[0] * k * 30.0 + 50.0, p[1] * k * 20.0 - 10.0, p[2] * k * 25.0 + 5.0];
        }
        let path = dir.join("rock.obj");
        crate::surface::RawMesh { normals: rock.positions.clone(), positions: rock.positions.clone(), triangles: rock.triangles.clone(), ..Default::default() }.write_obj(&path).unwrap();
        let noise = Graph::template("Cracked rock");
        let (mesh, norm) = crate::meshformats::load(&path).unwrap().normalized();
        let (res, pad) = (96, 0.5);
        let sdf = crate::meshsdf::MeshSdf::build_with(&mesh, res, pad, &Default::default(), Default::default());
        let (_tex, view) = sdf.upload(&gpu.device, &gpu.queue);
        let ev = crate::meshexport::MeshEvaluator::new(&gpu.device, &gpu.queue, &noise, 0, view, sdf.origin, sdf.voxel, mesh.bounds(), !mask.terms.is_empty()).unwrap();
        let settings = Settings::default();
        let g = mesh_graph(&NoiseTabExport { mesh: &path, res, pad, combine: Default::default(), norm, d, mask: convert_mask, noise_file: None, noise_json: noise.to_json(), settings: &settings });
        // Points near the surface (where the mask and noise matter), in normalized units and in the file's.
        let normalized: Vec<[f32; 3]> = mesh.positions.iter().step_by(7).flat_map(|p| [0.97, 1.0, 1.04].map(|k| p.map(|c| c * k))).collect();
        let object: Vec<[f32; 3]> = normalized.iter().map(|p| norm.to_object(*p)).collect();
        let preview: Vec<[f32; 3]> = normalized.iter().map(|p| p.map(|c| c * d.prim_size)).collect();
        // The Noise graph tab's field is in its preview space (prim_size per normalized unit): to the file's units, times s / prim.
        let want: Vec<f32> = ev.points(Displace { ..d }, &preview, 1e-3).iter().map(|v| v[0] * norm.scale / d.prim_size).collect();
        let got = crate::meshgraph::mask_tests::field_at(&gpu, &g, &dir, &object);
        let worst = want.iter().zip(&got).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) / norm.scale;
        let reach = want.iter().zip(&object).map(|(a, _)| a.abs()).fold(0.0, f32::max) / norm.scale;
        eprintln!("worst difference {worst} of the mesh's scale (largest value {reach})");
        Some(worst)
    }

    /// Relative to the mesh's size: the two bake their own grids and differentiate over different steps.
    fn compare(mask: MaskSettings, d: Displace, tolerance: f32) {
        if let Some(worst) = difference(mask.clone(), &mask, d) {
            assert!(worst < tolerance, "worst difference {worst} of the mesh's scale");
        }
    }

    #[test]
    fn a_converted_export_without_a_mask_makes_the_same_field() {
        compare(MaskSettings::default(), Displace { amount: 0.1, tile_size: 0.7, prim_size: 1.3, mask: crate::meshmask::PackedMask::NONE }, 0.004);
    }

    #[test]
    fn a_converted_export_with_every_mask_term_makes_the_same_field() {
        let mut terms: Vec<MaskTerm> = MaskKind::ALL.iter().filter(|k| **k != MaskKind::VertexColor).map(|k| MaskTerm::new(*k)).collect();
        terms[1].negative = true; // Position along -Y
        terms[2].invert = true; // Normal, inverted
        terms[3].power = 2.0; // Occlusion squared
        terms[4].weight = -0.5; // Thickness subtracts
        let mask = MaskSettings { terms };
        let d = Displace { amount: 0.15, tile_size: 0.5, prim_size: 1.0, mask: mask.pack() };
        compare(mask.clone(), d, 0.01);
        // The test can tell: the same graph without its mask is off by more than that.
        if let Some(worst) = difference(mask, &MaskSettings::default(), d) {
            assert!(worst > 0.02, "a missing mask went unnoticed ({worst})");
        }
    }
}
