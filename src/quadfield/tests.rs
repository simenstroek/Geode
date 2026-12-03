use super::*;
use super::crease;
use crate::polymesh::PolyMesh;
use std::collections::{BTreeMap, BTreeSet};

// Fixed hash keys: iteration order reaches the patch numbering, so the same file must walk the same way every run.
type Fixed = std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>;
type HashMap<K, V> = std::collections::HashMap<K, V, Fixed>;
type HashSet<K> = std::collections::HashSet<K, Fixed>;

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
    let mut edges: HashMap<(u32, u32), (usize, usize)> = HashMap::default();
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
    painted(mesh, path, 0.45, None, &HashSet::default());
}

/// `picture` from a chosen side; with `paint`, faces take its colours and no edges are drawn.
fn painted(mesh: &PolyMesh, path: &str, yaw: f32, paint: Option<&dyn Fn(usize) -> [f32; 3]>, lines: &HashSet<(u32, u32)>) {
    const SIZE: u32 = 1400;
    let turn = |p: [f32; 3]| {
        let (s, c) = yaw.sin_cos();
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
        let colour = paint.map_or(colour, |paint| image::Rgb(paint(i).map(|c| (c * shade as f32) as u8)));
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
            let (i0, i1) = (mesh.faces[i][k], mesh.faces[i][(k + 1) % n]);
            if paint.is_some() && !lines.contains(&(i0.min(i1), i0.max(i1))) {
                continue;
            }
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
    let raw = match mesh_file(&file, edge, "", pure, guided, std::env::var("NOISER_QUAD_PATCHDIR").is_ok_and(|v| v == "1"), &|p| p, &mut |line| eprintln!("{line}"), &|_| {}) {
        Ok(raw) => raw,
        Err(error) => panic!("{path}: {error}"),
    };
    let seconds = t0.elapsed().as_secs_f32();
    let poly = PolyMesh::from_triangles(&raw);
    let positions: Vec<V3> = poly.positions.iter().map(|p| p.map(|x| x as f64)).collect();
    let (open, many, twice) = edge_defects(&poly.faces);
    let mut valence: HashMap<u32, usize> = HashMap::default();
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
        let result = mesh_file(&file, edge, "", false, true, true, &|p| p, &mut |_| {}, &|v| {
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

/// A lattice spacing that narrows with a waist keeps its loops whole (NOISER_QUAD_PNG: pictures, "0" and "1" appended).
#[test]
fn spacing_that_follows_a_waist_leaves_fewer_loops_ending() {
    // A vase neck: radius 0.4 at the waist, 0.7 at the ends (y = -1 and 1).
    let radius = |y: f64| 0.4 + 0.3 * y * y;
    let distance = |p: V3| Some((p[0].hypot(p[2]) - radius(p[1])).max(p[1].abs() - 1.0));
    let edge = 0.08;
    // Around the axis held firm, away from the caps.
    let around = |p: V3| [-p[2], 0.0, p[0]];
    let constraint = |p: V3| (p[1].abs() < 0.95 && p[0].hypot(p[2]) > 0.2).then(|| (unit(around(p)), 1.0));
    let mut found = Vec::new();
    for taper in [false, true] {
        let stretch = |p: V3| (taper && p[1].abs() < 0.95).then(|| (unit(around(p)), radius(p[1]) / 0.55, 1.0));
        let mesh = mesh_stretched(&distance, ([-1.0; 3], [1.0; 3]), edge, false, &constraint, &stretch, &mut |_| {}, &|_| {}).unwrap();
        let mut valence = vec![0usize; mesh.positions.len()];
        let edges: HashSet<(u32, u32)> = mesh.faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
        for (a, b) in edges {
            valence[a as usize] += 1;
            valence[b as usize] += 1;
        }
        let side: Vec<usize> = (0..mesh.positions.len()).filter(|&i| mesh.positions[i][1].abs() < 0.8 && valence[i] > 0).collect();
        let irregular = side.iter().filter(|&&i| valence[i] != 4).count();
        let triangles = mesh.faces.iter().filter(|f| f.len() != 4 && f.iter().all(|&v| mesh.positions[v as usize][1].abs() < 0.8)).count();
        eprintln!("taper {taper}: on the side {} vertices, irregular {irregular}, non-quads {triangles}", side.len());
        found.push(irregular);
        if let Ok(out) = std::env::var("NOISER_QUAD_PNG") {
            let mut shipped = Polygons { positions: mesh.positions.clone(), faces: mesh.faces.clone() };
            let mut raw = RawMesh::default();
            triangulate(&mut shipped, &mut raw);
            raw.positions = shipped.positions.iter().map(|p| p.map(|x| x as f32)).collect();
            raw.normals = vec![[0.0, 0.0, 1.0]; raw.positions.len()];
            picture(&PolyMesh::from_triangles(&raw), &format!("{out}{}.png", taper as u8));
        }
    }
    assert!(found[1] * 2 < found[0], "irregular {found:?}");
}

/// What judging a patch needs: which triangles meet at each side and vertex.
/// A tube's own axes: which Bezier segment of it `p` is by, which side of the plane the spline bends in, and whether it
/// is on the inside or the outside of the bend.
fn around_tube(s: &crate::sdf_model::Primitive, p: V3) -> u32 {
    let point = |k: &[[f64; 4]; 4], i: usize| [k[i][0], k[i][1], k[i][2]];
    // The plane of the control points, from the turns between them.
    let all: Vec<V3> = s.segments.iter().flat_map(|k| (0..4).map(|i| point(k, i))).collect();
    let flat = all.windows(3).fold([0.0; 3], |sum, w| {
        let n = cross(sub(w[1], w[0]), sub(w[2], w[1]));
        add(sum, if dot(n, sum) < 0.0 { mul(n, -1.0) } else { n })
    });
    let flat = if len(flat) > 1e-9 { unit(flat) } else { [0.0, 0.0, 1.0] };
    let mut best = (f64::INFINITY, 0, [0.0; 3], [0.0; 3]);
    for (n, k) in s.segments.iter().enumerate() {
        for step in 0..=64 {
            let t = step as f64 / 64.0;
            let u = 1.0 - t;
            let at: V3 = std::array::from_fn(|i| u * u * u * k[0][i] + 3.0 * u * u * t * k[1][i] + 3.0 * u * t * t * k[2][i] + t * t * t * k[3][i]);
            let d = len(sub(p, at));
            if d < best.0 {
                let along: V3 = std::array::from_fn(|i| u * u * (k[1][i] - k[0][i]) + 2.0 * u * t * (k[2][i] - k[1][i]) + t * t * (k[3][i] - k[2][i]));
                best = (d, n as u32, at, along);
            }
        }
    }
    let (_, segment, at, along) = best;
    let from = sub(p, at);
    (dot(from, flat) > 0.0) as u32 | ((dot(from, cross(flat, along)) > 0.0) as u32) << 1 | segment << 3
}

/// The triangles at each side.
fn edges_of(triangles: &[[u32; 3]]) -> HashMap<(u32, u32), Vec<usize>> {
    let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::default();
    for (i, t) in triangles.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            edges.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    edges
}

/// The patch of each triangle: the connected runs of one label.
fn runs<T: PartialEq>(edges: &HashMap<(u32, u32), Vec<usize>>, labels: &[T]) -> Vec<u32> {
    let mut parent: Vec<u32> = (0..labels.len() as u32).collect();
    for faces in edges.values() {
        for pair in faces.windows(2) {
            if labels[pair[0]] == labels[pair[1]] {
                let (a, b) = (find(&mut parent, pair[0] as u32), find(&mut parent, pair[1] as u32));
                parent[a as usize] = b;
            }
        }
    }
    (0..labels.len() as u32).map(|i| find(&mut parent, i)).collect()
}

struct Layout<'a> {
    v: &'a [V3],
    triangles: &'a [[u32; 3]],
    beside: Vec<Vec<usize>>,
    around: Vec<Vec<usize>>,
    /// A typical triangle side, to measure along borders.
    size: f64,
}

impl<'a> Layout<'a> {
    fn new(v: &'a [V3], triangles: &'a [[u32; 3]], edges: &HashMap<(u32, u32), Vec<usize>>, size: f64) -> Layout<'a> {
        let mut beside = vec![Vec::new(); triangles.len()];
        for faces in edges.values() {
            for &i in faces {
                beside[i].extend(faces.iter().filter(|&&j| j != i));
            }
        }
        let mut around = vec![Vec::new(); v.len()];
        triangles.iter().enumerate().for_each(|(i, t)| t.iter().for_each(|&a| around[a as usize].push(i)));
        Layout { v, triangles, beside, around, size }
    }

    /// The border loops of the triangles `faces`, all of one patch.
    fn loops(&self, patch: &[u32], faces: &[usize]) -> Vec<Vec<u32>> {
        let id = patch[faces[0]];
        let mut next: HashMap<u32, u32> = HashMap::default();
        for &i in faces {
            let t = self.triangles[i];
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if !self.beside[i].iter().any(|&j| patch[j] == id && self.triangles[j].contains(&a) && self.triangles[j].contains(&b)) {
                    next.insert(a, b);
                }
            }
        }
        let mut loops = Vec::new();
        while let Some(&start) = next.keys().min() {
            let mut at = start;
            let mut walk = Vec::new();
            while let Some(to) = next.remove(&at) {
                walk.push(at);
                at = to;
            }
            loops.push(walk);
        }
        loops
    }

    /// For a patch that is a disk, how often its border turns where other patches meet it; a neighbour's corner on a
    /// straight side (a T-junction) is not one of its own.
    fn corners(&self, patch: &[u32], faces: &[usize]) -> Option<usize> {
        self.corner_points(patch, faces).map(|c| c.len())
    }

    /// The vertices where those corners are.
    fn corner_points(&self, patch: &[u32], faces: &[usize]) -> Option<Vec<u32>> {
        let vertices: HashSet<u32> = faces.iter().flat_map(|&i| self.triangles[i]).collect();
        let sides: HashSet<(u32, u32)> = faces.iter().flat_map(|&i| (0..3).map(move |k| (i, k))).map(|(i, k)| {
            let (a, b) = (self.triangles[i][k], self.triangles[i][(k + 1) % 3]);
            (a.min(b), a.max(b))
        }).collect();
        let loops = self.loops(patch, faces);
        if loops.len() != 1 || vertices.len() as i64 - sides.len() as i64 + faces.len() as i64 != 1 {
            return None;
        }
        let border = &loops[0];
        let n = border.len();
        // Distances along the border, since cutting leaves its pieces of very different lengths.
        let at = |j: usize| self.v[border[j % n] as usize];
        let mut along = vec![0.0; n + 1];
        for i in 0..n {
            along[i + 1] = along[i] + len(sub(at(i + 1), at(i)));
        }
        let total = along[n];
        let reach = (4.0 * self.size).min(total / 8.0);
        let from = |i: usize, step: usize| {
            let mut j = i;
            for _ in 0..n {
                j = (j + step) % n;
                let gone = if step == 1 { along[j] - along[i] } else { along[i] - along[j] };
                if gone.rem_euclid(total) >= reach {
                    break;
                }
            }
            at(j)
        };
        let turns: Vec<usize> = (0..n).filter(|&i| {
            let a = border[i] as usize;
            let patches: HashSet<u32> = self.around[a].iter().map(|&j| patch[j]).collect();
            patches.len() >= 3 && dot(unit(sub(at(i), from(i, n - 1))), unit(sub(from(i, 1), at(i)))) < std::f64::consts::FRAC_1_SQRT_2
        }).collect();
        // Several junctions at one rounded corner are one corner.
        let mut apart: Vec<u32> = (0..turns.len()).filter(|&k| (along[turns[k]] - along[turns[(k + turns.len() - 1) % turns.len()]]).rem_euclid(total) > reach / 2.0).map(|k| border[turns[k]]).collect();
        if apart.is_empty() {
            apart.extend(turns.first().map(|&i| border[i]));
        }
        Some(apart)
    }

    /// The connected runs of `faces` that lie on one side.
    fn components(&self, faces: &[usize], side: &HashMap<usize, bool>) -> Vec<Vec<usize>> {
        let mut seen = HashSet::default();
        let mut out = Vec::new();
        for &first in faces {
            if !seen.insert(first) {
                continue;
            }
            let mut piece = vec![first];
            let mut k = 0;
            while k < piece.len() {
                for &j in &self.beside[piece[k]] {
                    if side.get(&j) == side.get(&first) && seen.insert(j) {
                        piece.push(j);
                    }
                }
                k += 1;
            }
            out.push(piece);
        }
        out
    }
}

type Label = (usize, usize, u8, u32);

/// Cuts patches that are long, large or not four-sided into squarer pieces: a plane through two points on different
/// sides, side middles or where a neighbour's border already ends. `quad` is the quad size, `chunk` the side wanted.
fn chunks(mut v: Vec<V3>, mut triangles: Vec<[u32; 3]>, mut labels: Vec<Label>, mut patch: Vec<u32>, size: f64, quad: f64, chunk: f64, distance: &(dyn Fn(V3) -> Option<f64> + Sync), on_surface: &dyn Fn(V3) -> V3) -> (Vec<V3>, Vec<[u32; 3]>, Vec<Label>, Vec<u32>) {
    let mut next = patch.iter().copied().max().map_or(0, |m| m + 1);
    // The neighbours of the triangles as the last round left them: finding them is most of a round's time.
    let mut kept: Option<(Vec<Vec<usize>>, Vec<Vec<usize>>)> = None;
    for round in 0..8 {
        let layout = match kept.take() {
            Some((beside, around)) => Layout { v: &v, triangles: &triangles, beside, around, size },
            None => Layout::new(&v, &triangles, &edges_of(&triangles), size),
        };
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        // (patch, a point of the cutting plane, its normal)
        let mut cuts: Vec<(u32, V3, V3)> = Vec::new();
        for (&id, faces) in &members {
            let Some(corners) = layout.corner_points(&patch, faces).filter(|c| (3..=6).contains(&c.len())) else { continue };
            let mut border = layout.loops(&patch, faces).remove(0);
            let start = border.iter().position(|a| *a == corners[0]).unwrap();
            border.rotate_left(start);
            let n = border.len();
            let at = |j: usize| v[border[j % n] as usize];
            let mut along = vec![0.0; n + 1];
            for i in 0..n {
                along[i + 1] = along[i] + len(sub(at(i + 1), at(i)));
            }
            let mut ends: Vec<usize> = (0..n).filter(|&i| corners.contains(&border[i])).collect();
            let sides = ends.len();
            ends.push(n);
            let length: Vec<f64> = (0..sides).map(|s| along[ends[s + 1]] - along[ends[s]]).collect();
            let longest = length.iter().copied().fold(0.0, f64::max);
            let (mut area, mut normal) = (0.0, [0.0; 3]);
            for &i in faces {
                let [a, b, c] = triangles[i].map(|k| v[k as usize]);
                let twice = cross(sub(b, a), sub(c, a));
                area += len(twice) / 2.0;
                normal = add(normal, twice);
            }
            let long = if sides == 4 {
                let (a, b) = ((length[0] + length[2]) / 2.0, (length[1] + length[3]) / 2.0);
                a.max(b) > chunk || (a.max(b) > 2.0 * a.min(b) && a.max(b) > 6.0 * quad)
            } else {
                longest > 0.75 * chunk || area > chunk * chunk
            };
            if !long {
                continue;
            }
            // (index in the border, side, already a junction)
            let mut points = Vec::new();
            for s in 0..sides {
                let middle = (ends[s]..ends[s + 1]).min_by(|&a, &b| {
                    let off = |i: usize| (along[i] - along[ends[s]] - length[s] / 2.0).abs();
                    off(a).total_cmp(&off(b))
                }).unwrap();
                points.push((middle, s, false));
                for i in ends[s] + 1..ends[s + 1] {
                    let node = layout.around[border[i] as usize].iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len() >= 3;
                    if node {
                        points.push((i, s, true));
                    }
                }
                // Only points that leave room for a few quads either side.
                points.retain(|&(i, of, _)| of != s || (along[i] - along[ends[s]]).min(along[ends[s + 1]] - along[i]) > 2.5 * quad);
            }
            let tangent = |i: usize| unit(sub(at(i + 3), at(i + n - 3)));
            let mut best: Option<(f64, V3, V3)> = None;
            for (k, &(i, s, held)) in points.iter().enumerate() {
                for &(j, t, other) in &points[k + 1..] {
                    if s == t {
                        continue;
                    }
                    let chord = sub(at(j), at(i));
                    let d = len(chord);
                    if d < 2.5 * quad {
                        continue;
                    }
                    let one = ends[..sides].iter().filter(|&&c| c > i.min(j) && c < i.max(j)).count();
                    let counts = [one + 2, sides - one + 2];
                    let wrong: usize = counts.iter().map(|&c| c.abs_diff(4)).sum();
                    let share = (along[i] - along[j]).abs() / along[n];
                    let slant = dot(unit(chord), tangent(i)).abs() + dot(unit(chord), tangent(j)).abs();
                    let score = d / area.sqrt() + 0.4 * wrong as f64 + (share - 0.5).abs() + slant - 0.4 * (held as u8 + other as u8) as f64;
                    let across = unit(cross(unit(normal), chord));
                    if len(across) > 0.5 && best.is_none_or(|b| score < b.0) {
                        best = Some((score, at(i), across));
                    }
                }
            }
            if let Some((_, point, across)) = best {
                cuts.push((id, point, across));
            }
        }
        if cuts.is_empty() {
            break;
        }
        // New points where those planes cross the patch's own sides; every triangle on such a side is split.
        let mut split: HashMap<(u32, u32), u32> = HashMap::default();
        for &(id, point, across) in &cuts {
            for &i in &members[&id] {
                for k in 0..3 {
                    let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                    let key = (a.min(b), a.max(b));
                    let (p, q) = (v[key.0 as usize], v[key.1 as usize]);
                    let (x, y) = (dot(sub(p, point), across), dot(sub(q, point), across));
                    // Far from the chord's own part of the plane is the other side of a curved patch.
                    if (x > 0.0) != (y > 0.0) && !split.contains_key(&key) {
                        let t = (x / (x - y)).clamp(0.05, 0.95);
                        let m = add(mul(p, 1.0 - t), mul(q, t));
                        let m = if distance(m).is_some() { on_surface(m) } else { m };
                        v.push(m);
                        split.insert(key, v.len() as u32 - 1);
                    }
                }
            }
        }
        let (mut new_triangles, mut new_labels, mut new_patch) = (Vec::new(), Vec::new(), Vec::new());
        for (i, &t) in triangles.iter().enumerate() {
            let mut pieces = vec![t];
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let Some(&m) = split.get(&(a.min(b), a.max(b))) else { continue };
                let n = pieces.iter().position(|p| (0..3).any(|j| (p[j], p[(j + 1) % 3]) == (a, b))).unwrap();
                let p = pieces[n];
                let j = (0..3).find(|&j| (p[j], p[(j + 1) % 3]) == (a, b)).unwrap();
                let c = p[(j + 2) % 3];
                pieces[n] = [a, m, c];
                pieces.push([m, b, c]);
            }
            for p in pieces {
                new_triangles.push(p);
                new_labels.push(labels[i]);
                new_patch.push(patch[i]);
            }
        }
        (triangles, labels, patch) = (new_triangles, new_labels, new_patch);
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let mut done = 0;
        for &(id, point, across) in &cuts {
            let faces = &members[&id];
            let side: HashMap<usize, bool> = faces.iter().map(|&i| {
                let middle = mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
                (i, dot(sub(middle, point), across) > 0.0)
            }).collect();
            let pieces = layout.components(faces, &side);
            let mut trial = patch.clone();
            for (j, piece) in pieces.iter().enumerate() {
                piece.iter().for_each(|&i| trial[i] = next + j as u32);
            }
            // Only a cut that leaves usable pieces is taken.
            if pieces.len() > 1 && pieces.iter().all(|p| layout.corners(&trial, p).is_some_and(|c| (3..=6).contains(&c))) {
                patch = trial;
                next += pieces.len() as u32;
                done += 1;
            }
        }
        eprintln!("  chunk round {round}: {done} of {} cuts taken", cuts.len());
        kept = Some((layout.beside, layout.around));
        if done == 0 {
            break;
        }
    }
    (v, triangles, labels, patch)
}

