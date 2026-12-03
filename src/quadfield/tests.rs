use super::*;
use crate::polymesh::PolyMesh;

/// An `nu` x `nv` sheet of `at(u, v)`, with normals `normal(u, v)`; `wrap` closes it along u.
fn sheet(nu: usize, nv: usize, wrap: bool, at: impl Fn(f64, f64) -> (V3, V3)) -> (Vec<V3>, Vec<V3>, Vec<[u32; 3]>) {
    let columns = if wrap { nu } else { nu + 1 };
    let (mut v, mut n, mut triangles) = (Vec::new(), Vec::new(), Vec::new());
    for j in 0..=nv {
        for i in 0..columns {
            let (p, normal) = at(i as f64 / nu as f64, j as f64 / nv as f64);
            v.push(p);
            n.push(normal);
        }
    }
    for j in 0..nv {
        for i in 0..nu {
            let id = |a: usize, b: usize| (b * columns + a % columns) as u32;
            let (p, q, r, s) = (id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1));
            triangles.extend([[p, q, r], [p, r, s]]);
        }
    }
    (v, n, triangles)
}

fn plane() -> (Vec<V3>, Vec<V3>, Vec<[u32; 3]>) {
    sheet(40, 40, false, |u, v| ([u * 4.0, v * 4.0, 0.0], [0.0, 0.0, 1.0]))
}

/// The quarter-turn index of every triangle that has one (a singularity of the orientation field).
fn singularities(level: &Level, triangles: &[[u32; 3]]) -> Vec<i32> {
    triangles
        .iter()
        .filter_map(|t| {
            let turns: i32 = (0..3)
                .map(|k| {
                    let (i, j) = (t[k] as usize, t[(k + 1) % 3] as usize);
                    let (a, b) = compat_orientation_index(level.q[i], level.n[i], level.q[j], level.n[j]);
                    a as i32 - b as i32
                })
                .sum();
            let index = (turns + 1).rem_euclid(4) - 1;
            (index != 0).then_some(index)
        })
        .collect()
}

#[test]
fn the_field_of_a_plane_has_no_singularity() {
    let (v, n, triangles) = plane();
    let mut h = Hierarchy::new(v, n, &triangles);
    h.solve_orientation(&|_| {});
    assert_eq!(singularities(&h.levels[0], &triangles), Vec::<i32>::new());
}

#[test]
fn the_field_of_a_cylinder_has_few_singularities() {
    let (v, n, triangles) = sheet(96, 60, true, |u, v| {
        let (s, c) = (u * std::f64::consts::TAU).sin_cos();
        ([c, v * 4.0, -s], [c, 0.0, -s])
    });
    let mut h = Hierarchy::new(v, n, &triangles);
    h.solve_orientation(&|_| {});
    let found = singularities(&h.levels[0], &triangles);
    assert!(found.len() <= 4, "{found:?}");
}

fn ball(p: V3) -> Option<f64> {
    Some(len(p) - 1.0)
}

fn block(p: V3) -> Option<f64> {
    let q = [p[0].abs() - 1.0, p[1].abs() - 0.8, p[2].abs() - 0.6];
    Some(len(q.map(|x| x.max(0.0))) + q[0].max(q[1]).max(q[2]).min(0.0))
}

#[test]
fn the_field_of_a_sphere_turns_eight_quarters() {
    let cell = 0.07;
    let size = (2.4 / cell) as usize + 2;
    let raw = surface_nets(size, size, size, |k| {
        (0..size * size).map(|i| ball([(i % size) as f64, (i / size) as f64, k as f64].map(|x| x * cell - 1.2)).unwrap() as f32).collect()
    });
    let v: Vec<V3> = raw.positions.iter().map(|p| p.map(|x| x as f64 * cell - 1.2)).collect();
    let n = v.iter().map(|&p| unit(p)).collect();
    let mut h = Hierarchy::new(v, n, &raw.triangles);
    h.solve_orientation(&|_| {});
    let found = singularities(&h.levels[0], &raw.triangles);
    assert_eq!(found.iter().sum::<i32>().abs(), 8, "{found:?}");
    assert!(found.len() <= 16, "{found:?}");
}

