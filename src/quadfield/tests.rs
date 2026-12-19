use super::*;
use super::crease;
use crate::polymesh::PolyMesh;
use std::collections::{BTreeMap, BTreeSet};

use super::patches::*;
// Fixed hash keys: iteration order reaches the patch numbering, so the same file must walk the same way every run.
type Fixed = std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>;
pub(super) type HashMap<K, V> = std::collections::HashMap<K, V, Fixed>;
pub(super) type HashSet<K> = std::collections::HashSet<K, Fixed>;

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

/// Colours of single edges for `painted` (the provenance picture): an edge listed here is drawn thick in its colour.
static INK: std::sync::Mutex<Option<HashMap<(u32, u32), [u8; 3]>>> = std::sync::Mutex::new(None);

/// A flat-shaded picture with the edges drawn, seen a little from the side and above (file axes, y up).
fn picture(mesh: &PolyMesh, path: &str) {
    painted(mesh, path, 0.45, None, &HashSet::default());
}

/// `picture` from a chosen side; with `paint`, faces take its colours and no edges are drawn.
pub(super) fn painted(mesh: &PolyMesh, path: &str, yaw: f32, paint: Option<&dyn Fn(usize) -> [f32; 3]>, lines: &HashSet<(u32, u32)>) {
    // GEODE_PNG_SIZE: a larger picture, to look closely at a part.
    let size: u32 = std::env::var("GEODE_PNG_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(1400);
    // GEODE_PITCH: how far the view looks down (radians, 0.35 by default; 1.57 is from above).
    // GEODE_FOCUS=x,y,z,r: only the faces with a corner within r of the point (file axes), filling the picture; the
    // yaw then comes from GEODE_FOCUS_YAW (radians) when set.
    let focus: Vec<f32> = std::env::var("GEODE_FOCUS").unwrap_or_default().split(',').filter_map(|v| v.parse().ok()).collect();
    let yaw = if focus.len() == 4 { std::env::var("GEODE_FOCUS_YAW").ok().and_then(|v| v.parse().ok()).unwrap_or(yaw) } else { yaw };
    let turn = |q: [f32; 3]| {
        let (s, c) = yaw.sin_cos();
        let (x, z) = (c * q[0] + s * q[2], -s * q[0] + c * q[2]);
        let (s, c) = std::env::var("GEODE_PITCH").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.35).sin_cos();
        [x, c * q[1] - s * z, s * q[1] + c * z]
    };
    let near = |q: [f32; 3]| focus.len() != 4 || ((q[0] - focus[0]).powi(2) + (q[1] - focus[1]).powi(2) + (q[2] - focus[2]).powi(2)).sqrt() < focus[3];
    let kept: Vec<bool> = mesh.faces.iter().map(|f| f.iter().any(|&v| near(mesh.positions[v as usize]))).collect();
    let p: Vec<[f32; 3]> = mesh.positions.iter().map(|&p| turn(p)).collect();
    let shown: Vec<usize> = mesh.faces.iter().enumerate().filter(|(i, _)| kept[*i]).flat_map(|(_, f)| f.iter().map(|&v| v as usize)).collect();
    let low = [0, 1].map(|a| shown.iter().map(|&v| p[v][a]).fold(f32::MAX, f32::min));
    let high = [0, 1].map(|a| shown.iter().map(|&v| p[v][a]).fold(f32::MIN, f32::max));
    let zoom = (size - 40) as f32 / (high[0] - low[0]).max(high[1] - low[1]);
    let screen = |v: u32| {
        let q = p[v as usize];
        [size as f32 / 2.0 + (q[0] - (low[0] + high[0]) / 2.0) * zoom, size as f32 / 2.0 - (q[1] - (low[1] + high[1]) / 2.0) * zoom]
    };
    let mut order: Vec<(f32, usize)> = mesh.faces.iter().enumerate().filter(|(i, _)| kept[*i]).map(|(i, f)| (f.iter().map(|&v| p[v as usize][2]).sum::<f32>() / f.len() as f32, i)).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut image = image::RgbImage::from_pixel(size, size, image::Rgb([40, 40, 45]));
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
        let bound = |a: usize, f: fn(f32, f32) -> f32, start: f32| corners.iter().map(|c| c[a]).fold(start, f).clamp(0.0, (size - 1) as f32) as u32;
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
            let ink = INK.lock().unwrap().as_ref().and_then(|m| m.get(&(i0.min(i1), i0.max(i1))).copied());
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let (x, y) = ((a[0] + t * (b[0] - a[0])) as u32, (a[1] + t * (b[1] - a[1])) as u32);
                if x < size && y < size {
                    image.put_pixel(x, y, image::Rgb(ink.unwrap_or([10, 10, 10])));
                    if ink.is_some() && x + 1 < size && y + 1 < size {
                        image.put_pixel(x + 1, y, image::Rgb(ink.unwrap()));
                        image.put_pixel(x, y + 1, image::Rgb(ink.unwrap()));
                    }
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

/// GEODE_SDF, GEODE_QUAD_EDGE, GEODE_QUAD_PURE=1, GEODE_QUAD_GUIDED=0, GEODE_QUAD_OUT (OBJ), GEODE_QUAD_PNG. Measures what the OutMesh
/// node would write.
#[test]
#[ignore = "reads a file named by GEODE_SDF"]
fn field_spike_a_file() {
    let Ok(path) = std::env::var("GEODE_SDF") else { return };
    let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
    let edge: f64 = std::env::var("GEODE_QUAD_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.15);
    let pure = std::env::var("GEODE_QUAD_PURE").is_ok_and(|v| v == "1");
    let guided = std::env::var("GEODE_QUAD_GUIDED").is_ok_and(|v| v == "1");
    let t0 = std::time::Instant::now();
    let raw = match mesh_file(&file, edge, "", pure, guided, std::env::var("GEODE_QUAD_PATCHDIR").is_ok_and(|v| v == "1"), &|p| p, &mut |line| eprintln!("{line}"), &|_| {}) {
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
    if let Ok(out) = std::env::var("GEODE_QUAD_OUT") {
        poly.write_obj(std::path::Path::new(&out)).unwrap();
    }
    if let Ok(out) = std::env::var("GEODE_QUAD_PNG") {
        picture(&poly, &out);
    }
}

/// GEODE_SDF, GEODE_QUAD_PNG: the orientation field of the file as small crosses, its singular triangles in orange.
#[test]
#[ignore = "reads a file named by GEODE_SDF"]
fn field_picture_of_a_file() {
    let (Ok(path), Ok(out)) = (std::env::var("GEODE_SDF"), std::env::var("GEODE_QUAD_PNG")) else { return };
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
/// run there, not only between the solves. GEODE_SDF, GEODE_QUAD_EDGE.
#[test]
#[ignore = "sets the process-wide cancel flag"]
fn cancel_stops_at_every_stage() {
    use std::sync::atomic::Ordering::Relaxed;
    let Ok(path) = std::env::var("GEODE_SDF") else { return };
    let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
    let edge: f64 = std::env::var("GEODE_QUAD_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.02);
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

/// A lattice spacing that narrows with a waist keeps its loops whole (GEODE_QUAD_PNG: pictures, "0" and "1" appended).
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
        if let Ok(out) = std::env::var("GEODE_QUAD_PNG") {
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

/// GEODE_SDF, GEODE_QUAD_PNG (prefix): runs the shape patch pipeline (`patches.rs`) on a file and scores the result.
#[test]
#[ignore = "reads a file named by GEODE_SDF"]
fn patch_layout_of_a_file() {
    let Ok(path) = std::env::var("GEODE_SDF") else { return };
    let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
    fn var<T: std::str::FromStr>(name: &str) -> Option<T> {
        std::env::var(name).ok().and_then(|v| v.parse().ok())
    }
    let d = Options::default();
    let options = Options {
        // As the node gets it: from an f32.
        edge: var::<f32>("GEODE_LAYOUT_EDGE").map(f64::from),
        quads: var("GEODE_LAYOUT_QUADS").unwrap_or(d.quads),
        resolution: var("GEODE_RES").unwrap_or(d.resolution),
        decimate: var("GEODE_LAYOUT_DECIMATE"),
        relax: var("GEODE_LAYOUT_RELAX").unwrap_or(d.relax),
        thin: var("GEODE_LAYOUT_THIN").unwrap_or(d.thin),
        chunk: var("GEODE_LAYOUT_CHUNK").unwrap_or(d.chunk),
        tris: var("GEODE_LAYOUT_TRIS").unwrap_or(d.tris),
        rounds: var("GEODE_LAYOUT_SMOOTH").unwrap_or(d.rounds),
        relax_rounds: var("GEODE_LAYOUT_RELAX_ROUNDS").unwrap_or(d.relax_rounds),
        primitives: std::env::var_os("GEODE_LAYOUT_PRIMITIVES").is_some(),
        no_split: std::env::var_os("GEODE_LAYOUT_NO_SPLIT").is_some(),
        patches_only: std::env::var_os("GEODE_LAYOUT_PATCHES_ONLY").is_some() || std::env::var_os("GEODE_LAYOUT_ONLY").is_some(),
        strips: var::<u8>("GEODE_LAYOUT_STRIPS").map_or(d.strips, |v| v != 0),
        show_bad: std::env::var_os("GEODE_LAYOUT_SHOW_BAD").is_some(),
        join: std::env::var("GEODE_LAYOUT_JOIN").is_ok_and(|v| v == "1"),
        diagnose: std::env::var_os("GEODE_LAYOUT_DIAG").is_some(),
        tile_fill: std::env::var("GEODE_TILE_FILL").map_or(d.tile_fill, |v| v != "0"),
        simple: std::env::var("GEODE_LAYOUT_FILL").map_or(d.simple, |v| match v.as_str() { "ring" => 1, "span" => 2, "cut" => 3, "rules" => 4, _ => 0 }),
        mirror: Vec::new(),
    };
    let mut fields: Vec<_> = crate::sdf_model::layer_fields(&file).into_iter().filter(|f| !f.hidden).collect();
    // Measured against the surface the mesher made: its Shell walls as thick as it meshed them.
    if let Some(least) = crate::sdf_mesh::thinnest_meshable_wall(&fields) {
        fields.iter_mut().for_each(|f| _ = f.thicken_shells(least));
    }
    let distance = |p: V3| fields.iter().filter_map(|f| f.distance(p)).reduce(f64::min);
    // For QuadWild (GEODE_LAYOUT_EXPORT): a closed, even mesh, and as its feature lines the sides where the owning
    // primitive or face changes and the surface really turns there (not across a smooth blend).
    let mut export = |v: &[V3], triangles: &[[u32; 3]], labels: &[Label], size: f64| {
        let Ok(out) = std::env::var("GEODE_LAYOUT_EXPORT") else { return false };
        let on_surface = |p: V3| project_safe(&distance, p, size * 1e-2);
        let edges = edges_of(triangles);
        use std::fmt::Write;
        let face = |i: usize| (labels[i].0, labels[i].1, labels[i].2);
        let borders: Vec<(u32, u32)> = edges.iter().filter(|(_, f)| f.len() == 2 && face(f[0]) != face(f[1])).map(|(&e, _)| e).collect();
        let sharp: HashSet<(u32, u32)> = borders.par_iter().copied().filter(|&(a, b)| {
            std::env::var_os("GEODE_LAYOUT_ALL_BORDERS").is_some() || crease::find(&distance, on_surface(mul(add(v[a as usize], v[b as usize]), 0.5)), 2.0 * size).is_some()
        }).collect();
        let (v, triangles, sharp) = collapse_short(v, triangles, sharp, 0.35 * size);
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
        true
    };
    let note = |line: &str| eprintln!("{line}");
    let Some(made) = super::patches::run(&file, "", &options, &mut export, &note, &|_| {}).unwrap() else { return };
    let Patched { v, triangles, patch, done, patches, positions: positions_of_quads, faces, quads, target, corner: off, bad, size, curved: _, corners: _, spans, face_patch: _ } = made;
    let every = || faces.iter().cloned();
    let twice = every().filter(|q| (0..q.len()).any(|k| q[k + 1..].contains(&q[k]))).count();
    let same: BTreeSet<Vec<u32>> = every().map(|mut q| {
        q.sort();
        q
    }).collect();
    eprintln!("  {twice} faces with a point twice, {} faces doubled", every().count() - same.len());
    // The scoreboard line (tools/shape_quads_scoreboard.py), all measured on the quad mesh itself.
    let (open, many, one_way) = edge_defects(&faces);
    eprintln!("  {one_way} edges walked twice the same way");
    let (flipped, irregular, dist_mean, dist_max) = quad_scores(&positions_of_quads, &faces, &distance, target);
    let bends = bends(&positions_of_quads, &faces);
    let turned = bends.iter().map(|b| b.1).sum::<f64>() / bends.len().max(1) as f64;
    let wobbly = 100.0 * bends.iter().filter(|b| b.1 > 20.0).count() as f64 / bends.len().max(1) as f64;
    {
        // Bend by the number of edges to the nearest irregular point.
        let mut valence: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for f in &faces {
            for k in 0..f.len() {
                let (a, b) = (f[k], f[(k + 1) % f.len()]);
                valence.entry(a).or_default().insert(b);
                valence.entry(b).or_default().insert(a);
            }
        }
        let mut dist: BTreeMap<u32, usize> = valence.iter().filter(|(_, n)| n.len() != 4).map(|(&a, _)| (a, 0)).collect();
        let mut frontier: Vec<u32> = dist.keys().copied().collect();
        for d in 1..=4 {
            let mut next = Vec::new();
            for a in frontier {
                for &b in &valence[&a] {
                    if !dist.contains_key(&b) {
                        dist.insert(b, d);
                        next.push(b);
                    }
                }
            }
            frontier = next;
        }
        let mut table = [[0usize; 2]; 6];
        for &(a, turn) in &bends {
            let d = dist.get(&a).copied().unwrap_or(5);
            table[d][0] += 1;
            table[d][1] += (turn > 20.0) as usize;
        }
        eprintln!("BENDDIST (points, bent) by edges from an irregular point 0..4,far: {table:?}");
    }
    let share = 100.0 * faces.iter().filter(|f| f.len() == 3).count() as f64 / faces.len().max(1) as f64;
    eprintln!(
        "SCORE bend={turned:.2} bent={wobbly:.2} tris={share:.2} filled={} patches={} quads={} open={open} multi={many} flipped={flipped} corner={off:.2} bad={bad:.2} irregular={irregular} dist_mean={dist_mean:.4} dist_max={dist_max:.4}",
        done.len(), patches, faces.len()
    );
    if options.diagnose {
        let mut count: HashMap<(u32, u32), Vec<usize>> = HashMap::default();
        for (i, f) in faces.iter().enumerate() {
            for k in 0..f.len() {
                let (a, b) = (f[k], f[(k + 1) % f.len()]);
                count.entry((a.min(b), a.max(b))).or_default().push(i);
            }
        }
        let mut owners = BTreeSet::new();
        for (&(a, b), on) in &count {
            if on.len() == 1 {
                let id = spans.iter().find(|s| (s.2..s.3).contains(&on[0])).map(|s| s.0);
                owners.insert(id);
            }
        }
        eprintln!("DIAG open edges belong to patches {owners:?}");
    }
    {
        // Shortest edges against the wanted length (night-1209 phase 1: short sides given two segments).
        let edges: BTreeSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
        let mut ratio: Vec<f64> = edges.iter().map(|&(a, b)| len(sub(positions_of_quads[a as usize], positions_of_quads[b as usize])) / target).collect();
        ratio.sort_by(f64::total_cmp);
        let at = |q: f64| ratio.get(((ratio.len().max(1) - 1) as f64 * q) as usize).copied().unwrap_or(0.0);
        eprintln!("EDGES min={:.3} p1={:.3} p5={:.3} under_half={}", at(0.0), at(0.01), at(0.05), ratio.iter().filter(|&&r| r < 0.5).count());
    }
    let (crossing, folded, crossing_faces) = overlaps(&positions_of_quads, &faces, target);
    eprintln!("OVERLAP crossing_pairs={crossing} folded_edges={folded} faces_in_crossings={}", crossing_faces.len());
    if std::env::var_os("GEODE_CROSS_DETAIL").is_some() {
        let owner = |i: usize| spans.iter().find(|s| (s.2..s.3).contains(&i)).map_or(0, |s| s.0);
        let mut users: HashMap<u32, HashSet<u32>> = HashMap::default();
        faces.iter().enumerate().for_each(|(i, f)| f.iter().for_each(|&v| { users.entry(v).or_default().insert(owner(i)); }));
        for (a, b) in overlap_lists(&positions_of_quads, &faces, target).0 {
            for i in [a, b] {
                let ps: Vec<String> = faces[i].iter().map(|&v| format!("{}{:.3?}", if users[&v].len() > 1 { "B" } else { "i" }, positions_of_quads[v as usize])).collect();
                eprintln!("CROSS pair=({a},{b}) face={i} patch={} {}", owner(i), ps.join(" "));
            }
        }
    }
    // Mirror symmetry of the quads about each coordinate plane the field itself mirrors about (fill_tests.rs).
    eprintln!("{}", super::fill_tests::symmetry_line(&distance, &positions_of_quads, &faces, &spans.iter().map(|s| (s.2, s.3)).collect::<Vec<_>>(), target));
    if std::env::var_os("GEODE_ATTR").is_some() {
        attribute(&positions_of_quads, &faces, &spans, &distance, target);
    }
    {
        // Which kind of patch the bad, flipped and crossing quads come from: (sides, way) -> (patches, quads, bad, flipped).
        let corner_bad = |f: &Vec<u32>| (0..f.len()).any(|k| {
            let [p, n, b] = [k, k + 1, k + f.len() - 1].map(|j| positions_of_quads[f[j % f.len()] as usize]);
            !(30.0..=150.0).contains(&dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees())
        });
        let turned = |f: &Vec<u32>| {
            let at = |k: usize| positions_of_quads[f[k % f.len()] as usize];
            let normal = (0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))));
            let middle = mul((0..f.len()).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / f.len() as f64);
            dot(normal, gradient(&distance, middle, target * 1e-3)) < 0.0
        };
        let mut by_kind: BTreeMap<(usize, Option<usize>), [usize; 4]> = BTreeMap::new();
        let mut worst: Vec<(f64, u32, usize, usize)> = Vec::new();
        for &(id, sides, first, end, way) in &spans {
            let e = by_kind.entry((sides, way)).or_default();
            e[0] += 1;
            let (mut bad_here, mut flipped_here) = (0, 0);
            for f in &faces[first..end] {
                e[1] += 1;
                bad_here += corner_bad(f) as usize;
                flipped_here += turned(f) as usize;
            }
            if std::env::var_os("GEODE_DBG_PATCH").is_some() {
                let devs: Vec<f64> = faces[first..end].iter().flat_map(|f| (0..f.len()).map(|k| {
                    let [p, n, b] = [k, k + 1, k + f.len() - 1].map(|j| positions_of_quads[f[j % f.len()] as usize]);
                    (dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees() - 90.0).abs()
                }).collect::<Vec<_>>()).collect();
                let mean = devs.iter().sum::<f64>() / devs.len().max(1) as f64;
                let max = devs.iter().cloned().fold(0.0, f64::max);
                eprintln!("PSHEAR patch={id} sides={sides} quads={} mean={mean:.1} max={max:.1}", end - first);
            }
            e[2] += bad_here;
            e[3] += flipped_here;
            if options.diagnose {
                eprintln!("PATCHBAD patch={id} sides={sides} quads={} bad={bad_here} flipped={flipped_here}", end - first);
            }
            if end > first {
                worst.push(((bad_here + 2 * flipped_here) as f64 / (end - first) as f64, id, sides, end - first));
            }
        }
        for ((sides, way), [n, q, b, f]) in &by_kind {
            eprintln!("KIND sides={sides} way={way:?} patches={n} quads={q} bad={b} ({:.1}%) flipped={f}", 100.0 * *b as f64 / (*q).max(1) as f64);
        }
        worst.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (score, id, sides, count) in worst.iter().take(12) {
            eprintln!("WORST patch={id} sides={sides} quads={count} badness={score:.2}");
        }
        // GEODE_NEAR=x,y,z,r: the patches with a quad within r of the point (mesh frame), with their middles.
        let near: Vec<f64> = std::env::var("GEODE_NEAR").unwrap_or_default().split(',').filter_map(|v| v.parse().ok()).collect();
        if near.len() == 4 {
            let mid = |f: &Vec<u32>| mul(f.iter().fold([0.0; 3], |s, &j| add(s, positions_of_quads[j as usize])), 1.0 / f.len() as f64);
            for &(id, sides, first, end, way) in &spans {
                let here = faces[first..end].iter().filter(|f| len(sub(mid(f), [near[0], near[1], near[2]])) < near[3]).count();
                if here > 0 {
                    let centre = mul(faces[first..end].iter().fold([0.0; 3], |s, f| add(s, mid(f))), 1.0 / (end - first) as f64);
                    let (bad_here, flipped_here) = faces[first..end].iter().fold((0, 0), |(b, f), q| (b + corner_bad(q) as usize, f + turned(q) as usize));
                    eprintln!("NEAR patch={id} sides={sides} way={way:?} quads={} near={here} bad={bad_here} flipped={flipped_here} centre={centre:.3?}", end - first);
                }
            }
        }
    }
    if let Ok(out) = std::env::var("GEODE_QUAD_PNG") {
        // The quads with their edges, and what is left unfilled as red triangles.
        let mut positions = positions_of_quads.clone();
        let faces_for_paint = faces.clone();
        let mut faces = faces.clone();
        let base = positions.len() as u32;
        positions.extend(&v);
        faces.extend(triangles.iter().zip(&patch).filter(|(_, p)| !done.contains(p)).map(|(t, _)| t.map(|i| i + base).to_vec()));
        let (count, all) = (quads, faces.len());
        let lines: HashSet<(u32, u32)> = every().flat_map(|q| (0..q.len()).map(move |k| (q[k].min(q[(k + 1) % q.len()]), q[k].max(q[(k + 1) % q.len()])))).collect();
        let mesh = PolyMesh { positions: positions.iter().map(|p| p.map(|x| x as f32)).collect(), faces, ..Default::default() };
        let defect = |i: usize| -> Option<[f32; 3]> {
            let f = &faces_for_paint[i];
            let at = |k: usize| positions_of_quads[f[k % f.len()] as usize];
            let normal = (0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))));
            let middle = mul((0..f.len()).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / f.len() as f64);
            let turned_over = dot(normal, gradient(&distance, middle, target * 1e-3)) < 0.0;
            let squint = (0..f.len()).any(|k| {
                let [p, n, b] = [k, k + 1, k + f.len() - 1].map(|j| at(j));
                !(30.0..=150.0).contains(&dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees())
            });
            let focus: Option<u32> = std::env::var("GEODE_ATTR_PATCH").ok().and_then(|v| v.parse().ok());
            if focus.is_some_and(|id| spans.iter().any(|s| s.0 == id && (s.2..s.3).contains(&i))) { return Some(if crossing_faces.contains(&i) { [0.9, 0.1, 0.9] } else { [0.1, 0.8, 0.2] }); }
            if focus.is_some() { return None; }
            if crossing_faces.contains(&i) { Some([0.9, 0.1, 0.9]) } else if turned_over { Some([0.1, 0.3, 0.95]) } else if squint { Some([0.9, 0.15, 0.1]) } else { None }
        };
        let shade_defects = std::env::var_os("GEODE_QUAD_DEFECTS").is_some();
        let paint = |i: usize| if i < count { if shade_defects { defect(i).unwrap_or([0.85, 0.85, 0.85]) } else { [0.85, 0.85, 0.85] } } else if i < all { [0.95, 0.65, 0.1] } else { [0.85, 0.15, 0.1] };
        for (n, yaw) in [0.45f32, 2.0].into_iter().enumerate() {
            painted(&mesh, &format!("{out}q{n}.png"), yaw, Some(&paint), &lines);
        }
        // GEODE_CROP=<patch id>: a close view of that patch and its surroundings, seen from above its middle.
        for id in std::env::var("GEODE_CROP").unwrap_or_default().split(',').filter_map(|v| v.parse::<u32>().ok()) {
            let mine: Vec<usize> = spans.iter().filter(|s| s.0 == id).flat_map(|s| s.2..s.3).collect();
            if !mine.is_empty() {
                let mid = |i: usize| mul(faces_for_paint[i].iter().fold([0.0; 3], |s, &j| add(s, positions_of_quads[j as usize])), 1.0 / faces_for_paint[i].len() as f64);
                let centre = mul(mine.iter().fold([0.0; 3], |s, &i| add(s, mid(i))), 1.0 / mine.len() as f64);
                let reach = (2.0 * mine.iter().map(|&i| len(sub(mid(i), centre))).fold(0.0, f64::max)).max(4.0 * target).min(30.0 * target);
                let keep: Vec<usize> = (0..count).filter(|&i| len(sub(mid(i), centre)) < reach).collect();
                let n = unit(gradient(&distance, centre, target * 1e-3));
                let up = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
                let x = unit(cross(up, n));
                let y = cross(n, x);
                // The painter looks along a direction tilted by 0.35 about x; put the surface normal there.
                let (s, c) = (0.35f64.sin(), 0.35f64.cos());
                let to = |p: V3| {
                    let q = sub(p, centre);
                    let (a, b, d) = (dot(q, x), dot(q, y), dot(q, n));
                    [a, c * b + s * d, -s * b + c * d]
                };
                let mut used: Vec<u32> = keep.iter().flat_map(|&i| faces_for_paint[i].iter().copied()).collect();
                used.sort_unstable();
                used.dedup();
                let local = PolyMesh { positions: used.iter().map(|&p| to(positions_of_quads[p as usize]).map(|v| v as f32)).collect(), faces: keep.iter().map(|&i| faces_for_paint[i].iter().map(|p| used.binary_search(p).unwrap() as u32).collect()).collect(), ..Default::default() };
                let shown: HashSet<(u32, u32)> = local.faces.iter().flat_map(|q| (0..q.len()).map(move |k| (q[k].min(q[(k + 1) % q.len()]), q[k].max(q[(k + 1) % q.len()])))).collect();
                let paint_crop = |k: usize| defect(keep[k]).unwrap_or(if mine.contains(&keep[k]) { [1.0; 3] } else { [0.7; 3] });
                painted(&local, &format!("{out}crop{id}.png"), 0.0, Some(&paint_crop), &shown);
            }
        }
    }
    if let (Ok(out), true) = (std::env::var("GEODE_QUAD_PNG"), std::env::var_os("GEODE_PROV").is_some()) {
        // The patches as pale colours, the borders in the colour of what made them (patches/prov.rs: KINDS, INK).
        let lines = super::patches::prov_lines();
        *INK.lock().unwrap() = Some(lines.iter().map(|&(e, k)| (e, super::patches::PROV_INK[k])).collect());
        let mesh = PolyMesh { positions: v.iter().map(|p| p.map(|x| x as f32)).collect(), faces: triangles.iter().map(|t| t.to_vec()).collect(), ..Default::default() };
        let edges: HashSet<(u32, u32)> = lines.iter().map(|l| l.0).collect();
        let paint = |i: usize| {
            let h = (patch[i].wrapping_mul(2654435761) >> 8).to_le_bytes();
            [0, 1, 2].map(|c| 0.75 + 0.25 * h[c] as f32 / 255.0)
        };
        for (n, yaw) in [0.45f32, 2.0].into_iter().enumerate() {
            painted(&mesh, &format!("{out}prov{n}.png"), yaw, Some(&paint), &edges);
        }
        *INK.lock().unwrap() = None;
    }
    if let Ok(out) = std::env::var("GEODE_QUAD_PNG") {
        let mesh = PolyMesh { positions: v.iter().map(|p| p.map(|x| x as f32)).collect(), faces: triangles.iter().map(|t| t.to_vec()).collect(), ..Default::default() };
        let mut members: HashMap<u32, Vec<usize>> = HashMap::default();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let bad: HashSet<u32> = members.iter().filter(|(_, f)| !layout.corners(&patch, f).is_some_and(|c| (3..=6).contains(&c))).map(|(&p, _)| p).collect();
        let show_bad = options.show_bad;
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

/// Pairs of quads that cross each other (their triangles meet while sharing no point), edges where two quads fold back
/// over each other (normals more than 150 degrees apart), and the number of quads in a crossing.
pub(super) fn overlaps(positions: &[V3], faces: &[Vec<u32>], size: f64) -> (usize, usize, HashSet<usize>) {
    let (pairs, folds, crossed) = overlap_lists(positions, faces, size);
    (pairs.len(), folds.len(), crossed)
}

/// The pairs of crossing faces and of folded neighbours themselves.
fn overlap_lists(positions: &[V3], faces: &[Vec<u32>], size: f64) -> (Vec<(usize, usize)>, Vec<(usize, usize)>, HashSet<usize>) {
    let triangles: Vec<([u32; 3], usize)> = faces.iter().enumerate().flat_map(|(i, f)| (1..f.len() - 1).map(move |k| ([f[0], f[k], f[k + 1]], i))).collect();
    let corners = |t: &[u32; 3]| t.map(|i| positions[i as usize]);
    let cell = 2.0 * size;
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::default();
    for (n, (t, _)) in triangles.iter().enumerate() {
        let c = corners(t);
        let low = [0, 1, 2].map(|k| c.iter().map(|p| p[k]).fold(f64::MAX, f64::min));
        let high = [0, 1, 2].map(|k| c.iter().map(|p| p[k]).fold(f64::MIN, f64::max));
        let (a, b) = (low.map(|x| (x / cell).floor() as i64), high.map(|x| (x / cell).floor() as i64));
        for x in a[0]..=b[0] {
            for y in a[1]..=b[1] {
                for z in a[2]..=b[2] {
                    grid.entry([x, y, z]).or_default().push(n);
                }
            }
        }
    }
    // Moller-Trumbore on the segment p to q.
    let hits = |p: V3, q: V3, t: [V3; 3]| {
        let (e1, e2, d) = (sub(t[1], t[0]), sub(t[2], t[0]), sub(q, p));
        let h = cross(d, e2);
        let det = dot(e1, h);
        if det.abs() < 1e-18 {
            return false;
        }
        let s = sub(p, t[0]);
        let u = dot(s, h) / det;
        let r = cross(s, e1);
        let v = dot(d, r) / det;
        let w = dot(e2, r) / det;
        let eps = 1e-6;
        u > eps && v > eps && u + v < 1.0 - eps && w > eps && w < 1.0 - eps
    };
    let mut pairs: HashSet<(usize, usize)> = HashSet::default();
    let mut crossed: HashSet<usize> = HashSet::default();
    for list in grid.values() {
        for (x, &i) in list.iter().enumerate() {
            for &j in &list[x + 1..] {
                let ((a, fa), (b, fb)) = (&triangles[i], &triangles[j]);
                if fa == fb || a.iter().any(|k| b.contains(k)) || pairs.contains(&(i.min(j), i.max(j))) {
                    continue;
                }
                let (ta, tb) = (corners(a), corners(b));
                let crosses = (0..3).any(|k| hits(ta[k], ta[(k + 1) % 3], tb)) || (0..3).any(|k| hits(tb[k], tb[(k + 1) % 3], ta));
                if crosses {
                    pairs.insert((i.min(j), i.max(j)));
                    crossed.insert(*fa);
                    crossed.insert(*fb);
                }
            }
        }
    }
    let normal_of = |f: &Vec<u32>| unit((0..f.len()).fold([0.0; 3], |s, k| add(s, cross(positions[f[k] as usize], positions[f[(k + 1) % f.len()] as usize]))));
    let mut on_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::default();
    for (i, f) in faces.iter().enumerate() {
        for k in 0..f.len() {
            let (a, b) = (f[k], f[(k + 1) % f.len()]);
            on_edge.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    let folded: Vec<(usize, usize)> = on_edge.values().filter(|f| f.len() == 2 && dot(normal_of(&faces[f[0]]), normal_of(&faces[f[1]])) < -0.866).map(|f| (f[0], f[1])).collect();
    let mut pairs: Vec<(usize, usize)> = pairs.into_iter().map(|(i, j)| (triangles[i].1, triangles[j].1)).collect();
    pairs.sort();
    (pairs, folded, crossed)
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
#[ignore = "reads an OBJ named by GEODE_OBJ"]
fn picture_of_an_obj() {
    let Ok(path) = std::env::var("GEODE_OBJ") else { return };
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
    // GEODE_SHARP: draw only the feature lines of that file instead of every edge.
    let lines: HashSet<(u32, u32)> = match std::env::var("GEODE_SHARP") {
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

/// Where the flipped quads, crossing pairs and folded edges come from (GEODE_ATTR=1).
fn attribute(positions: &[V3], faces: &[Vec<u32>], spans: &[(u32, usize, usize, usize, Option<usize>)], distance: &(dyn Fn(V3) -> Option<f64> + Sync), target: f64) {
    let mut owner = vec![u32::MAX; faces.len()];
    let mut size: HashMap<u32, usize> = HashMap::default();
    let mut sides: HashMap<u32, usize> = HashMap::default();
    for &(id, s, a, b, _) in spans {
        (a..b).for_each(|i| owner[i] = id);
        size.insert(id, b - a);
        sides.insert(id, s);
    }
    let mut patches_at: HashMap<u32, BTreeSet<u32>> = HashMap::default();
    for (i, f) in faces.iter().enumerate() {
        f.iter().for_each(|&p| { patches_at.entry(p).or_default().insert(owner[i]); });
    }
    let border = |p: u32| patches_at[&p].len() > 1;
    // Physical width of a patch in quads: twice its area over its border length, over the quad size.
    let mut edge_share: HashMap<u32, f64> = HashMap::default();
    for &(id, _, a, b, _) in spans {
        let mut area = 0.0;
        let mut count: HashMap<(u32, u32), usize> = HashMap::default();
        let mut border_length = 0.0;
        for f in &faces[a..b] {
            let at = |k: usize| positions[f[k % f.len()] as usize];
            area += len((0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))))) / 2.0;
            for k in 0..f.len() {
                let (p, q) = (f[k], f[(k + 1) % f.len()]);
                *count.entry((p.min(q), p.max(q))).or_default() += 1;
            }
        }
        for (&(p, q), &n) in &count {
            if n == 1 {
                border_length += len(sub(positions[p as usize], positions[q as usize]));
            }
        }
        edge_share.insert(id, 2.0 * area / border_length.max(1e-9) / target);
    }
    let strip = |id: u32| edge_share.get(&id).is_some_and(|&s| s < 1.0);
    let centre = |f: &Vec<u32>| mul(f.iter().fold([0.0; 3], |s, &p| add(s, positions[p as usize])), 1.0 / f.len() as f64);
    let turned = |f: &Vec<u32>| {
        let at = |k: usize| positions[f[k % f.len()] as usize];
        let normal = (0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))));
        dot(normal, gradient(&distance, centre(f), target * 1e-3)) < 0.0
    };
    let describe = |i: usize| {
        let id = owner[i];
        let b = faces[i].iter().filter(|&&p| border(p)).count();
        format!("p{id}(s{} q{} w{:.2}{} at {:.3?})", sides.get(&id).copied().unwrap_or(0), size.get(&id).copied().unwrap_or(0), edge_share.get(&id).copied().unwrap_or(0.0), if b > 0 { format!(" b{b}") } else { String::new() }, centre(&faces[i]))
    };
    let mut table: BTreeMap<String, usize> = BTreeMap::new();
    let mut bump = |k: String| *table.entry(k).or_default() += 1;
    for (i, f) in faces.iter().enumerate() {
        if f.len() == 4 && turned(f) {
            let b = f.iter().filter(|&&p| border(p)).count();
            bump(format!("flipped: {} border pts {}, {}", if b > 0 { "touches" } else { "interior" }, b.min(2), if strip(owner[i]) { "strip" } else { "wide" }));
            eprintln!("ATTR flipped {}", describe(i));
            if std::env::var_os("GEODE_FLIP_DETAIL").is_some() {
                // Distance at the centre (in quads) and the cosine of the quad normal with the gradient at the centre and at each corner.
                let at = |k: usize| positions[f[k % f.len()] as usize];
                let normal = unit((0..f.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1)))));
                let c = centre(f);
                let cos = |p: V3| dot(normal, unit(gradient(&distance, p, target * 1e-3)));
                let corners: Vec<String> = f.iter().map(|&v| format!("{:.2}", cos(positions[v as usize]))).collect();
                eprintln!("ATTR   d_centre={:.3} cos_centre={:.2} cos_corners=[{}] sides={:.2?}", distance(c).unwrap_or(f64::NAN) / target, cos(c), corners.join(" "), (0..4).map(|k| len(sub(at(k), at(k + 1))) / target).collect::<Vec<_>>());
            }
        }
    }
    let (pairs, folds, _) = overlap_lists(positions, faces, target);
    for &(a, b) in &pairs {
        let same = owner[a] == owner[b];
        let touch = faces[a].iter().chain(&faces[b]).any(|&p| border(p));
        let gap = len(sub(centre(&faces[a]), centre(&faces[b]))) / target;
        bump(format!("cross: {} {} {} {}", if same { "same patch" } else { "two patches" }, if touch { "border pts" } else { "interior" }, if strip(owner[a]) || strip(owner[b]) { "strip" } else { "wide" }, if gap < 1.0 { "centres<1q" } else { "centres>=1q" }));
        eprintln!("ATTR cross {} x {} gap {gap:.2}", describe(a), describe(b));
    }
    for &(a, b) in &folds {
        let same = owner[a] == owner[b];
        let touch = faces[a].iter().chain(&faces[b]).any(|&p| border(p));
        bump(format!("fold: {} {} {}", if same { "same patch" } else { "two patches" }, if touch { "border pts" } else { "interior" }, if strip(owner[a]) || strip(owner[b]) { "strip" } else { "wide" }));
        eprintln!("ATTR fold {} | {}", describe(a), describe(b));
    }
    for (k, n) in table {
        eprintln!("ATTRTABLE {k}: {n}");
    }
}