/// NOISER_SDF, NOISER_QUAD_PNG (prefix): the surface cut into patches by which face of which primitive owns it and by
/// the primitives' own axis planes. Reports how many patches are disks with 3 to 6 corners.
#[test]
#[ignore = "reads a file named by NOISER_SDF"]
fn patch_layout_of_a_file() {
    use crate::sdf_model::{PrimitiveKind, into_frame};
    let Ok(path) = std::env::var("NOISER_SDF") else { return };
    let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
    let raw = crate::sdf_mesh::raw_mesh_from_file(&file, std::env::var("NOISER_RES").ok().and_then(|v| v.parse().ok()).unwrap_or(420)).unwrap();
    // Fewer triangles that keep the sharp edges, for the export.
    let raw = match std::env::var("NOISER_LAYOUT_DECIMATE").ok().and_then(|v| v.parse().ok()) {
        Some(target) => crate::decimate::decimate(&raw, target),
        None => raw,
    };
    // Weld, and go back from Z up to the file's axes.
    let (mut v, mut ids) = (Vec::new(), HashMap::default());
    let weld: Vec<u32> = raw.positions.iter().map(|&p| *ids.entry(p.map(f32::to_bits)).or_insert_with(|| {
        v.push([p[0] as f64, p[2] as f64, -p[1] as f64]);
        v.len() as u32 - 1
    })).collect();
    let triangles: Vec<[u32; 3]> = raw.triangles.iter().map(|t| t.map(|i| weld[i as usize])).filter(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0]).collect();
    let layers: Vec<_> = crate::sdf_model::layer_fields(&file).into_iter().filter(|f| !f.hidden).map(|f| {
        let shapes = f.primitives();
        (f, shapes)
    }).collect();
    // Even out the triangles before cutting: slide each vertex along the surface towards its neighbours, then put it
    // back on the surface.
    {
        let distance = |p: V3| layers.iter().filter_map(|l| l.0.distance(p)).reduce(f64::min);
        let size = mean_edge(&v, &triangles.iter().map(|t| t.to_vec()).collect::<Vec<_>>());
        let mut neighbours = vec![Vec::new(); v.len()];
        for t in &triangles {
            for k in 0..3 {
                neighbours[t[k] as usize].push(t[(k + 1) % 3] as usize);
            }
        }
        for _ in 0..std::env::var("NOISER_LAYOUT_RELAX").ok().and_then(|v| v.parse().ok()).unwrap_or(5) {
            v = (0..v.len()).into_par_iter().map(|i| {
                let (p, near) = (v[i], &neighbours[i]);
                if near.is_empty() {
                    return p;
                }
                let step = sub(mul(near.iter().fold([0.0; 3], |s, &j| add(s, v[j])), 1.0 / near.len() as f64), p);
                let n = unit(crate::sdf_quads::gradient(&distance, p, size * 1e-2));
                let q = project_safe(&distance, add(p, mul(sub(step, mul(n, dot(step, n))), 0.5)), size * 1e-2);
                // A projection that ran off to another surface is not taken.
                if len(sub(q, p)) < size { q } else { p }
            }).collect();
        }
    }
    // (layer, primitive copy, face, side of each of its axis planes)
    let label = |p: V3| -> (usize, usize, u8, u32) {
        let (l, (field, shapes)) = layers.iter().enumerate().min_by(|a, b| {
            let d = |f: &crate::sdf_model::LayerField| f.distance(p).map_or(f64::INFINITY, f64::abs);
            d(&a.1.0).total_cmp(&d(&b.1.0))
        }).unwrap();
        let a = field.to_assembly(p);
        // The owner's copy of a repeat or mirror: the nearest of them.
        let owner = field.owner(a);
        let best = shapes.iter().enumerate().filter(|(_, s)| Some(&s.path) == owner.as_ref())
            .min_by(|x, y| super::guide::rough_distance(x.1, a).total_cmp(&super::guide::rough_distance(y.1, a)))
            .map_or(usize::MAX, |(n, _)| n);
        let Some(s) = shapes.get(best) else { return (l, usize::MAX, 0, 0) };
        let q = into_frame(&s.frame, sub(a, s.centre));
        let h = s.half;
        // The face, and the axis it is perpendicular to (that axis plane does not cut it).
        let (face, across) = match s.kind {
            PrimitiveKind::Box => {
                let k = (0..3).max_by(|&i, &j| (q[i].abs() - h[i]).total_cmp(&(q[j].abs() - h[j]))).unwrap();
                (2 * k as u8 + (q[k] > 0.0) as u8, Some(k))
            }
            PrimitiveKind::Cylinder if q[0].hypot(q[2]) - h[0] < q[1].abs() - h[1] => (1 + (q[1] > 0.0) as u8, Some(1)),
            _ => (0, None),
        };
        let sides = if s.kind == PrimitiveKind::Tube { around_tube(s, a) } else { (0..3).filter(|&k| Some(k) != across && q[k] > 0.0).fold(0, |m, k| m | 1 << k) };
        if std::env::var_os("NOISER_LAYOUT_PRIMITIVES").is_some() { (l, best, 0, 0) } else { (l, best, face, sides) }
    };
    let labels: Vec<_> = triangles.par_iter().map(|t| label(mul(add(add(v[t[0] as usize], v[t[1] as usize]), v[t[2] as usize]), 1.0 / 3.0))).collect();
    let edges = edges_of(&triangles);
    // A sphere or cylinder with holes gets a grid: lines through the centres of the shapes that cut it (and their
    // copies), halfway between them around the axis, and a little above and below them.
    let layout = Layout::new(&v, &triangles, &edges, 0.0);
    let centre_of = |i: usize| mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
    let whole = runs(&edges, &labels);
    let mut members: HashMap<u32, Vec<usize>> = HashMap::default();
    whole.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
    // (layer, host) -> the cutting shapes' tree paths
    let mut flagged: BTreeMap<(usize, usize), BTreeSet<Vec<usize>>> = BTreeMap::new();
    for faces in members.values().filter(|f| f.len() >= 100) {
        let (l, host, face, _) = labels[faces[0]];
        let (_, shapes) = &layers[l];
        let Some(h) = shapes.get(host) else { continue };
        if face != 0 || !matches!(h.kind, PrimitiveKind::Sphere | PrimitiveKind::Cylinder) {
            continue;
        }
        let mut loops = layout.loops(&whole, faces);
        loops.sort_by_key(|l| std::cmp::Reverse(l.len()));
        for hole in loops.iter().skip(1) {
            for &j in hole.iter().flat_map(|&a| &layout.around[a as usize]) {
                let (other, n, ..) = labels[j];
                if other == l && n != host {
                    if let Some(s) = shapes.get(n).filter(|s| s.kind != PrimitiveKind::Tube) {
                        flagged.entry((l, host)).or_default().insert(s.path.clone());
                    }
                }
            }
        }
    }
    let mut grids = Vec::new();
    for (&(l, host), cutters) in &flagged {
        let (field, shapes) = &layers[l];
        let h = &shapes[host];
        let (mut around, mut up) = (Vec::new(), Vec::new());
        // Where each cutting copy really shows: the surface it owns, in the host's coordinates.
        for (n, s) in shapes.iter().enumerate().filter(|(_, s)| cutters.contains(&s.path)) {
            let q = into_frame(&h.frame, sub(s.centre, h.centre));
            // A shape on the host's own axis is a ring, not a hole in a row of them.
            if q[0].hypot(q[2]) < 0.2 * h.half[0] {
                continue;
            }
            let (low, high) = (0..triangles.len()).filter(|&i| (labels[i].0, labels[i].1) == (l, n))
                .map(|i| into_frame(&h.frame, sub(field.to_assembly(centre_of(i)), h.centre))[1])
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), y| (a.min(y), b.max(y)));
            if low > high {
                continue;
            }
            let (middle, tall) = ((low + high) / 2.0, (high - low) / 2.0);
            eprintln!("    cutter {n}: shows {low:.3} to {high:.3}, box centre {:.3}", q[1]);
            around.push(q[2].atan2(q[0]));
            up.extend([middle - 1.4 * tall, middle, middle + 1.4 * tall]);
        }
        up.sort_by(f64::total_cmp);
        up.dedup_by(|a, b| (*a - *b).abs() < 0.04 * h.half[1]);
        around.sort_by(f64::total_cmp);
        around.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
        let n = around.len();
        let between: Vec<f64> = (0..n).map(|k| {
            let step = (around[(k + 1) % n] - around[k]).rem_euclid(std::f64::consts::TAU);
            (around[k] + step / 2.0 + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
        }).collect();
        around.extend(between);
        eprintln!("  grid on shape {host}: {} lines around, {} across", around.len(), up.len());
        grids.push((l, host, around, up));
    }
    // The label anywhere on the surface, grid included.
    let full = |p: V3| {
        let mut at = label(p);
        for (l, host, around, up) in &grids {
            if (at.0, at.1, at.2) != (*l, *host, 0) {
                continue;
            }
            let (field, shapes) = &layers[*l];
            let h = &shapes[*host];
            let q = into_frame(&h.frame, sub(field.to_assembly(p), h.centre));
            let angle = q[2].atan2(q[0]);
            let column = around.iter().filter(|&&a| a < angle).count() % around.len().max(1);
            let row = up.iter().filter(|&&y| y < q[1]).count();
            at.3 |= (column as u32) << 3 | (row as u32) << 12;
        }
        at
    };
    // Cut the triangles where the label changes, so that borders run exactly there and not along old triangle sides.
    let distance = |p: V3| layers.iter().filter_map(|l| l.0.distance(p)).reduce(f64::min);
    let size = mean_edge(&v, &triangles.iter().map(|t| t.to_vec()).collect::<Vec<_>>());
    let on_surface = |p: V3| project_safe(&distance, p, size * 1e-2);
    let at_vertex: Vec<_> = v.par_iter().map(|&p| full(p)).collect();
    let split: Vec<((u32, u32), V3)> = edges.keys().copied().filter(|&(a, b)| at_vertex[a as usize] != at_vertex[b as usize]).collect::<Vec<_>>().par_iter().map(|&(a, b)| {
        let along = |t: f64| on_surface(add(mul(v[a as usize], 1.0 - t), mul(v[b as usize], t)));
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..16 {
            let t = 0.5 * (low + high);
            if full(along(t)) == at_vertex[a as usize] { low = t } else { high = t }
        }
        // Kept off the ends, so no triangle has two corners in one place.
        ((a, b), along((0.5 * (low + high)).clamp(0.02, 0.98)))
    }).collect();
    let mut v = v.clone();
    let cut: HashMap<(u32, u32), u32> = split.into_iter().map(|(e, p)| {
        v.push(p);
        (e, v.len() as u32 - 1)
    }).collect();
    let (mut pieces, mut labels) = (Vec::new(), Vec::new());
    for t in &triangles {
        let l = t.map(|a| at_vertex[a as usize]);
        let on = [0, 1, 2].map(|k| cut.get(&(t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]))).copied());
        match on {
            [None, None, None] => {
                pieces.push(*t);
                labels.push(l[0]);
            }
            [Some(ab), Some(bc), Some(ca)] => {
                // Three patches meet inside: a point between the three cuts.
                let m = on_surface(mul(add(add(v[ab as usize], v[bc as usize]), v[ca as usize]), 1.0 / 3.0));
                v.push(m);
                let m = v.len() as u32 - 1;
                for (corner, after, before, of) in [(t[0], ab, ca, l[0]), (t[1], bc, ab, l[1]), (t[2], ca, bc, l[2])] {
                    pieces.extend([[corner, after, m], [corner, m, before]]);
                    labels.extend([of, of]);
                }
            }
            _ => {
                // Two sides are cut: `k` is the corner between them.
                let k = (0..3).find(|&k| on[k].is_some() && on[(k + 2) % 3].is_some()).unwrap();
                let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
                let (ab, ca) = (on[k].unwrap(), on[(k + 2) % 3].unwrap());
                pieces.extend([[a, ab, ca], [ab, b, c], [ab, c, ca]]);
                labels.extend([l[k], l[(k + 1) % 3], l[(k + 1) % 3]]);
            }
        }
    }
    eprintln!("  cut {} triangles into {}", triangles.len(), pieces.len());
    let triangles = pieces;
    let edges = edges_of(&triangles);
    // For QuadWild: a closed, even mesh, and as its feature lines the sides where the owning primitive or face changes
    // and the surface really turns there (not across a smooth blend).
    if let Ok(out) = std::env::var("NOISER_LAYOUT_EXPORT") {
        use std::fmt::Write;
        let face = |i: usize| (labels[i].0, labels[i].1, labels[i].2);
        let borders: Vec<(u32, u32)> = edges.iter().filter(|(_, f)| f.len() == 2 && face(f[0]) != face(f[1])).map(|(&e, _)| e).collect();
        let sharp: HashSet<(u32, u32)> = borders.par_iter().copied().filter(|&(a, b)| {
            std::env::var_os("NOISER_LAYOUT_ALL_BORDERS").is_some() || crease::find(&distance, on_surface(mul(add(v[a as usize], v[b as usize]), 0.5)), 2.0 * size).is_some()
        }).collect();
        let (v, triangles, sharp) = collapse_short(&v, &triangles, sharp, 0.35 * size);
        let mut obj = String::new();
        v.iter().for_each(|p| writeln!(obj, "v {} {} {}", p[0], p[1], p[2]).unwrap());
        triangles.iter().for_each(|t| writeln!(obj, "f {} {} {}", t[0] + 1, t[1] + 1, t[2] + 1).unwrap());
        std::fs::write(format!("{out}.obj"), obj).unwrap();
        let edges = edges_of(&triangles);
        let mut lines = Vec::new();
        for (i, t) in triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let key = (a.min(b), a.max(b));
                if let Some(&j) = edges[&key].iter().find(|&&j| j > i).filter(|_| sharp.contains(&key)) {
                    let [p, q, r] = t.map(|c| v[c as usize]);
                    let other = triangles[j].iter().copied().find(|&c| c != a && c != b).unwrap();
                    let convex = dot(cross(sub(q, p), sub(r, p)), sub(v[other as usize], p)) < 0.0;
                    lines.push(format!("{},{i},{k},", convex as u8));
                }
            }
        }
        let odd = edges.values().filter(|f| f.len() != 2).count();
        eprintln!("  exported {} triangles, {} feature sides of {} borders, {odd} sides not shared by two", triangles.len(), lines.len(), borders.len());
        std::fs::write(format!("{out}.sharp"), format!("{}
{}
", lines.len(), lines.join("
"))).unwrap();
        return;
    }
    let layout = Layout::new(&v, &triangles, &edges, size);
    // A patch only a few triangles wide (a band along a rounded edge, or a speck where two distances tie) joins the
    // wider neighbour it shares most border with; the borders stay on cuts already made.
    let mut patch = runs(&edges, &labels);
    let wide: f64 = std::env::var("NOISER_LAYOUT_THIN").ok().and_then(|v| v.parse().ok()).unwrap_or(2.5);
    let mut folded = 0;
    loop {
        // Per patch: area, and the length of border shared with each neighbour.
        let mut area: HashMap<u32, f64> = HashMap::default();
        let mut shared: HashMap<u32, BTreeMap<u32, f64>> = HashMap::default();
        for (i, t) in triangles.iter().enumerate() {
            let [a, b, c] = t.map(|k| v[k as usize]);
            *area.entry(patch[i]).or_default() += len(cross(sub(b, a), sub(c, a))) / 2.0;
        }
        for (&(a, b), faces) in &edges {
            if let [i, j] = faces[..] {
                if patch[i] != patch[j] {
                    let length = len(sub(v[a as usize], v[b as usize]));
                    *shared.entry(patch[i]).or_default().entry(patch[j]).or_default() += length;
                    *shared.entry(patch[j]).or_default().entry(patch[i]).or_default() += length;
                }
            }
        }
        // The mean width of a long strip is twice its area over its border.
        let thin: HashSet<u32> = shared.iter().filter(|(p, n)| 2.0 * area[p] / n.values().sum::<f64>() < wide * size).map(|(&p, _)| p).collect();
        let into: HashMap<u32, u32> = thin.iter().filter_map(|p| shared[p].iter().filter(|(n, _)| !thin.contains(n)).max_by(|a, b| a.1.total_cmp(b.1)).map(|(&n, _)| (*p, n))).collect();
        if into.is_empty() {
            eprintln!("  {folded} thin patches folded into neighbours, {} left with only thin neighbours", thin.len());
            break;
        }
        folded += into.len();
        patch.iter_mut().for_each(|p| *p = into.get(p).copied().unwrap_or(*p));
    }
    let report = |patch: &[u32], what: &str| {
        let mut members: HashMap<u32, Vec<usize>> = HashMap::default();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let (mut good, mut area, mut not_disk, mut wrong) = (0, 0, 0, BTreeMap::<usize, usize>::new());
        for faces in members.values() {
            match layout.corners(patch, faces) {
                Some(c) if (3..=6).contains(&c) => {
                    good += 1;
                    area += faces.len();
                }
                Some(c) => *wrong.entry(c).or_default() += 1,
                None => not_disk += 1,
            }
        }
        eprintln!("{path} {what}: {} patches; {good} usable (disk, 3 to 6 corners) covering {:.1}% of the surface; {not_disk} not disks; disks by wrong corner count {wrong:?}", members.len(), 100.0 * area as f64 / patch.len() as f64);
    };
    report(&patch, "before splitting");
    if std::env::var_os("NOISER_LAYOUT_SHOW_BAD").is_some() {
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        for faces in members.values() {
            let c = layout.corners(&patch, faces);
            if c.is_some_and(|c| (3..=6).contains(&c)) {
                continue;
            }
            let middle = mul(faces.iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / faces.len() as f64);
            let kinds: BTreeSet<_> = faces.iter().map(|&i| (labels[i].1, labels[i].2)).collect();
            let loops: Vec<usize> = layout.loops(&patch, faces).iter().map(Vec::len).collect();
            eprintln!("    bad: corners {c:?}, loops {loops:?}, {} triangles at {middle:.2?}, (shape, face) {:?}", faces.len(), kinds.iter().take(5).collect::<Vec<_>>());
        }
    }
    // Cut what is not usable by a plane across one of its owner's axes, through a hole or through its middle.
    let centre = |i: usize| mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
    let mut next = triangles.len() as u32;
    let mut queue: Vec<u32> = patch.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
    while let Some(id) = queue.pop().filter(|_| std::env::var_os("NOISER_LAYOUT_NO_SPLIT").is_none()) {
        let faces: Vec<usize> = (0..patch.len()).filter(|&i| patch[i] == id).collect();
        if faces.len() < 100 || layout.corners(&patch, &faces).is_some_and(|c| (3..=6).contains(&c)) {
            continue;
        }
        let (l, n, _, _) = labels[faces[0]];
        let (field, shapes) = &layers[l];
        let local = |p: V3| shapes.get(n).map_or(p, |s| into_frame(&s.frame, sub(field.to_assembly(p), s.centre)));
        let at: Vec<V3> = faces.iter().map(|&i| local(centre(i))).collect();
        let holes: Vec<V3> = layout.loops(&patch, &faces).iter().map(|l| local(mul(l.iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / l.len() as f64))).collect();
        let mut best: Option<((usize, usize, usize), Vec<(usize, u32)>)> = None;
        for k in 0..3 {
            let mut values: Vec<f64> = at.iter().map(|p| p[k]).collect();
            values.sort_by(f64::total_cmp);
            let mut cuts = vec![values[values.len() / 2]];
            if holes.len() > 1 {
                cuts.extend(holes.iter().map(|h| h[k]));
            }
            for cut in cuts {
                let mut trial = patch.clone();
                let side: HashMap<usize, bool> = faces.iter().zip(&at).map(|(&i, p)| (i, p[k] > cut)).collect();
                let pieces = layout.components(&faces, &side);
                if pieces.len() < 2 {
                    continue;
                }
                for (j, piece) in pieces.iter().enumerate() {
                    piece.iter().for_each(|&i| trial[i] = next + j as u32);
                }
                let (mut slivers, mut bad) = (0, 0);
                for piece in &pieces {
                    slivers += (piece.len() < 100) as usize;
                    if !layout.corners(&trial, piece).is_some_and(|c| (3..=6).contains(&c)) {
                        bad += piece.len();
                    }
                }
                let score = (slivers, bad, pieces.len());
                if best.as_ref().is_none_or(|b| score < b.0) {
                    best = Some((score, faces.iter().map(|&i| (i, trial[i])).collect()));
                }
            }
        }
        if let Some((score, moves)) = best {
            moves.iter().for_each(|&(i, p)| patch[i] = p);
            queue.extend(next..next + score.2 as u32);
            next += score.2 as u32;
        }
    }
    report(&patch, "after splitting");
    let turned = triangles.iter().filter(|t| {
        let [a, b, c] = t.map(|i| v[i as usize]);
        let middle = mul(add(add(a, b), c), 1.0 / 3.0);
        dot(unit(cross(sub(b, a), sub(c, a))), unit(gradient(&distance, middle, size * 1e-2))) < -0.2
    });
    eprintln!("  {} of {} triangles turned", turned.count(), triangles.len());
    // NOISER_LAYOUT_CHUNK: the side wanted, in quads; 0 leaves the patches as they are.
    let low = v.iter().fold([f64::MAX; 3], |m, p| [0, 1, 2].map(|k| m[k].min(p[k])));
    let high = v.iter().fold([f64::MIN; 3], |m, p| [0, 1, 2].map(|k| m[k].max(p[k])));
    let target = len(sub(high, low)) / std::env::var("NOISER_LAYOUT_QUADS").ok().and_then(|v| v.parse().ok()).unwrap_or(100.0);
    let chunk: f64 = std::env::var("NOISER_LAYOUT_CHUNK").ok().and_then(|v| v.parse().ok()).unwrap_or(12.0);
    let near = |p: V3| distance(p);
    let (v, triangles, labels, patch) = if chunk > 0.0 {
        chunks(v.clone(), triangles.clone(), labels.clone(), patch, size, target, chunk * target, &near, &on_surface)
    } else {
        (v.clone(), triangles.clone(), labels.clone(), patch)
    };
    let edges = edges_of(&triangles);
    let layout = Layout::new(&v, &triangles, &edges, size);
    // Quads: borders become arcs between the points where three or more patches meet.
    let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
    let node = |a: u32| layout.around[a as usize].iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len() >= 3;
    let (mut arcs, mut arc_of, mut shapes, mut ids) = (Vec::<Vec<u32>>::new(), HashMap::default(), Vec::new(), Vec::new());
    for (&id, faces) in &members {
        // Any disk with a corner can be filled; three to six is what comes out well.
        let Some(corners) = layout.corner_points(&patch, faces).filter(|c| !c.is_empty()) else { continue };
        let mut border = layout.loops(&patch, faces).remove(0);
        let start = border.iter().position(|a| corners.contains(a)).unwrap();
        border.rotate_left(start);
        border.push(border[0]);
        let mut sides: fill::Patch = Vec::new();
        let mut from = 0;
        for k in 1..border.len() {
            if k + 1 < border.len() && !node(border[k]) {
                continue;
            }
            let run = border[from..=k].to_vec();
            let reversed: Vec<u32> = run.iter().rev().copied().collect();
            let back = reversed < run;
            let key = if back { reversed } else { run };
            let arc = *arc_of.entry(key.clone()).or_insert_with(|| {
                arcs.push(key);
                arcs.len() - 1
            });
            if corners.contains(&border[from]) {
                sides.push(Vec::new());
            }
            sides.last_mut().unwrap().push((arc, back));
            from = k;
        }
        shapes.push(sides);
        ids.push(id);
    }
    // While a patch is filled, its new points go to its own triangles, so that none lands on the far side of a thin
    // wall.
    let own: Vec<Vec<usize>> = ids.iter().map(|id| members[id].clone()).collect();
    let current = std::cell::Cell::new(usize::MAX);
    let to_patch = |p: V3| {
        let there = on_surface(p);
        // A short way to the surface cannot have crossed a wall worth the search.
        let Some(faces) = own.get(current.get()).filter(|_| len(sub(there, p)) > 0.1 * target) else { return there };
        let near = faces.iter().map(|&i| {
            let [a, b, c] = triangles[i].map(|k| v[k as usize]);
            on_triangle(p, a, b, c)
        }).min_by(|x, y| len(sub(*x, p)).total_cmp(&len(sub(*y, p)))).unwrap_or(p);
        let snapped = on_surface(near);
        if len(sub(snapped, near)) < 0.2 * target { snapped } else { near }
    };
    // NOISER_LAYOUT_TRIS: how unequal opposite sides may be, as a share of the shorter, to end the surplus in triangles
    // instead of bending lines; 0 is all quads.
    let tris: f64 = std::env::var("NOISER_LAYOUT_TRIS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.25);
    let (mut quads, filled) = fill::fill(&v, &arcs, &shapes, target, tris, &to_patch, &|p| current.set(p));
    // A border is real where the owning shape or its face changes; the others are only our own cuts, and the quads
    // may be smoothed straight across them.
    let real: Vec<bool> = arcs.iter().map(|arc| arc.windows(2).any(|w| {
        let faces = &edges[&(w[0].min(w[1]), w[0].max(w[1]))];
        let face = |i: usize| (labels[i].0, labels[i].1, labels[i].2);
        faces.len() != 2 || face(faces[0]) != face(faces[1])
    })).collect();
    let mut pinned = vec![false; quads.positions.len()];
    let mut loose = vec![false; quads.positions.len()];
    for (points, &real) in quads.arcs.iter().zip(&real) {
        points.iter().for_each(|&p| if real { pinned[p as usize] = true } else { loose[p as usize] = true });
    }
    eprintln!("  {} of {} arcs are real borders", real.iter().filter(|r| **r).count(), arcs.len());
    // Corner angles: mean distance from a right angle, and the share of quads with a corner under 30 or over 150.
    let angles = |q: &fill::Quads| {
        let (mut off, mut bad) = (0.0, 0);
        for f in &q.quads {
            let a = [0, 1, 2, 3].map(|k| {
                let [p, n, b] = [k, k + 1, k + 3].map(|j| q.positions[f[j % 4] as usize]);
                dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees()
            });
            off += a.iter().map(|x| (x - 90.0).abs()).sum::<f64>() / 4.0;
            bad += a.iter().any(|&x| !(30.0..=150.0).contains(&x)) as usize;
        }
        let count = q.quads.len().max(1) as f64;
        (off / count, 100.0 * bad as f64 / count)
    };
    let (off, bad) = angles(&quads);
    eprintln!("  before smoothing: {off:.1} degrees from square on average, {bad:.1}% bad quads");
    let rounds = std::env::var("NOISER_LAYOUT_SMOOTH").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
    // NOISER_LAYOUT_FIX=1: fewer bad quads for less straight loops (docs/shape-quads-plan.md, M3 log).
    let fix = std::env::var("NOISER_LAYOUT_FIX").is_ok_and(|v| v == "1");
    let rails: Vec<usize> = (0..arcs.len()).filter(|&a| real[a]).collect();
    quads.smooth(&pinned, &rails, rounds, fix, &|p| unit(gradient(&distance, p, target * 1e-3)), &|p| distance(p).map_or(0.0, f64::abs) / target);
    let (off, bad) = angles(&quads);
    eprintln!("  after {rounds} rounds: {off:.1} degrees from square on average, {bad:.1}% bad quads");
    let done: HashSet<u32> = ids.iter().zip(&filled).filter(|(_, f)| **f).map(|(&p, _)| p).collect();
    let mut by_sides = BTreeMap::<usize, (usize, usize)>::new();
    shapes.iter().zip(&filled).for_each(|(s, &f)| {
        let e = by_sides.entry(s.len()).or_default();
        e.0 += f as usize;
        e.1 += 1;
    });
    let covered = patch.iter().filter(|p| done.contains(p)).count();
    eprintln!("  filled {} of {} patches ({:.1}% of triangles) with {} quads; filled/all by sides {by_sides:?}; {} arcs", done.len(), members.len(), 100.0 * covered as f64 / patch.len() as f64, quads.quads.len(), arcs.len());
    let every = || quads.quads.iter().map(|q| q.to_vec()).chain(quads.triangles.iter().map(|t| t.to_vec()));
    let twice = every().filter(|q| (0..q.len()).any(|k| q[k + 1..].contains(&q[k]))).count();
    let same: BTreeSet<Vec<u32>> = every().map(|mut q| {
        q.sort();
        q
    }).collect();
    eprintln!("  {twice} faces with a point twice, {} faces doubled", every().count() - same.len());
    // The scoreboard line (tools/shape_quads_scoreboard.py), all measured on the quad mesh itself.
    let faces: Vec<Vec<u32>> = quads.quads.iter().map(|q| q.to_vec()).chain(quads.triangles.iter().map(|t| t.to_vec())).collect();
    let (open, many, one_way) = edge_defects(&faces);
    eprintln!("  {one_way} edges walked twice the same way");
    let (flipped, irregular, dist_mean, dist_max) = quad_scores(&quads.positions, &faces, &distance, target);
    let bends = bends(&quads.positions, &faces);
    let turned = bends.iter().map(|b| b.1).sum::<f64>() / bends.len().max(1) as f64;
    let wobbly = 100.0 * bends.iter().filter(|b| b.1 > 20.0).count() as f64 / bends.len().max(1) as f64;
    let share = 100.0 * faces.iter().filter(|f| f.len() == 3).count() as f64 / faces.len().max(1) as f64;
    eprintln!(
        "SCORE bend={turned:.2} bent={wobbly:.2} tris={share:.2} filled={} patches={} quads={} open={open} multi={many} flipped={flipped} corner={off:.2} bad={bad:.2} irregular={irregular} dist_mean={dist_mean:.4} dist_max={dist_max:.4}",
        done.len(), members.len(), faces.len()
    );
    if let Ok(out) = std::env::var("NOISER_QUAD_PNG") {
        // The quads with their edges, and what is left unfilled as red triangles.
        let mut positions = quads.positions.clone();
        let mut faces: Vec<Vec<u32>> = every().collect();
        let base = positions.len() as u32;
        positions.extend(&v);
        faces.extend(triangles.iter().zip(&patch).filter(|(_, p)| !done.contains(p)).map(|(t, _)| t.map(|i| i + base).to_vec()));
        let (count, all) = (quads.quads.len(), quads.quads.len() + quads.triangles.len());
        let lines: HashSet<(u32, u32)> = every().flat_map(|q| (0..q.len()).map(move |k| (q[k].min(q[(k + 1) % q.len()]), q[k].max(q[(k + 1) % q.len()])))).collect();
        let mesh = PolyMesh { positions: positions.iter().map(|p| p.map(|x| x as f32)).collect(), faces, ..Default::default() };
        let paint = |i: usize| if i < count { [0.85, 0.85, 0.85] } else if i < all { [0.95, 0.65, 0.1] } else { [0.85, 0.15, 0.1] };
        for (n, yaw) in [0.45f32, 2.0].into_iter().enumerate() {
            painted(&mesh, &format!("{out}q{n}.png"), yaw, Some(&paint), &lines);
        }
    }
    if let Ok(out) = std::env::var("NOISER_QUAD_PNG") {
        let mesh = PolyMesh { positions: v.iter().map(|p| p.map(|x| x as f32)).collect(), faces: triangles.iter().map(|t| t.to_vec()).collect(), ..Default::default() };
        let mut members: HashMap<u32, Vec<usize>> = HashMap::default();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let bad: HashSet<u32> = members.iter().filter(|(_, f)| !layout.corners(&patch, f).is_some_and(|c| (3..=6).contains(&c))).map(|(&p, _)| p).collect();
        let show_bad = std::env::var_os("NOISER_LAYOUT_SHOW_BAD").is_some();
        let paint = |i: usize| {
            if show_bad {
                let shade = (patch[i].wrapping_mul(2654435761) >> 24) as f32 / 255.0;
                return if bad.contains(&patch[i]) { [0.55 + 0.4 * shade, 0.1, 0.05] } else { [0.45 + 0.4 * shade; 3] };
            }
            let h = (patch[i].wrapping_mul(2654435761) >> 8).to_le_bytes();
            [0, 1, 2].map(|c| 0.35 + 0.65 * h[c] as f32 / 255.0)
        };
        for (n, yaw) in [0.45f32, 2.0].into_iter().enumerate() {
            painted(&mesh, &format!("{out}{n}.png"), yaw, Some(&paint), &HashSet::default());
        }
    }
}

/// The point of the triangle nearest `p`.
fn on_triangle(p: V3, a: V3, b: V3, c: V3) -> V3 {
    let normal = unit(cross(sub(b, a), sub(c, a)));
    let flat = sub(p, mul(normal, dot(sub(p, a), normal)));
    let sides = [(a, b), (b, c), (c, a)];
    if sides.iter().all(|&(x, y)| dot(cross(sub(y, x), sub(flat, x)), normal) >= 0.0) {
        return flat;
    }
    sides.map(|(x, y)| {
        let along = sub(y, x);
        add(x, mul(along, (dot(sub(p, x), along) / dot(along, along).max(1e-30)).clamp(0.0, 1.0)))
    }).into_iter().min_by(|x, y| len(sub(*x, p)).total_cmp(&len(sub(*y, p)))).unwrap()
}

#[test]
fn the_nearest_point_of_a_triangle() {
    let [a, b, c] = [[0.0; 3], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]];
    assert_eq!(on_triangle([0.5, 0.5, 3.0], a, b, c), [0.5, 0.5, 0.0]);
    assert_eq!(on_triangle([1.0, -1.0, 0.0], a, b, c), [1.0, 0.0, 0.0]);
    assert_eq!(on_triangle([-1.0, -1.0, 0.0], a, b, c), a);
}