#[test]
fn a_constrained_plane_follows_its_constraint_on_every_level() {
    let (v, n, triangles) = plane();
    let mut h = Hierarchy::new(v, n, &triangles);
    let along = unit([1.0, 0.5, 0.0]);
    h.levels[0].cq.fill(along);
    h.levels[0].cqw.fill(1.0);
    h.propagate_constraints();
    assert!(h.levels.iter().all(|l| l.cqw.iter().all(|&w| w > 0.99)));
    h.solve_orientation(&|_| {});
    for &q in &h.levels[0].q {
        let c = dot(q, along).abs().max(dot(q, cross([0.0, 0.0, 1.0], along)).abs());
        assert!(c > 1.0_f64.to_radians().cos(), "{q:?}");
    }
}

/// Open, non-manifold and doubly-run edges.
fn edge_defects(faces: &[Vec<u32>]) -> (usize, usize, usize) {
    let mut edges: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    for f in faces {
        for k in 0..f.len() {
            let (a, b) = (f[k], f[(k + 1) % f.len()]);
            let e = edges.entry((a.min(b), a.max(b))).or_default();
            if a < b { e.0 += 1 } else { e.1 += 1 }
        }
    }
    let open = edges.values().filter(|e| e.0 + e.1 == 1).count();
    let many = edges.values().filter(|e| e.0 + e.1 > 2).count();
    let twice = edges.values().filter(|e| e.0 > 1 || e.1 > 1).count();
    (open, many, twice)
}

fn mean_edge(positions: &[V3], faces: &[Vec<u32>]) -> f64 {
    let edges: HashSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
    edges.iter().map(|&(a, b)| len(sub(positions[a as usize], positions[b as usize]))).sum::<f64>() / edges.len().max(1) as f64
}

fn check_closed(distance: &(dyn Fn(V3) -> Option<f64> + Sync), pure: bool) {
    let edge = 0.15;
    let mesh = mesh_distance(distance, ([-1.0; 3], [1.0; 3]), edge, pure, &|_| None, &mut |_| {}, &|_| {}).unwrap();
    assert_eq!(edge_defects(&mesh.faces), (0, 0, 0), "pure {pure}");
    // And what ships: triangles, paired back into quads.
    let mut shipped = Polygons { positions: mesh.positions.clone(), faces: mesh.faces.clone() };
    let mut raw = RawMesh::default();
    triangulate(&mut shipped, &mut raw);
    raw.positions = shipped.positions.iter().map(|p| p.map(|x| x as f32)).collect();
    raw.normals = vec![[0.0, 0.0, 1.0]; raw.positions.len()];
    assert_eq!(edge_defects(&PolyMesh::from_triangles(&raw).faces), (0, 0, 0), "shipped, pure {pure}");
    let mean = mean_edge(&mesh.positions, &mesh.faces);
    assert!((mean / edge - 1.0).abs() < 0.2, "mean edge {mean} for {edge}, pure {pure}");
    let quads = mesh.faces.iter().filter(|f| f.len() == 4).count();
    assert!(quads * 10 >= mesh.faces.len() * 9, "{quads} quads of {}", mesh.faces.len());
    assert!(!pure || quads == mesh.faces.len());
    // The same input gives the same mesh.
    let again = mesh_distance(distance, ([-1.0; 3], [1.0; 3]), edge, pure, &|_| None, &mut |_| {}, &|_| {}).unwrap();
    assert!(mesh.faces == again.faces && mesh.positions == again.positions);
}

#[test]
fn a_sphere_and_a_box_become_closed_quad_meshes() {
    for pure in [false, true] {
        check_closed(&ball, pure);
        check_closed(&block, pure);
    }
}