/// `GEODE_SDF` (`GEODE_QUAD_EDGE`, default 0.1), `GEODE_PAIR_PNG=prefix`: the Quad Mesh node's output drawn three ways:
/// `_exact` its own quads (what the node's view and an OutMesh after any node draw now, by `RawMesh::quad_id`), `_guess`
/// its triangles paired by `PolyMesh::from_triangles` without the ids (best first and chains, the view after another node
/// until the ids), `_first` best first only (before e2c7115). Triangles are orange. `GEODE_FOCUS` etc. as `painted`.
#[test]
#[ignore = "reads a file named by GEODE_SDF"]
fn exact_and_guessed_pairing_pictures() {
    let (Ok(path), Ok(prefix)) = (std::env::var("GEODE_SDF"), std::env::var("GEODE_PAIR_PNG")) else { return };
    let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
    let edge: f64 = std::env::var("GEODE_QUAD_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.1);
    let p = crate::sdf_quads::QuadMeshParams::default();
    let (raw, faces, _) = shape_patches_file_mirrored(&file, edge, &p.layer, p.cut_strips, p.fold_narrow as f64, Options::default().relax_rounds, Options::default().tile_fill, &[], &mut |_| {}, &|_| {}).unwrap();
    let exact = PolyMesh::from_triangles(&raw);
    let guess = PolyMesh::from_triangles(&crate::surface::RawMesh { quad_id: Vec::new(), ..raw.clone() });
    let first = crate::polymesh::best_first_only(&raw);
    let key = |f: &Vec<u32>| { let mut k = f.clone(); k.sort_unstable(); k };
    let own: HashSet<Vec<u32>> = faces.iter().map(key).collect();
    for (name, mesh) in [("exact", &exact), ("guess", &guess), ("first", &first)] {
        let differ = mesh.faces.iter().filter(|f| !own.contains(&key(f))).count();
        eprintln!("PAIRPNG {name}: quads {} triangles {} faces not the filler's {differ}", mesh.quad_count(), mesh.faces.len() - mesh.quad_count());
        let yaw = std::env::var("GEODE_YAW").ok().and_then(|v| v.parse().ok()).unwrap_or(0.45);
        painted(mesh, &format!("{prefix}_{name}.png"), yaw, None, &HashSet::default());
    }
}