/// At every point with four edges and four faces, how many degrees each of its two lines turns there, seen in the
/// surface's own plane: (the point, the turn).
fn bends(positions: &[V3], faces: &[Vec<u32>]) -> Vec<(u32, f64)> {
    let mut around: BTreeMap<u32, Vec<&Vec<u32>>> = BTreeMap::new();
    faces.iter().for_each(|f| f.iter().for_each(|&a| around.entry(a).or_default().push(f)));
    let mut out = Vec::new();
    for (&a, faces) in &around {
        let near: BTreeSet<u32> = faces.iter().flat_map(|f| {
            let k = f.iter().position(|&b| b == a).unwrap();
            [f[(k + 1) % f.len()], f[(k + f.len() - 1) % f.len()]]
        }).collect();
        if near.len() != 4 || faces.len() != 4 {
            continue;
        }
        let at = |i: u32| positions[i as usize];
        let normal = unit(faces.iter().fold([0.0; 3], |n, f| add(n, unit((0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(f[k]), at(f[(k + 1) % f.len()]))))))));
        let flat = |b: u32| {
            let d = sub(at(b), at(a));
            unit(sub(d, mul(normal, dot(d, normal))))
        };
        let near: Vec<u32> = near.into_iter().collect();
        // Opposite: no quad has both.
        for (i, &b) in near.iter().enumerate() {
            for &c in near[i + 1..].iter().filter(|&&c| !faces.iter().any(|f| f.contains(&b) && f.contains(&c))) {
                out.push((a, 180.0 - dot(flat(b), flat(c)).clamp(-1.0, 1.0).acos().to_degrees()));
            }
        }
    }
    out
}