#[test]
fn a_walk_through_a_vertex_twice_splits() {
    let mut loops = Vec::new();
    simple_loops(&[0, 1, 2, 3, 1, 4, 5, 4], &mut loops);
    assert_eq!(loops, vec![vec![1, 2, 3], vec![0, 1, 4]]);
}

/// A flat-shaded picture with the edges drawn, seen a little from the side and above (file axes, y up).
fn picture(mesh: &PolyMesh, path: &str) {
    const SIZE: u32 = 1400;
    let turn = |p: [f32; 3]| {
        let (s, c) = 0.45f32.sin_cos();
        let (x, z) = (c * p[0] + s * p[2], -s * p[0] + c * p[2]);
        let (s, c) = 0.35f32.sin_cos();
        [x, c * p[1] - s * z, s * p[1] + c * z]
    };
    let p: Vec<[f32; 3]> = mesh.positions.iter().map(|&p| turn(p)).collect();
    let low = [0, 1].map(|a| p.iter().map(|p| p[a]).fold(f32::MAX, f32::min));
    let high = [0, 1].map(|a| p.iter().map(|p| p[a]).fold(f32::MIN, f32::max));
    let zoom = (SIZE - 40) as f32 / (high[0] - low[0]).max(high[1] - low[1]);
    let screen = |v: u32| {
        let q = p[v as usize];
        [SIZE as f32 / 2.0 + (q[0] - (low[0] + high[0]) / 2.0) * zoom, SIZE as f32 / 2.0 - (q[1] - (low[1] + high[1]) / 2.0) * zoom]
    };
    let mut order: Vec<(f32, usize)> = mesh.faces.iter().enumerate().map(|(i, f)| (f.iter().map(|&v| p[v as usize][2]).sum::<f32>() / f.len() as f32, i)).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut image = image::RgbImage::from_pixel(SIZE, SIZE, image::Rgb([40, 40, 45]));
    for (_, i) in order {
        let corners: Vec<[f32; 2]> = mesh.faces[i].iter().map(|&v| screen(v)).collect();
        let n = corners.len();
        let area: f32 = (0..n).map(|k| corners[k][0] * corners[(k + 1) % n][1] - corners[(k + 1) % n][0] * corners[k][1]).sum();
        // The screen's y runs down: a face turned to the viewer has a negative area here.
        if area >= 0.0 {
            continue;
        }
        let shade = (130.0 + 110.0 * (-area / 2.0 / (zoom * zoom) / face_area(&p, &mesh.faces[i]).max(1e-12)).min(1.0)) as u8;
        let colour = if n == 4 { image::Rgb([shade, shade, shade]) } else { image::Rgb([shade, shade / 2, 40]) };
        let bound = |a: usize, f: fn(f32, f32) -> f32, start: f32| corners.iter().map(|c| c[a]).fold(start, f).clamp(0.0, (SIZE - 1) as f32) as u32;
        for y in bound(1, f32::min, f32::MAX)..=bound(1, f32::max, f32::MIN) {
            for x in bound(0, f32::min, f32::MAX)..=bound(0, f32::max, f32::MIN) {
                let inside = (0..n).filter(|&k| {
                    let (a, b) = (corners[k], corners[(k + 1) % n]);
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    (a[1] > py) != (b[1] > py) && px < a[0] + (py - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
                });
                if inside.count() % 2 == 1 {
                    image.put_pixel(x, y, colour);
                }
            }
        }
        for k in 0..n {
            let (a, b) = (corners[k], corners[(k + 1) % n]);
            let steps = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil().max(1.0) as u32;
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let (x, y) = ((a[0] + t * (b[0] - a[0])) as u32, (a[1] + t * (b[1] - a[1])) as u32);
                if x < SIZE && y < SIZE {
                    image.put_pixel(x, y, image::Rgb([10, 10, 10]));
                }
            }
        }
    }
    image.save(path).unwrap();
}

fn face_area(p: &[[f32; 3]], face: &[u32]) -> f32 {
    let at = |v: u32| p[v as usize].map(|x| x as f64);
    (1..face.len() - 1).map(|k| len(cross(sub(at(face[k]), at(face[0])), sub(at(face[k + 1]), at(face[0])))) / 2.0).sum::<f64>() as f32
}