#[test]
fn the_lines_of_a_grid_bend_only_where_it_is_pushed() {
    let mut positions: Vec<V3> = (0..9).map(|i| [(i % 3) as f64, (i / 3) as f64, 0.0]).collect();
    let faces: Vec<Vec<u32>> = [0, 1, 3, 4].map(|a| vec![a, a + 1, a + 4, a + 3]).to_vec();
    assert!(bends(&positions, &faces).iter().all(|b| b.1 < 1e-5) && bends(&positions, &faces).len() == 2);
    positions[4] = [2.0, 1.0, 0.0];
    positions[3] = [0.0, 0.0, 0.0];
    assert!(bends(&positions, &faces).iter().any(|b| b.1 > 20.0));
}

/// Quads whose normal goes against the distance's gradient, points without exactly 4 edges, and the mean and largest
/// distance to the surface of face centres and edge middles, in quads of side `size`.
fn quad_scores(positions: &[V3], faces: &[Vec<u32>], distance: &dyn Fn(V3) -> Option<f64>, size: f64) -> (usize, usize, f64, f64) {
    let edges: BTreeSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
    let mut valence: BTreeMap<u32, usize> = BTreeMap::new();
    edges.iter().for_each(|&(a, b)| [a, b].iter().for_each(|&v| *valence.entry(v).or_default() += 1));
    let mut off: Vec<V3> = edges.iter().map(|&(a, b)| mul(add(positions[a as usize], positions[b as usize]), 0.5)).collect();
    let mut flipped = 0;
    for f in faces {
        let at = |k: usize| positions[f[k % f.len()] as usize];
        let normal = (0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))));
        let middle = mul((0..f.len()).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / f.len() as f64);
        flipped += (dot(normal, gradient(distance, middle, size * 1e-3)) < 0.0) as usize;
        off.push(middle);
    }
    let off: Vec<f64> = off.into_iter().map(|p| distance(p).map_or(0.0, f64::abs) / size).collect();
    let mean = off.iter().sum::<f64>() / off.len().max(1) as f64;
    (flipped, valence.values().filter(|&&n| n != 4).count(), mean, off.into_iter().fold(0.0, f64::max))
}