/// NOISER_SDF, NOISER_QUAD_EDGE, NOISER_QUAD_PURE=1, NOISER_QUAD_GUIDED=0, NOISER_QUAD_OUT (OBJ), NOISER_QUAD_PNG. Measures what the OutMesh
/// node would write.
#[test]
#[ignore = "reads a file named by NOISER_SDF"]
fn field_spike_a_file() {
    let Ok(path) = std::env::var("NOISER_SDF") else { return };
    let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
    let edge: f64 = std::env::var("NOISER_QUAD_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.15);
    let pure = std::env::var("NOISER_QUAD_PURE").is_ok_and(|v| v == "1");
    let guided = std::env::var("NOISER_QUAD_GUIDED").is_ok_and(|v| v == "1");
    let t0 = std::time::Instant::now();
    let raw = match mesh_file(&file, edge, "", pure, guided, &|p| p, &mut |line| eprintln!("{line}"), &|_| {}) {
        Ok(raw) => raw,
        Err(error) => panic!("{path}: {error}"),
    };
    let seconds = t0.elapsed().as_secs_f32();
    let poly = PolyMesh::from_triangles(&raw);
    let positions: Vec<V3> = poly.positions.iter().map(|p| p.map(|x| x as f64)).collect();
    let (open, many, twice) = edge_defects(&poly.faces);
    let mut valence: HashMap<u32, usize> = HashMap::new();
    for (a, b) in poly.faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect::<HashSet<_>>() {
        *valence.entry(a).or_default() += 1;
        *valence.entry(b).or_default() += 1;
    }
    let irregular = valence.values().filter(|&&v| v != 4).count();
    let fields: Vec<_> = crate::sdf_model::layer_fields(&file).into_iter().filter(|f| !f.hidden).collect();
    let off = |p: V3| fields.iter().filter_map(|f| f.distance(p)).fold(f64::INFINITY, f64::min).abs() / edge;
    let summary = |values: Vec<f64>| (values.iter().copied().fold(0.0, f64::max), values.iter().sum::<f64>() / values.len().max(1) as f64);
    let at_vertices = summary(valence.keys().map(|&v| off(positions[v as usize])).collect());
    let at_middles = summary(poly.faces.iter().map(|f| off(mul(f.iter().fold([0.0; 3], |s, &v| add(s, positions[v as usize])), 1.0 / f.len() as f64))).collect());
    eprintln!(
        "{path} edge {edge} pure {pure}: faces {}, quads {:.1}%, vertices {}, irregular {irregular} ({:.1}%), open {open}, non-manifold {many}, inconsistent {twice}",
        poly.faces.len(),
        100.0 * poly.quad_count() as f64 / poly.faces.len() as f64,
        valence.len(),
        100.0 * irregular as f64 / valence.len() as f64,
    );
    let union = |p: V3| Some(fields.iter().filter_map(|f| f.distance(p)).fold(f64::INFINITY, f64::min));
    let turned = poly
        .faces
        .iter()
        .filter(|f| {
            let at = |k: usize| positions[f[k % f.len()] as usize];
            let normal = (0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))));
            let middle = mul((0..f.len()).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / f.len() as f64);
            dot(normal, gradient(&union, middle, edge * 1e-3)) < 0.0
        })
        .count();
    eprintln!("  faces turned in {turned}");
    // Squashed faces: a corner within 0.2 edge of a side it is not on, or less than 0.2 edge squared of area.
    let squashed = poly.faces.iter().filter(|f| {
        let corners: Vec<V3> = f.iter().map(|&v| positions[v as usize]).collect();
        let (height, area) = shape(&corners);
        height < 0.2 * edge || area < 0.2 * edge * edge
    });
    eprintln!("  collapsed {}", squashed.count());
    let (angle, coverage, curves) = alignment(&Guides::new(&file, ""), &union, &positions, &poly.faces, edge);
    eprintln!("  guided {guided}: alignment {angle:.2} degrees (random 22.5) over {coverage:.0}% of edges; on intersection curves {curves:.2}");
    eprintln!(
        "  |sdf| in edges: vertices max {:.3} mean {:.4}, face middles max {:.3} mean {:.4}; mean edge {:.4} ({:.2} of asked); {seconds:.1} s",
        at_vertices.0, at_vertices.1, at_middles.0, at_middles.1, mean_edge(&positions, &poly.faces), mean_edge(&positions, &poly.faces) / edge
    );
    if let Ok(out) = std::env::var("NOISER_QUAD_OUT") {
        poly.write_obj(std::path::Path::new(&out)).unwrap();
    }
    if let Ok(out) = std::env::var("NOISER_QUAD_PNG") {
        picture(&poly, &out);
    }
}

/// NOISER_SDF, NOISER_QUAD_PNG: the orientation field of the file as small crosses, its singular triangles in orange.
#[test]
#[ignore = "reads a file named by NOISER_SDF"]
fn field_picture_of_a_file() {
    let (Ok(path), Ok(out)) = (std::env::var("NOISER_SDF"), std::env::var("NOISER_QUAD_PNG")) else { return };
    let raw = crate::sdf_mesh::raw_mesh_from_file(&SdfFile::load(std::path::Path::new(&path)).unwrap(), 200).unwrap();
    // Back from Z up to the file's axes.
    let back = |p: [f32; 3]| [p[0] as f64, p[2] as f64, -p[1] as f64];
    let v: Vec<V3> = raw.positions.iter().map(|&p| back(p)).collect();
    let n: Vec<V3> = raw.normals.iter().map(|&p| unit(back(p))).collect();
    let mut h = Hierarchy::new(v, n, &raw.triangles);
    h.solve_orientation(&|_| {});
    let level = &h.levels[0];
    let size = mean_edge(&level.v, &raw.triangles.iter().map(|t| t.to_vec()).collect::<Vec<_>>());
    let mut mesh = PolyMesh::default();
    let mut face = |corners: &[V3]| {
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(corners.iter().map(|p| p.map(|x| x as f32)));
        mesh.faces.push((base..mesh.positions.len() as u32).collect());
    };
    for i in (0..level.v.len()).step_by(9) {
        let (p, q, t) = (add(level.v[i], mul(level.n[i], size * 0.2)), level.q[i], cross(level.n[i], level.q[i]));
        for (a, b) in [(q, t), (t, mul(q, -1.0))] {
            let (a, b) = (mul(a, size * 1.3), mul(b, size * 0.12));
            face(&[sub(sub(p, a), b), sub(add(p, a), b), add(add(p, a), b), add(sub(p, a), b)]);
        }
    }
    let mut singular = 0;
    for t in &raw.triangles {
        if !singularities(level, std::slice::from_ref(t)).is_empty() {
            singular += 1;
            let c = mul(t.iter().fold([0.0; 3], |s, &i| add(s, level.v[i as usize])), 1.0 / 3.0);
            face(&t.map(|i| add(c, mul(sub(level.v[i as usize], c), 5.0))));
        }
    }
    eprintln!("{path}: {} dense vertices, {singular} singular triangles", level.v.len());
    picture(&mesh, &out);
}

#[test]
fn a_doublet_becomes_one_face() {
    let mut faces = vec![vec![0, 1, 2, 3], vec![0, 3, 2, 4]];
    remove_doublets(&mut faces);
    assert_eq!(faces.len(), 1);
    assert_eq!(faces[0].len(), 4);
}