#[test]
fn a_flat_square_of_quads_scores_its_turned_one_and_its_height() {
    // Two by two quads in the z = 0 plane, lifted by 0.5, the last one wound the other way.
    let positions: Vec<V3> = (0..9).map(|i| [(i % 3) as f64, (i / 3) as f64, 0.5]).collect();
    let mut faces: Vec<Vec<u32>> = [0, 1, 3, 4].map(|a| vec![a, a + 1, a + 4, a + 3]).to_vec();
    faces[3].reverse();
    let (flipped, irregular, mean, max) = quad_scores(&positions, &faces, &|p| Some(p[2]), 1.0);
    assert_eq!((flipped, irregular), (1, 8));
    assert!((mean - 0.5).abs() < 1e-9 && (max - 0.5).abs() < 1e-9);
}

#[test]
#[ignore = "reads an OBJ named by NOISER_OBJ"]
fn picture_of_an_obj() {
    let Ok(path) = std::env::var("NOISER_OBJ") else { return };
    let (mut positions, mut faces) = (Vec::new(), Vec::<Vec<u32>>::new());
    for line in std::fs::read_to_string(&path).unwrap().lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let p: Vec<f32> = words.take(3).map(|w| w.parse().unwrap()).collect();
                positions.push([p[0], p[1], p[2]]);
            }
            Some("f") => faces.push(words.map(|w| w.split('/').next().unwrap().parse::<u32>().unwrap() - 1).collect()),
            _ => {}
        }
    }
    let mut sides: HashMap<(u32, u32), usize> = HashMap::default();
    for f in &faces {
        for k in 0..f.len() {
            let (a, b) = (f[k], f[(k + 1) % f.len()]);
            *sides.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut valence: HashMap<u32, usize> = HashMap::default();
    sides.keys().for_each(|&(a, b)| [a, b].iter().for_each(|&v| *valence.entry(v).or_default() += 1));
    let count = |n: usize| sides.values().filter(|&&c| c == n).count();
    eprintln!("{} faces, {} of them quads; open sides {}, sides on 3+ faces {}; irregular points {}", faces.len(), faces.iter().filter(|f| f.len() == 4).count(), count(1), sides.values().filter(|&&c| c > 2).count(), valence.values().filter(|&&n| n != 4).count());
    // NOISER_SHARP: draw only the feature lines of that file instead of every edge.
    let lines: HashSet<(u32, u32)> = match std::env::var("NOISER_SHARP") {
        Ok(sharp) => std::fs::read_to_string(sharp).unwrap().lines().skip(1).filter_map(|l| {
            let n: Vec<usize> = l.split(',').filter_map(|w| w.parse().ok()).collect();
            (n.len() == 3).then(|| {
                let (a, b) = (faces[n[1]][n[2]], faces[n[1]][(n[2] + 1) % 3]);
                (a.min(b), a.max(b))
            })
        }).collect(),
        Err(_) => sides.keys().copied().collect(),
    };
    let mesh = PolyMesh { positions, faces, ..Default::default() };
    let paint = |_: usize| [0.85, 0.85, 0.85];
    painted(&mesh, &format!("{path}.png"), 0.45, Some(&paint), &lines);
}

/// Collapses sides shorter than `short` where that keeps the mesh a manifold and leaves the feature lines in place.
fn collapse_short(v: &[V3], triangles: &[[u32; 3]], mut sharp: HashSet<(u32, u32)>, short: f64) -> (Vec<V3>, Vec<[u32; 3]>, HashSet<(u32, u32)>) {
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let mut t = triangles.to_vec();
    let mut alive = vec![true; t.len()];
    let mut around = vec![Vec::new(); v.len()];
    t.iter().enumerate().for_each(|(i, f)| f.iter().for_each(|&a| around[a as usize].push(i)));
    let mut on = vec![0usize; v.len()];
    sharp.iter().for_each(|&(a, b)| [a, b].iter().for_each(|&x| on[x as usize] += 1));
    let mut candidates: Vec<(f64, u32, u32)> = edges_of(&t).keys().map(|&(a, b)| (len(sub(v[a as usize], v[b as usize])), a, b)).filter(|c| c.0 < short).collect();
    candidates.sort_by(|x, y| x.0.total_cmp(&y.0).then((x.1, x.2).cmp(&(y.1, y.2))));
    for (_, a, b) in candidates {
        // A point may go if it is on no feature line, or slides along one through it.
        let free = |x: u32| on[x as usize] == 0 || (on[x as usize] == 2 && sharp.contains(&key(a, b)));
        let (keep, go) = if free(b) { (a, b) } else if free(a) { (b, a) } else { continue };
        let near = |x: u32, t: &[[u32; 3]]| around[x as usize].iter().flat_map(|&i| t[i]).filter(|&y| y != x).collect::<BTreeSet<u32>>();
        let (nk, ng) = (near(keep, &t), near(go, &t));
        if !nk.contains(&go) || nk.intersection(&ng).count() != 2 {
            continue;
        }
        let normal = |f: [u32; 3]| cross(sub(v[f[1] as usize], v[f[0] as usize]), sub(v[f[2] as usize], v[f[0] as usize]));
        if around[go as usize].iter().filter(|&&i| !t[i].contains(&keep)).any(|&i| dot(unit(normal(t[i])), unit(normal(t[i].map(|c| if c == go { keep } else { c })))) < 0.5) {
            continue;
        }
        for &y in &ng {
            if sharp.remove(&key(go, y)) {
                on[go as usize] -= 1;
                on[y as usize] -= 1;
                if y != keep && sharp.insert(key(keep, y)) {
                    on[keep as usize] += 1;
                    on[y as usize] += 1;
                }
            }
        }
        for i in std::mem::take(&mut around[go as usize]) {
            if t[i].contains(&keep) {
                alive[i] = false;
                for c in t[i] {
                    around[c as usize].retain(|&j| j != i);
                }
            } else {
                t[i] = t[i].map(|c| if c == go { keep } else { c });
                around[keep as usize].push(i);
            }
        }
    }
    let mut new = vec![u32::MAX; v.len()];
    let mut points = Vec::new();
    let t: Vec<[u32; 3]> = t.iter().zip(&alive).filter(|(_, a)| **a).map(|(f, _)| f.map(|c| {
        if new[c as usize] == u32::MAX {
            new[c as usize] = points.len() as u32;
            points.push(v[c as usize]);
        }
        new[c as usize]
    })).collect();
    let sharp = sharp.into_iter().map(|(a, b)| key(new[a as usize], new[b as usize])).collect();
    (points, t, sharp)
}