/// The mean angle (weighted by the guide's strength, modulo 90 degrees) between the edges and the guide at their
/// middles, the share of edges that have a guide of strength 0.5 or more, and the mean angle on intersection curves.
fn alignment(guides: &Guides, distance: &dyn Fn(V3) -> Option<f64>, positions: &[V3], faces: &[Vec<u32>], edge: f64) -> (f64, f64, f64) {
    let (mut curve_sum, mut curve_total) = (0.0, 0.0);
    let edges: std::collections::BTreeSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
    let (mut sum, mut total, mut covered) = (0.0, 0.0, 0usize);
    for &(a, b) in &edges {
        let (a, b) = (positions[a as usize], positions[b as usize]);
        let middle = mul(add(a, b), 0.5);
        let Some(guide) = guides.at(middle, edge).filter(|g| g.strength >= 0.5) else { continue };
        let n = unit(gradient(distance, middle, edge * 1e-3));
        let (along, g) = (unit(tangent(sub(b, a), n)), unit(tangent(guide.direction, n)));
        let angle = dot(along, g).abs().min(1.0).acos().to_degrees();
        sum += guide.strength * angle.min(90.0 - angle);
        total += guide.strength;
        if guide.curve {
            curve_sum += angle.min(90.0 - angle);
            curve_total += 1.0;
        }
        covered += 1;
    }
    (sum / total.max(1e-12), 100.0 * covered as f64 / edges.len().max(1) as f64, curve_sum / f64::max(curve_total, 1.0))
}

#[test]
fn the_guide_of_a_turned_box_follows_its_axes_through_a_turned_layer() {
    // A box turned 0.3 about z in a layer turned 0.4 about z, moved and scaled by 2: its axes are at 0.7 rad.
    let json = r#"{"version":[0,6,1],"environment":{},
        "assemblies":[{"resolution":5,"shapes":[{"name":"","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0,0,0.3],
          "scale":[2,1,1],"color":[1,1,1],"mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,
          "mirror_z":false,"mirror_blend":0,"brush":"cube","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,
          "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}]}],
        "layers":[{"name":"L","assembly":0,"hidden":false,"position":[3,1,0],"rotation":[0,0,0.4],"scale":[2,2,2]}]}"#;
    let file = SdfFile::from_json(json).unwrap();
    let field = &crate::sdf_model::layer_fields(&file)[0];
    let guides = Guides::new(&file, "");
    // The middle of the +z face.
    let p = field.to_file([0.0, 0.0, 0.5]);
    assert!(field.distance(p).unwrap().abs() < 1e-3, "{:?}", field.distance(p));
    let guide = guides.at(p, 0.1).unwrap();
    let axis = [0.7f64.cos(), 0.7f64.sin(), 0.0];
    let c = dot(guide.direction, axis).abs().max(dot(guide.direction, cross([0.0, 0.0, 1.0], axis)).abs());
    assert!(c > 0.9999 && !guide.curve, "{guide:?}");
}

/// Ignored: `CANCEL` is shared by the whole process, so it must run alone. A flag raised as extraction starts stops the
/// run there, not only between the solves. NOISER_SDF, NOISER_QUAD_EDGE.
#[test]
#[ignore = "sets the process-wide cancel flag"]
fn cancel_stops_at_every_stage() {
    use std::sync::atomic::Ordering::Relaxed;
    let Ok(path) = std::env::var("NOISER_SDF") else { return };
    let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
    let edge: f64 = std::env::var("NOISER_QUAD_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.02);
    for at in [0, 330, 450, 600, 800, 900] {
        let hit = std::sync::Mutex::new(None);
        let last = std::sync::atomic::AtomicU32::new(0);
        let result = mesh_file(&file, edge, "", false, true, &|p| p, &mut |_| {}, &|v| {
            assert!(v >= last.swap(v, Relaxed), "progress went back");
            if v >= at && hit.lock().unwrap().is_none() {
                *hit.lock().unwrap() = Some(std::time::Instant::now());
                crate::meshgraph::CANCEL.store(true, Relaxed);
            }
        });
        let took = hit.lock().unwrap().unwrap().elapsed();
        crate::meshgraph::CANCEL.store(false, Relaxed);
        eprintln!("cancel at {at}: returned after {took:?}");
        assert_eq!(result.err().as_deref(), Some("cancelled"), "at {at}");
    }
}
