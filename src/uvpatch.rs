//! Auto UVs with the patches of a Quad Mesh as islands. The marked edges between patches (`RawMesh::patch_edges`) cut
//! the mesh into patches. Each patch is flattened (least squares conformal map, then rounds of as-rigid-as-possible
//! relaxing), and neighbours are joined when the two flatten together with no flipped triangle, no boundary crossing
//! itself and no more stretch than `max_stretch`. A patch that cannot be flattened whole (a ring around a hole) is
//! handed to xatlas, which cuts it. The islands are packed as their bounding rectangles, all at one scale.

use crate::mesh::V3;
use crate::surface::RawMesh;
use crate::uvgen::{UvMesh, UvParams};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use xatlas_rs_v2 as xatlas;

/// A joined island is not tried past this many triangles: flattening it takes longer than it is worth.
const BIGGEST: usize = 30_000;
/// Rounds of joining; each round at least halves the neighbours that can still join.
const MOST_ROUNDS: usize = 24;
/// Rounds of relaxing after the conformal map, for an island that is kept; a trial of a join stops at the first state
/// within the limit, or after `TRIAL_ROUNDS`.
const RELAX_ROUNDS: usize = 120;
const TRIAL_ROUNDS: usize = 12;

fn key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

fn root(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        parent[i as usize] = parent[parent[i as usize] as usize];
        i = parent[i as usize];
    }
    i
}

/// A label per triangle: its patch, and with `join_patches` the island its patch was joined into. Labels are 0, 1, 2...
fn labels(mesh: &RawMesh, base: &[V3], params: &UvParams, log: &mut dyn FnMut(&str)) -> Result<Vec<u32>, String> {
    if mesh.patch_edges.is_empty() {
        return Err("Auto UVs: \"patches are islands\" needs a mesh that marks its patches: a Quad Mesh with Shape patches, kept by Subdivide and Displace (Remesh and the other meshers mark none)".into());
    }
    let started = std::time::Instant::now();
    let marked: HashSet<(u32, u32)> = mesh.patch_edges.iter().map(|&(a, b)| key(a, b)).collect();
    let n = mesh.triangles.len();
    let mut across: HashMap<(u32, u32), Vec<u32>> = HashMap::new();
    for (f, t) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            across.entry(key(t[k], t[(k + 1) % 3])).or_default().push(f as u32);
        }
    }
    let mut parent: Vec<u32> = (0..n as u32).collect();
    for (edge, faces) in &across {
        if faces.len() == 2 && !marked.contains(edge) {
            let (a, b) = (root(&mut parent, faces[0]), root(&mut parent, faces[1]));
            parent[a as usize] = b;
        }
    }
    let mut label: Vec<u32> = (0..n as u32).map(|f| root(&mut parent, f)).collect();
    let mut members: HashMap<u32, Vec<u32>> = HashMap::new();
    for (f, &l) in label.iter().enumerate() {
        members.entry(l).or_default().push(f as u32);
    }
    let patches = members.len();
    let mut next_id = n as u32;
    let (mut trials, mut rounds) = (0usize, 0usize);
    let (mut in_trials, mut biggest) = (std::time::Duration::ZERO, 0usize);
    if params.join_patches {
        // What a pair of islands came to when flattened together: None (no), or its stretch.
        let mut results: HashMap<(u32, u32), Option<f64>> = HashMap::new();
        for _ in 0..MOST_ROUNDS {
            if crate::meshgraph::CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            // Neighbouring islands and the length of border they share.
            let mut pairs: HashMap<(u32, u32), f32> = HashMap::new();
            for (edge, faces) in &across {
                if faces.len() == 2 && label[faces[0] as usize] != label[faces[1] as usize] {
                    let (p, q) = (base[edge.0 as usize], base[edge.1 as usize]);
                    let length = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
                    *pairs.entry(key(label[faces[0] as usize], label[faces[1] as usize])).or_default() += length;
                }
            }
            // How long each island's boundary is: a join needs a border that is a fair share of both.
            let mut boundary: HashMap<u32, f32> = HashMap::new();
            for (edge, faces) in &across {
                let (p, q) = (base[edge.0 as usize], base[edge.1 as usize]);
                let length = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
                match faces[..] {
                    [f] => *boundary.entry(label[f as usize]).or_default() += length,
                    [f, g] if label[f as usize] != label[g as usize] => {
                        *boundary.entry(label[f as usize]).or_default() += length;
                        *boundary.entry(label[g as usize]).or_default() += length;
                    }
                    _ => {}
                }
            }
            let share = params.min_border / 100.0;
            pairs.retain(|p, &mut length| length >= share * boundary[&p.0] && length >= share * boundary[&p.1]);
            let todo: Vec<(u32, u32)> = pairs.keys().filter(|p| !results.contains_key(p)).copied().collect();
            trials += todo.len();
            let round_started = std::time::Instant::now();
            biggest = biggest.max(todo.iter().map(|p| members[&p.0].len() + members[&p.1].len()).max().unwrap_or(0));
            let done: Vec<((u32, u32), Option<f64>)> = todo
                .par_iter()
                .map(|&(a, b)| {
                    let faces: Vec<u32> = members[&a].iter().chain(&members[&b]).copied().collect();
                    ((a, b), trial(mesh, base, &faces, params.max_stretch as f64))
                })
                .collect();
            in_trials += round_started.elapsed();
            results.extend(done);
            // Least stretched first, longer shared borders before shorter; an island joins at most one neighbour a round.
            let mut good: Vec<((u32, u32), f64, f32)> = pairs.iter().filter_map(|(p, &length)| results[p].map(|s| (*p, s, length))).collect();
            good.sort_by(|x, y| x.1.total_cmp(&y.1).then(y.2.total_cmp(&x.2)).then(x.0.cmp(&y.0)));
            let mut used: HashSet<u32> = HashSet::new();
            let mut joined = 0;
            for ((a, b), _, _) in good {
                if used.contains(&a) || used.contains(&b) {
                    continue;
                }
                used.extend([a, b]);
                let mut faces = members.remove(&a).unwrap();
                faces.extend(members.remove(&b).unwrap());
                for &f in &faces {
                    label[f as usize] = next_id;
                }
                members.insert(next_id, faces);
                next_id += 1;
                joined += 1;
            }
            rounds += 1;
            if joined == 0 {
                break;
            }
        }
    }
    log(&format!("  {patches} patches joined into {} islands ({trials} pairs flattened in {rounds} rounds)", members.len()));
    log(&format!("  took: {:.2} s joining in all, {:.2} s of it flattening pairs (the biggest pair {biggest} triangles)", started.elapsed().as_secs_f32(), in_trials.as_secs_f32()));
    let mut compact: HashMap<u32, u32> = HashMap::new();
    for l in &mut label {
        let next = compact.len() as u32;
        *l = *compact.entry(*l).or_insert(next);
    }
    Ok(label)
}

/// Whether the triangles form one disk: no edge on three, one boundary loop, no point of the boundary touched twice.
fn is_disk(tris: &[[u32; 3]]) -> bool {
    let mut edges: HashMap<(u32, u32), u8> = HashMap::new();
    let mut points: HashSet<u32> = HashSet::new();
    for t in tris {
        points.extend(t);
        for k in 0..3 {
            *edges.entry(key(t[k], t[(k + 1) % 3])).or_default() += 1;
        }
    }
    if edges.values().any(|&c| c > 2) || (points.len() + tris.len()) as i64 - edges.len() as i64 != 1 {
        return false;
    }
    let mut degree: HashMap<u32, u8> = HashMap::new();
    for (e, &c) in &edges {
        if c == 1 {
            *degree.entry(e.0).or_default() += 1;
            *degree.entry(e.1).or_default() += 1;
        }
    }
    degree.values().all(|&d| d == 2)
}

/// The stretch of the faces `faces` flattened as one island, when that works and is at most `max`.
fn trial(mesh: &RawMesh, base: &[V3], faces: &[u32], max: f64) -> Option<f64> {
    if faces.len() > BIGGEST {
        return None;
    }
    let tris: Vec<[u32; 3]> = faces.iter().map(|&f| mesh.triangles[f as usize]).collect();
    // A little slack: a surface that unrolls flat comes out at 1 plus rounding, and a limit of 1 means "no stretch".
    let max = max + 1e-6;
    flatten(base, &tris, Some(max)).map(|f| f.stretch).filter(|&s| s <= max)
}

/// One island laid flat: for each of its vertices (input index in `src`) a point of the plane, in the surface's units.
struct Chart {
    /// The input triangles, and for each the indices into `src` and `uv`.
    faces: Vec<u32>,
    corners: Vec<[u32; 3]>,
    src: Vec<u32>,
    uv: Vec<[f64; 2]>,
}

struct Flat {
    chart: Chart,
    stretch: f64,
}

/// The triangle's corners in a plane of its own, the first at the origin and the second on the x axis; `None` when it
/// has no area to speak of.
fn rest(p: [[f64; 3]; 3]) -> Option<[[f64; 2]; 3]> {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let (e1, e2) = (sub(p[1], p[0]), sub(p[2], p[0]));
    let l1 = (e1[0] * e1[0] + e1[1] * e1[1] + e1[2] * e1[2]).sqrt();
    let cross = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
    let twice = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
    (l1 > 1e-20 && twice > 1e-18).then(|| [[0.0, 0.0], [l1, 0.0], [(e1[0] * e2[0] + e1[1] * e2[1] + e1[2] * e2[2]) / l1, twice / l1]])
}

/// Conjugate gradients for `apply(x) = b` on the entries where `free` is set; the others stay 0 in `x` and `b`. `diagonal`
/// is the diagonal of the operator, which scales the residual (Jacobi preconditioning: far fewer rounds on big islands).
fn cg(free: &[bool], diagonal: &[f64], b: &[f64], x: &mut [f64], apply: &dyn Fn(&[f64], &mut [f64])) {
    let n = x.len();
    let mut ax = vec![0.0; n];
    apply(x, &mut ax);
    let mut r: Vec<f64> = (0..n).map(|i| if free[i] { b[i] - ax[i] } else { 0.0 }).collect();
    let scale = |r: &[f64]| -> Vec<f64> { (0..n).map(|i| if free[i] && diagonal[i] > 1e-30 { r[i] / diagonal[i] } else { r[i] }).collect() };
    let mut z = scale(&r);
    let mut d = z.clone();
    let mut rz: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
    let mut rr: f64 = r.iter().map(|v| v * v).sum();
    let stop = 1e-10 * b.iter().map(|v| v * v).sum::<f64>().max(1e-30);
    let mut ad = vec![0.0; n];
    for _ in 0..3000 {
        if rr <= stop {
            break;
        }
        apply(&d, &mut ad);
        for i in 0..n {
            if !free[i] {
                ad[i] = 0.0;
            }
        }
        let dad: f64 = d.iter().zip(&ad).map(|(a, b)| a * b).sum();
        if dad <= 0.0 {
            break;
        }
        let alpha = rz / dad;
        for i in 0..n {
            x[i] += alpha * d[i];
            r[i] -= alpha * ad[i];
        }
        rr = r.iter().map(|v| v * v).sum();
        z = scale(&r);
        let next: f64 = r.iter().zip(&z).map(|(a, b)| a * b).sum();
        let beta = next / rz;
        rz = next;
        for i in 0..n {
            d[i] = z[i] + beta * d[i];
        }
    }
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

/// Lays the triangles `tris` (input vertex indices, one disk) flat. `None` when they are no disk, a triangle comes out
/// turned over or flat, or the outline crosses itself. With `accept`, as a trial of a join: it stops at the first state
/// whose stretch is within it, and relaxes at most `TRIAL_ROUNDS`.
fn flatten(base: &[V3], tris: &[[u32; 3]], accept: Option<f64>) -> Option<Flat> {
    if !is_disk(tris) {
        return None;
    }
    let mut local: HashMap<u32, u32> = HashMap::new();
    let mut src: Vec<u32> = Vec::new();
    let corners: Vec<[u32; 3]> = tris
        .iter()
        .map(|t| {
            t.map(|v| {
                *local.entry(v).or_insert_with(|| {
                    src.push(v);
                    src.len() as u32 - 1
                })
            })
        })
        .collect();
    let n = src.len();
    let p: Vec<[f64; 3]> = src.iter().map(|&v| base[v as usize].map(|c| c as f64)).collect();
    // Each triangle in its own plane; the ones without area leave the map alone.
    let frames: Vec<Option<[[f64; 2]; 3]>> = corners.iter().map(|c| rest(c.map(|i| p[i as usize]))).collect();
    if frames.iter().flatten().count() * 2 < corners.len() {
        return None;
    }
    // Two pins on the outline, far apart.
    let mut boundary: HashMap<(u32, u32), u8> = HashMap::new();
    for c in &corners {
        for k in 0..3 {
            *boundary.entry(key(c[k], c[(k + 1) % 3])).or_default() += 1;
        }
    }
    let on_outline: Vec<u32> = {
        let mut v: Vec<u32> = boundary.iter().filter(|e| *e.1 == 1).flat_map(|e| [e.0.0, e.0.1]).collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    let mean = p.iter().fold([0.0; 3], |s, q| [s[0] + q[0], s[1] + q[1], s[2] + q[2]]).map(|s| s / n as f64);
    let far = |from: [f64; 3]| on_outline.iter().copied().max_by(|&a, &b| dist2(p[a as usize], from).total_cmp(&dist2(p[b as usize], from)).then(b.cmp(&a))).unwrap();
    let a = far(mean);
    let b = far(p[a as usize]);
    let d = dist2(p[a as usize], p[b as usize]).sqrt();
    if a == b || d < 1e-12 {
        return None;
    }
    let mut free = vec![true; 2 * n];
    for v in [a, b] {
        free[v as usize] = false;
        free[n + v as usize] = false;
    }
    // Least squares conformal map: the gradient of u is the gradient of v turned a quarter, on every triangle.
    let gradients: Vec<Option<[[f64; 2]; 3]>> = frames
        .iter()
        .map(|f| {
            f.map(|q| {
                let twice = q[1][0] * q[2][1];
                std::array::from_fn(|i| {
                    let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                    [(q[j][1] - q[k][1]) / twice, (q[k][0] - q[j][0]) / twice]
                })
            })
        })
        .collect();
    let areas: Vec<f64> = frames.iter().map(|f| f.map_or(0.0, |q| 0.5 * q[1][0] * q[2][1])).collect();
    let lscm = |x: &[f64], out: &mut [f64]| {
        out.iter_mut().for_each(|o| *o = 0.0);
        for (t, c) in corners.iter().enumerate() {
            let Some(g) = &gradients[t] else { continue };
            let (mut r1, mut r2) = (0.0, 0.0);
            for i in 0..3 {
                let (u, v) = (x[c[i] as usize], x[n + c[i] as usize]);
                r1 += u * g[i][0] - v * g[i][1];
                r2 += u * g[i][1] + v * g[i][0];
            }
            for i in 0..3 {
                out[c[i] as usize] += areas[t] * (r1 * g[i][0] + r2 * g[i][1]);
                out[n + c[i] as usize] += areas[t] * (-r1 * g[i][1] + r2 * g[i][0]);
            }
        }
    };
    let mut diagonal = vec![0.0; 2 * n];
    for (t, c) in corners.iter().enumerate() {
        if let Some(g) = &gradients[t] {
            for i in 0..3 {
                let w = areas[t] * (g[i][0] * g[i][0] + g[i][1] * g[i][1]);
                diagonal[c[i] as usize] += w;
                diagonal[n + c[i] as usize] += w;
            }
        }
    }
    let mut x = vec![0.0; 2 * n];
    x[b as usize] = d;
    let mut pinned_effect = vec![0.0; 2 * n];
    lscm(&x, &mut pinned_effect);
    let rhs: Vec<f64> = (0..2 * n).map(|i| if free[i] { -pinned_effect[i] } else { 0.0 }).collect();
    let mut y = vec![0.0; 2 * n];
    cg(&free, &diagonal, &rhs, &mut y, &|v, out| lscm(v, out));
    for i in 0..2 * n {
        x[i] += y[i];
    }
    let to_uv = |x: &[f64]| -> Vec<[f64; 2]> { (0..n).map(|i| [x[i], x[n + i]]).collect() };
    // A state counts only with no turned triangle and an outline that does not cross itself.
    let sound = |state: Option<(Vec<[f64; 2]>, f64)>| state.filter(|s| boundary_is_simple(&s.0, &corners));
    let mut best = sound(judge(&to_uv(&x), &p, &corners, &frames));
    let within = |best: &Option<(Vec<[f64; 2]>, f64)>| accept.is_some_and(|m| best.as_ref().is_some_and(|b| b.1 <= m));
    // Relaxing: each triangle's closest rigid motion, then the least squares fit of the points to those.
    let weights: Vec<[f64; 3]> = frames
        .iter()
        .map(|f| {
            f.map_or([0.0; 3], |q| {
                std::array::from_fn(|i| {
                    // The cotangent of the angle at corner i, which weighs the edge across from it.
                    let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                    let (u, v) = ([q[j][0] - q[i][0], q[j][1] - q[i][1]], [q[k][0] - q[i][0], q[k][1] - q[i][1]]);
                    // Kept positive: an obtuse corner would give a negative weight and the solve would wander.
                    0.5 * ((u[0] * v[0] + u[1] * v[1]) / (u[0] * v[1] - u[1] * v[0]).abs()).max(1e-2)
                })
            })
        })
        .collect();
    let laplace = |x: &[f64], out: &mut [f64]| {
        out.iter_mut().for_each(|o| *o = 0.0);
        for (t, c) in corners.iter().enumerate() {
            if frames[t].is_none() {
                continue;
            }
            for i in 0..3 {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                for off in [0, n] {
                    let diff = weights[t][i] * (x[off + c[j] as usize] - x[off + c[k] as usize]);
                    out[off + c[j] as usize] += diff;
                    out[off + c[k] as usize] -= diff;
                }
            }
        }
    };
    // The pins only anchored the conformal map: relaxing leaves every point free (pinned at a chord's length, a curved
    // island would be pulled out of shape), and keeps the best state that has no turned triangle.
    let everywhere = vec![true; 2 * n];
    let mut current = x.clone();
    let mut weight_sum = vec![0.0; 2 * n];
    for (t, c) in corners.iter().enumerate() {
        if frames[t].is_some() {
            for i in 0..3 {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                for off in [0, n] {
                    weight_sum[off + c[j] as usize] += weights[t][i];
                    weight_sum[off + c[k] as usize] += weights[t][i];
                }
            }
        }
    }
    let rounds = if accept.is_some() { TRIAL_ROUNDS } else { RELAX_ROUNDS };
    let (mut stalled, mut last) = (0, best.as_ref().map_or(f64::MAX, |b| b.1));
    for _ in 0..if within(&best) { 0 } else { rounds } {
        let mut turn = vec![0.0; 2 * n];
        for (t, c) in corners.iter().enumerate() {
            let Some(q) = &frames[t] else { continue };
            // J = (current edges) * (rest edges)^-1, then the rotation closest to it.
            let (e1, e2) = (q[1], q[2]);
            let det = e1[0] * e2[1] - e1[1] * e2[0];
            let cur = |i: usize| [current[c[i] as usize], current[n + c[i] as usize]];
            let (c0, c1, c2) = (cur(0), cur(1), cur(2));
            let (d1, d2) = ([c1[0] - c0[0], c1[1] - c0[1]], [c2[0] - c0[0], c2[1] - c0[1]]);
            let inv = [[e2[1] / det, -e2[0] / det], [-e1[1] / det, e1[0] / det]];
            let j = [[d1[0] * inv[0][0] + d2[0] * inv[1][0], d1[0] * inv[0][1] + d2[0] * inv[1][1]], [d1[1] * inv[0][0] + d2[1] * inv[1][0], d1[1] * inv[0][1] + d2[1] * inv[1][1]]];
            let (cos, sin) = (j[0][0] + j[1][1], j[1][0] - j[0][1]);
            let norm = cos.hypot(sin);
            let (cos, sin) = if norm > 1e-12 { (cos / norm, sin / norm) } else { (1.0, 0.0) };
            for i in 0..3 {
                let (j, k) = ((i + 1) % 3, (i + 2) % 3);
                let edge = [q[j][0] - q[k][0], q[j][1] - q[k][1]];
                let w = weights[t][i];
                let turned = [w * (cos * edge[0] - sin * edge[1]), w * (sin * edge[0] + cos * edge[1])];
                turn[c[j] as usize] += turned[0];
                turn[n + c[j] as usize] += turned[1];
                turn[c[k] as usize] -= turned[0];
                turn[n + c[k] as usize] -= turned[1];
            }
        }
        let before = current.clone();
        cg(&everywhere, &weight_sum, &turn, &mut current, &|v, out| laplace(v, out));
        if let Some(r) = judge(&to_uv(&current), &p, &corners, &frames)
            && best.as_ref().is_none_or(|b| r.1 < b.1)
            && let Some(r) = sound(Some(r))
        {
            best = Some(r);
        }
        let moved: f64 = (0..2 * n).map(|i| (current[i] - before[i]).powi(2)).sum();
        // Stops once five rounds in a row have gained nothing worth having.
        let now = best.as_ref().map_or(f64::MAX, |b| b.1);
        stalled = if last - now < 1e-5 { stalled + 1 } else { 0 };
        last = now;
        if within(&best) || moved < 1e-14 * n as f64 * d * d || stalled >= 5 {
            break;
        }
    }
    let (uv, stretch) = best?;
    Some(Flat { chart: Chart { faces: Vec::new(), corners, src, uv }, stretch })
}

/// The points and their stretch, when no triangle (of those with area) is turned over or flat.
fn judge(uv: &[[f64; 2]], p: &[[f64; 3]], corners: &[[u32; 3]], frames: &[Option<[[f64; 2]; 3]>]) -> Option<(Vec<[f64; 2]>, f64)> {
    let live: Vec<[u32; 3]> = corners.iter().zip(frames).filter(|f| f.1.is_some()).map(|f| *f.0).collect();
    stretch(uv, p, &live).map(|s| (uv.to_vec(), s))
}

/// How badly the flattening distorts: the worst of Sander's L2 stretch over the island (how much the area changes and the
/// shapes with it), the mean anisotropy (how far triangles are squeezed along one way, which is what shows as wobble: a
/// conformal map has none), and the distortion that 95% of the island's area stays within, triangle by triangle, so a corner
/// that is badly stretched does not hide behind a fine average. 1 for a developable surface unrolled, more as it is
/// distorted. None when a triangle is turned over or flat.
fn stretch(uv: &[[f64; 2]], at: &[[f64; 3]], tris: &[[u32; 3]]) -> Option<f64> {
    let (mut sign, mut area_uv, mut area_3d) = (0.0f64, 0.0, 0.0);
    // Per triangle: its surface area, and the squares of the lengths of the surface's partial derivatives (a, c) and their product (b).
    let mut each: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(tris.len());
    for t in tris {
        let (q, p) = (t.map(|i| uv[i as usize]), t.map(|i| at[i as usize]));
        let twice = (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[2][0] - q[0][0]) * (q[1][1] - q[0][1]);
        if twice.abs() < 1e-14 || (sign != 0.0 && twice * sign < 0.0) {
            return None;
        }
        sign = twice.signum();
        let d = |a: usize, b: usize| [p[a][0] - p[b][0], p[a][1] - p[b][1], p[a][2] - p[b][2]];
        let (u, v) = (d(1, 0), d(2, 0));
        let cross = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let a3 = 0.5 * (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
        // The partial derivatives of the surface point along s and t.
        let ss: [f64; 3] = std::array::from_fn(|c| (p[0][c] * (q[1][1] - q[2][1]) + p[1][c] * (q[2][1] - q[0][1]) + p[2][c] * (q[0][1] - q[1][1])) / twice);
        let st: [f64; 3] = std::array::from_fn(|c| (p[0][c] * (q[2][0] - q[1][0]) + p[1][c] * (q[0][0] - q[2][0]) + p[2][c] * (q[1][0] - q[0][0])) / twice);
        let (a, c, b) = (ss.iter().map(|x| x * x).sum::<f64>(), st.iter().map(|x| x * x).sum::<f64>(), ss.iter().zip(&st).map(|(x, y)| x * y).sum::<f64>());
        area_uv += 0.5 * twice.abs();
        area_3d += a3;
        each.push((a3, a, c, b));
    }
    let scale2 = (area_3d / area_uv.max(1e-30)).max(1e-30);
    let (mut l2_sum, mut squeeze_sum) = (0.0, 0.0);
    let mut worst: Vec<(f64, f64)> = Vec::with_capacity(each.len());
    for &(a3, a, c, b) in &each {
        let root = ((a + c) * (a + c) - 4.0 * (a * c - b * b)).max(0.0).sqrt();
        let l2 = (0.5 * (a + c) / scale2).sqrt();
        let aniso = ((a + c + root) / (a + c - root).max(1e-30)).sqrt();
        l2_sum += a3 * l2 * l2;
        squeeze_sum += a3 * aniso;
        worst.push((l2.max(aniso), a3));
    }
    let total = area_3d.max(1e-30);
    // The distortion 95% of the area is within.
    worst.sort_by(|x, y| x.0.total_cmp(&y.0));
    let (mut so_far, mut p95) = (0.0, 1.0);
    for (value, weight) in &worst {
        so_far += weight;
        p95 = *value;
        if so_far >= 0.95 * total {
            break;
        }
    }
    Some((l2_sum / total).sqrt().max(squeeze_sum / total).max(p95))
}

/// How distorted each triangle's UVs are, for showing it: the worse of its area stretch (against the island's own scale)
/// and its anisotropy, 1 for none, 4 for a triangle turned over or flat. `island` says which island each triangle is in; each
/// island's scale between the surface and the plane is its own.
pub(crate) fn triangle_stretch(positions: &[[f32; 3]], uvs: &[[f32; 2]], triangles: &[[u32; 3]], island: &[u32]) -> Vec<f32> {
    let at = |t: &[u32; 3]| (t.map(|i| positions[i as usize].map(|c| c as f64)), t.map(|i| uvs[i as usize].map(|c| c as f64)));
    let area3 = |p: [[f64; 3]; 3]| {
        let (u, v) = ([p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]], [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]]);
        0.5 * ((u[1] * v[2] - u[2] * v[1]).powi(2) + (u[2] * v[0] - u[0] * v[2]).powi(2) + (u[0] * v[1] - u[1] * v[0]).powi(2)).sqrt()
    };
    let twice = |q: [[f64; 2]; 3]| (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[2][0] - q[0][0]) * (q[1][1] - q[0][1]);
    // Per island: the surface area, the UV area, and which way most triangles turn.
    let mut sums: HashMap<u32, (f64, f64, f64)> = HashMap::new();
    for (t, tri) in triangles.iter().enumerate() {
        let (p, q) = at(tri);
        let e = sums.entry(island[t]).or_default();
        e.0 += area3(p);
        e.1 += 0.5 * twice(q).abs();
        e.2 += twice(q).signum();
    }
    triangles
        .iter()
        .enumerate()
        .map(|(t, tri)| {
            let (p, q) = at(tri);
            let (surface, plane, turn) = sums[&island[t]];
            let tw = twice(q);
            if tw.abs() < 1e-14 || tw * turn < 0.0 {
                return 4.0;
            }
            let ss: [f64; 3] = std::array::from_fn(|c| (p[0][c] * (q[1][1] - q[2][1]) + p[1][c] * (q[2][1] - q[0][1]) + p[2][c] * (q[0][1] - q[1][1])) / tw);
            let st: [f64; 3] = std::array::from_fn(|c| (p[0][c] * (q[2][0] - q[1][0]) + p[1][c] * (q[0][0] - q[2][0]) + p[2][c] * (q[1][0] - q[0][0])) / tw);
            let (a, c, b) = (ss.iter().map(|x| x * x).sum::<f64>(), st.iter().map(|x| x * x).sum::<f64>(), ss.iter().zip(&st).map(|(x, y)| x * y).sum::<f64>());
            let root = ((a + c) * (a + c) - 4.0 * (a * c - b * b)).max(0.0).sqrt();
            let l2 = (0.5 * (a + c) / (surface / plane.max(1e-30)).max(1e-30)).sqrt();
            let aniso = ((a + c + root) / (a + c - root).max(1e-30)).sqrt();
            l2.max(aniso).min(4.0) as f32
        })
        .collect()
}

/// Whether the outline of the flattened island crosses itself.
fn boundary_is_simple(uv: &[[f64; 2]], tris: &[[u32; 3]]) -> bool {
    let mut count: HashMap<(u32, u32), u8> = HashMap::new();
    for t in tris {
        for k in 0..3 {
            *count.entry(key(t[k], t[(k + 1) % 3])).or_default() += 1;
        }
    }
    let mut outline: Vec<(u32, u32)> = count.into_iter().filter(|e| e.1 == 1).map(|e| e.0).collect();
    outline.sort_unstable();
    let side = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    for (i, &(a, b)) in outline.iter().enumerate() {
        for &(c, d) in &outline[i + 1..] {
            if a == c || a == d || b == c || b == d {
                continue;
            }
            let (p, q, r, s) = (uv[a as usize], uv[b as usize], uv[c as usize], uv[d as usize]);
            if side(p, q, r) * side(p, q, s) < 0.0 && side(r, s, p) * side(r, s, q) < 0.0 {
                return false;
            }
        }
    }
    true
}

/// The charts of the faces xatlas has to cut, in the surface's units.
fn xatlas_charts(mesh: &RawMesh, base: &[V3], faces: &[u32]) -> Result<Vec<Chart>, String> {
    let mut local: HashMap<u32, u32> = HashMap::new();
    let (mut positions, mut indices, mut globals) = (Vec::<f32>::new(), Vec::<u32>::new(), Vec::<u32>::new());
    for &f in faces {
        for v in mesh.triangles[f as usize] {
            let next = local.len() as u32;
            indices.push(*local.entry(v).or_insert_with(|| {
                positions.extend(base[v as usize]);
                globals.push(v);
                next
            }));
        }
    }
    let area: f32 = faces
        .iter()
        .map(|&f| {
            let t = mesh.triangles[f as usize].map(|i| base[i as usize]);
            let (u, v) = ([t[1][0] - t[0][0], t[1][1] - t[0][1], t[1][2] - t[0][2]], [t[2][0] - t[0][0], t[2][1] - t[0][1], t[2][2] - t[0][2]]);
            0.5 * ((u[1] * v[2] - u[2] * v[1]).powi(2) + (u[2] * v[0] - u[0] * v[2]).powi(2) + (u[0] * v[1] - u[1] * v[0]).powi(2)).sqrt()
        })
        .sum();
    // About a thousand texels across, whatever the units: the result is divided by this again.
    let per_unit = 1000.0 / area.max(1e-20).sqrt();
    let decl = xatlas::MeshDecl {
        vertex_position_data: xatlas::MeshData::Contiguous(&positions),
        index_data: Some(xatlas::IndexData::U32(&indices)),
        face_count: faces.len() as u32,
        ..Default::default()
    };
    let mut atlas = xatlas::Xatlas::new();
    atlas.add_mesh(&decl).map_err(|e| format!("UV generation: {e:?}"))?;
    atlas.generate(&xatlas::ChartOptions { fix_winding: true, ..Default::default() }, &xatlas::PackOptions { texels_per_unit: per_unit, ..Default::default() });
    let meshes = atlas.meshes();
    let m = meshes.first().ok_or("UV generation produced no mesh")?;
    let triangles: Vec<[u32; 3]> = m.index_array.as_chunks::<3>().0.iter().map(|t| [t[0], t[1], t[2]]).collect();
    let mut charts = Vec::new();
    for c in &m.chart_array {
        let mut map: HashMap<u32, u32> = HashMap::new();
        let (mut src, mut uv) = (Vec::new(), Vec::new());
        let mut corners = Vec::new();
        for &f in c.face_array {
            corners.push(triangles[f as usize].map(|v| {
                *map.entry(v).or_insert_with(|| {
                    let vertex = &m.vertex_array[v as usize];
                    src.push(globals[vertex.xref as usize]);
                    uv.push([vertex.uv[0] as f64 / per_unit as f64, vertex.uv[1] as f64 / per_unit as f64]);
                    src.len() as u32 - 1
                })
            }));
        }
        charts.push(Chart { faces: c.face_array.iter().map(|&f| faces[f as usize]).collect(), corners, src, uv });
    }
    Ok(charts)
}

/// The smallest rectangle round the points: width, height, the angle that turns it level, and its corner once turned.
fn tight_box(points: &[[f64; 2]]) -> (f64, f64, f64, [f64; 2]) {
    let mut sorted: Vec<[f64; 2]> = points.to_vec();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    sorted.dedup();
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut hull: Vec<[f64; 2]> = Vec::new();
    for pass in 0..2 {
        let start = hull.len();
        let order: Vec<[f64; 2]> = if pass == 0 { sorted.clone() } else { sorted.iter().rev().copied().collect() };
        for p in order {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    if hull.len() < 3 {
        hull = sorted;
    }
    let mut best = (f64::MAX, 0.0, 0.0, 0.0, [0.0, 0.0]);
    for i in 0..hull.len() {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        let angle = if a == b { 0.0 } else { -(b[1] - a[1]).atan2(b[0] - a[0]) };
        let (s, c) = angle.sin_cos();
        let (lo, hi) = hull.iter().map(|p| [c * p[0] - s * p[1], s * p[0] + c * p[1]]).fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), p| ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])]));
        let area = (hi[0] - lo[0]) * (hi[1] - lo[1]);
        if area < best.0 - 1e-15 {
            best = (area, hi[0] - lo[0], hi[1] - lo[1], angle, lo);
        }
    }
    (best.1, best.2, best.3, best.4)
}

/// Cells of the grid the islands are placed on (a side): islands are laid on it as the cells they touch.
const GRID: usize = 512;
const WORDS: usize = GRID / 64;

/// An island at a scale and a turn, as the grid cells it touches, row by row, bits low to high. `rows` has a margin of
/// cells round them, which the island being placed keeps clear of what is already there (`plain` is what it then occupies):
/// the gap between two islands is the margin, not twice it.
struct Mask {
    angle: f64,
    /// The turned island's lowest corner, in cells (what is taken off before it is placed).
    low: [f64; 2],
    width: usize,
    height: usize,
    rows: Vec<[u64; WORDS]>,
    plain: Vec<[u64; WORDS]>,
}

/// `chart` turned by `angle` and scaled to `scale` cells a unit, as the cells it touches plus `margin` cells all round.
fn rasterize(chart: &Chart, angle: f64, scale: f64, margin: usize) -> Mask {
    let (sin, cos) = angle.sin_cos();
    let at: Vec<[f64; 2]> = chart.uv.iter().map(|p| [scale * (cos * p[0] - sin * p[1]), scale * (sin * p[0] + cos * p[1])]).collect();
    let low = at.iter().fold([f64::MAX; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]);
    let high = at.iter().fold([f64::MIN; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]);
    let (width, height) = (((high[0] - low[0]).ceil() as usize + 1).min(GRID) + 2 * margin, ((high[1] - low[1]).ceil() as usize + 1).min(GRID) + 2 * margin);
    // Wider than the atlas at this scale: nothing to place, and `place` turns it down.
    if width > GRID || height > GRID {
        return Mask { angle, low, width, height, rows: Vec::new(), plain: Vec::new() };
    }
    let mut cells = vec![false; width * height];
    for t in &chart.corners {
        let p = t.map(|i| {
            let q = at[i as usize];
            [q[0] - low[0], q[1] - low[1]]
        });
        // Counter-clockwise, so each edge's outside is on its right.
        let twice = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
        let p = if twice < 0.0 { [p[0], p[2], p[1]] } else { p };
        let (x0, x1) = ((p.iter().map(|q| q[0]).fold(f64::MAX, f64::min).floor().max(0.0)) as usize, (p.iter().map(|q| q[0]).fold(f64::MIN, f64::max).floor().max(0.0)) as usize);
        let (y0, y1) = ((p.iter().map(|q| q[1]).fold(f64::MAX, f64::min).floor().max(0.0)) as usize, (p.iter().map(|q| q[1]).fold(f64::MIN, f64::max).floor().max(0.0)) as usize);
        for y in y0..=y1.min(height - 2 * margin - 1) {
            for x in x0..=x1.min(width - 2 * margin - 1) {
                // The cell is clear of the triangle when it lies wholly outside one of its edges.
                let outside = (0..3).any(|k| {
                    let (a, b) = (p[k], p[(k + 1) % 3]);
                    let normal = [b[1] - a[1], a[0] - b[0]];
                    let corner = [if normal[0] > 0.0 { x as f64 } else { x as f64 + 1.0 }, if normal[1] > 0.0 { y as f64 } else { y as f64 + 1.0 }];
                    normal[0] * (corner[0] - a[0]) + normal[1] * (corner[1] - a[1]) > 1e-12
                });
                if !outside {
                    cells[(y + margin) * width + x + margin] = true;
                }
            }
        }
    }
    let to_rows = |cells: &[bool]| {
        let mut rows = vec![[0u64; WORDS]; height];
        for y in 0..height {
            for x in 0..width {
                if cells[y * width + x] {
                    rows[y][x / 64] |= 1 << (x % 64);
                }
            }
        }
        rows
    };
    let plain = to_rows(&cells);
    // The margin: every cell within `margin` cells of a touched one.
    if margin > 0 {
        let touched = cells.clone();
        for y in 0..height {
            for x in 0..width {
                if touched[y * width + x] {
                    for yy in y.saturating_sub(margin)..=(y + margin).min(height - 1) {
                        for xx in x.saturating_sub(margin)..=(x + margin).min(width - 1) {
                            cells[yy * width + xx] = true;
                        }
                    }
                }
            }
        }
    }
    Mask { angle, low, width, height, rows: to_rows(&cells), plain }
}

/// Whether the mask, with its corner at cell (x, y), touches an occupied cell.
fn collides(atlas: &[[u64; WORDS]], mask: &Mask, x: usize, y: usize) -> bool {
    let (word, bit) = (x / 64, x % 64);
    mask.rows.iter().enumerate().any(|(r, row)| {
        let line = &atlas[y + r];
        (0..WORDS).any(|k| {
            if row[k] == 0 {
                return false;
            }
            let shifted = row[k] << bit;
            let carried = if bit > 0 { row[k] >> (64 - bit) } else { 0 };
            (word + k < WORDS && line[word + k] & shifted != 0) || (word + k + 1 < WORDS && line[word + k + 1] & carried != 0)
        })
    })
}

/// Lays the masks of one turn each (a chosen turn per island, from the ones tried) on the grid, biggest first, each at the
/// first place that is free: the top-most, then the left-most. Positions, in cells, or None if one does not fit.
fn place(options: &[Vec<Mask>]) -> Option<Vec<(usize, usize, usize)>> {
    let mut order: Vec<usize> = (0..options.len()).collect();
    let covered = |i: usize| options[i][0].rows.iter().map(|r| r.iter().map(|w| w.count_ones() as usize).sum::<usize>()).sum::<usize>();
    order.sort_by(|&a, &b| covered(b).cmp(&covered(a)).then(a.cmp(&b)));
    let mut atlas = vec![[0u64; WORDS]; GRID];
    let mut out = vec![(0, 0, 0); options.len()];
    for i in order {
        // The turn and place that leave the lowest bottom edge, the shortest reach to the right among equals.
        let mut best: Option<((usize, usize), usize, usize, usize)> = None;
        for (t, mask) in options[i].iter().enumerate() {
            if mask.width > GRID || mask.height > GRID {
                continue;
            }
            let limit = best.map_or(GRID - mask.height, |b| (b.0.0).saturating_sub(mask.height).min(GRID - mask.height));
            'scan: for y in 0..=limit {
                for x in 0..=GRID - mask.width {
                    if !collides(&atlas, mask, x, y) {
                        let key = (y + mask.height, x + mask.width);
                        if best.is_none_or(|b| key < b.0) {
                            best = Some((key, t, x, y));
                        }
                        break 'scan;
                    }
                }
            }
        }
        let (_, t, x, y) = best?;
        let mask = &options[i][t];
        for r in 0..mask.height {
            for k in 0..WORDS {
                let w = mask.plain[r][k];
                if w == 0 {
                    continue;
                }
                let (word, bit) = (x / 64 + k, x % 64);
                if word < WORDS {
                    atlas[y + r][word] |= w << bit;
                }
                if bit > 0 && word + 1 < WORDS {
                    atlas[y + r][word + 1] |= w >> (64 - bit);
                }
            }
        }
        out[i] = (t, x, y);
    }
    Some(out)
}

/// UVs for `mesh` with its patches as islands (see the module notes). Every input triangle is a triangle of the output.
pub(crate) fn generate(mesh: &RawMesh, base: &[V3], params: &UvParams, log: &mut dyn FnMut(&str)) -> Result<UvMesh, String> {
    let started = std::time::Instant::now();
    let label = labels(mesh, base, params, log)?;
    let after_labels = started.elapsed();
    let islands = label.iter().max().map_or(0, |m| *m as usize + 1);
    let mut faces_of: Vec<Vec<u32>> = vec![Vec::new(); islands];
    for (f, &l) in label.iter().enumerate() {
        faces_of[l as usize].push(f as u32);
    }
    let flat: Vec<Option<Flat>> = faces_of
        .par_iter()
        .map(|faces| {
            let tris: Vec<[u32; 3]> = faces.iter().map(|&f| mesh.triangles[f as usize]).collect();
            flatten(base, &tris, None).map(|mut f| {
                f.chart.faces = faces.clone();
                f
            })
        })
        .collect();
    let after_flatten = started.elapsed();
    let mut charts: Vec<Chart> = Vec::new();
    let mut leftover: Vec<u32> = Vec::new();
    let mut stretches: Vec<f64> = Vec::new();
    for (faces, f) in faces_of.iter().zip(flat) {
        match f {
            Some(f) => {
                stretches.push(f.stretch);
                charts.push(f.chart);
            }
            None => leftover.extend(faces),
        }
    }
    if let Some(worst) = stretches.iter().copied().max_by(f64::total_cmp) {
        log(&format!("  stretch of the {} flattened islands: worst {worst:.4}, mean {:.4}", stretches.len(), stretches.iter().sum::<f64>() / stretches.len() as f64));
    }
    if !leftover.is_empty() {
        leftover.sort_unstable();
        let cut = xatlas_charts(mesh, base, &leftover)?;
        log(&format!("  {} faces in patches that do not lie flat whole (rings round holes, say) were cut by xatlas into {} islands", leftover.len(), cut.len()));
        charts.extend(cut);
    }
    let after_xatlas = started.elapsed();
    let out = pack_charts(mesh, &charts, params)?;
    log(&format!("  took: labels and joins {:.2} s, final flattening {:.2} s, xatlas for the rest {:.2} s, packing and assembling {:.2} s ({} islands)", after_labels.as_secs_f32(), (after_flatten - after_labels).as_secs_f32(), (after_xatlas - after_flatten).as_secs_f32(), (started.elapsed() - after_xatlas).as_secs_f32(), charts.len()));
    Ok(out)
}

/// The islands `charts` (flattened, in the surface's units) packed into the 0 to 1 square as one `UvMesh`.
fn pack_charts(mesh: &RawMesh, charts: &[Chart], params: &UvParams) -> Result<UvMesh, String> {
    // Every island as the cells it touches, at four turns (its tightest box's and the quarter turns from it), all at one
    // scale: the largest that lets them all be placed.
    let turns: Vec<f64> = charts.iter().map(|c| tight_box(&c.uv).2).collect();
    let cell = params.resolution as f64 / GRID as f64;
    let margin = (params.padding as f64 / cell).ceil() as usize;
    let area: f64 = charts.iter().map(|c| c.corners.iter().map(|t| {
        let q = t.map(|i| c.uv[i as usize]);
        0.5 * ((q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[2][0] - q[0][0]) * (q[1][1] - q[0][1])).abs()
    }).sum::<f64>()).sum();
    let attempt = |scale: f64| -> Option<(Vec<Vec<Mask>>, Vec<(usize, usize, usize)>)> {
        let options: Vec<Vec<Mask>> = charts.par_iter().zip(&turns).map(|(c, &turn)| (0..4).map(|k| rasterize(c, turn + k as f64 * std::f64::consts::FRAC_PI_2, scale, margin)).collect()).collect();
        place(&options).map(|placed| (options, placed))
    };
    let mut scale = (0.6 * (GRID * GRID) as f64 / area.max(1e-30)).sqrt();
    let mut best = None;
    for _ in 0..40 {
        if let Some(found) = attempt(scale) {
            best = Some((scale, found));
            break;
        }
        scale *= 0.93;
    }
    let (mut scale, (mut options, mut placed)) = best.ok_or("UV generation: the islands do not fit the atlas (raise the resolution or lower the padding)")?;
    // Up while it still fits, then halve the gap to the first size that did not.
    let mut too_big = None;
    for _ in 0..12 {
        match attempt(scale * 1.15) {
            Some((o, p)) => (scale, options, placed) = (scale * 1.15, o, p),
            None => {
                too_big = Some(scale * 1.15);
                break;
            }
        }
    }
    if let Some(mut high) = too_big {
        for _ in 0..5 {
            let mid = 0.5 * (scale + high);
            match attempt(mid) {
                Some((o, p)) => (scale, options, placed) = (mid, o, p),
                None => high = mid,
            }
        }
    }
    let mut out = UvMesh { triangles: vec![[0; 3]; mesh.triangles.len()], ..Default::default() };
    for ((c, o), &(t, x, y)) in charts.iter().zip(&options).zip(&placed) {
        let mask = &o[t];
        let (sin, cos) = mask.angle.sin_cos();
        let first = out.positions.len() as u32;
        for (k, &v) in c.src.iter().enumerate() {
            let q = c.uv[k];
            let at = [scale * (cos * q[0] - sin * q[1]) - mask.low[0] + (x + margin) as f64, scale * (sin * q[0] + cos * q[1]) - mask.low[1] + (y + margin) as f64];
            out.positions.push(mesh.positions[v as usize]);
            out.normals.push(mesh.normals.get(v as usize).copied().unwrap_or([0.0; 3]));
            out.uvs.push([(at[0] / GRID as f64) as f32, (at[1] / GRID as f64) as f32]);
            out.source.push(v);
        }
        for (corner, &f) in c.corners.iter().zip(&c.faces) {
            out.triangles[f as usize] = corner.map(|i| first + i);
        }
    }
    Ok(out)
}

/// The island each triangle is in: the triangles that share a vertex, counted from 0.
pub(crate) fn islands_of(triangles: &[[u32; 3]], vertices: usize) -> Vec<u32> {
    let mut parent: Vec<u32> = (0..vertices as u32).collect();
    for t in triangles {
        for k in 1..3 {
            let (a, b) = (root(&mut parent, t[0]), root(&mut parent, t[k]));
            parent[a as usize] = b;
        }
    }
    let mut compact: HashMap<u32, u32> = HashMap::new();
    triangles
        .iter()
        .map(|t| {
            let r = root(&mut parent, t[0]);
            let next = compact.len() as u32;
            *compact.entry(r).or_insert(next)
        })
        .collect()
}

/// The islands of an xatlas result flattened again on the surface as it is (the charts were cut and flattened on a smoothed
/// copy, which bends them on a clean mesh) and packed again. An island keeps xatlas's own layout where that is less
/// stretched than the new one, or where the new one cannot be made.
pub(crate) fn relayout(mesh: &RawMesh, uv: &UvMesh, params: &UvParams, log: &mut dyn FnMut(&str)) -> Result<UvMesh, String> {
    let started = std::time::Instant::now();
    let mut parent: Vec<u32> = (0..uv.positions.len() as u32).collect();
    for t in &uv.triangles {
        for k in 1..3 {
            let (a, b) = (root(&mut parent, t[0]), root(&mut parent, t[k]));
            parent[a as usize] = b;
        }
    }
    let mut faces_of: std::collections::BTreeMap<u32, Vec<u32>> = std::collections::BTreeMap::new();
    for (f, t) in uv.triangles.iter().enumerate() {
        faces_of.entry(root(&mut parent, t[0])).or_default().push(f as u32);
    }
    let islands: Vec<Vec<u32>> = faces_of.into_values().collect();
    let at_3d = |v: u32| mesh.positions[v as usize].map(|c| c as f64);
    let results: Vec<(Chart, bool)> = islands
        .par_iter()
        .map(|faces| {
            // xatlas's layout of the island, in the surface's units.
            let mut local: HashMap<u32, u32> = HashMap::new();
            let (mut src, mut flat) = (Vec::new(), Vec::new());
            let corners: Vec<[u32; 3]> = faces
                .iter()
                .map(|&f| {
                    uv.triangles[f as usize].map(|v| {
                        *local.entry(v).or_insert_with(|| {
                            src.push(uv.source[v as usize]);
                            flat.push(uv.uvs[v as usize].map(|c| c as f64));
                            src.len() as u32 - 1
                        })
                    })
                })
                .collect();
            let points: Vec<[f64; 3]> = src.iter().map(|&v| at_3d(v)).collect();
            let (mut area_uv, mut area_3d) = (0.0f64, 0.0f64);
            for c in &corners {
                let q = c.map(|i| flat[i as usize]);
                area_uv += 0.5 * ((q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[2][0] - q[0][0]) * (q[1][1] - q[0][1])).abs();
                let p = c.map(|i| points[i as usize]);
                let (u, v) = ([p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]], [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]]);
                area_3d += 0.5 * ((u[1] * v[2] - u[2] * v[1]).powi(2) + (u[2] * v[0] - u[0] * v[2]).powi(2) + (u[0] * v[1] - u[1] * v[0]).powi(2)).sqrt();
            }
            let scale = (area_3d / area_uv.max(1e-30)).sqrt();
            flat.iter_mut().for_each(|p| *p = [p[0] * scale, p[1] * scale]);
            let theirs = stretch(&flat, &points, &corners);
            let tris: Vec<[u32; 3]> = faces.iter().map(|&f| mesh.triangles[f as usize]).collect();
            match flatten(&mesh.positions, &tris, None) {
                Some(mut mine) if theirs.is_none_or(|t| mine.stretch <= t) => {
                    mine.chart.faces = faces.clone();
                    (mine.chart, true)
                }
                _ => (Chart { faces: faces.clone(), corners, src, uv: flat }, false),
            }
        })
        .collect();
    let renewed = results.iter().filter(|r| r.1).count();
    let charts: Vec<Chart> = results.into_iter().map(|r| r.0).collect();
    let after_flatten = started.elapsed();
    let out = pack_charts(mesh, &charts, params)?;
    log(&format!("  relaxed {renewed} of {} islands on the surface as it is (the others keep xatlas's layout); took {:.2} s to flatten, {:.2} s to pack", charts.len(), after_flatten.as_secs_f32(), (started.elapsed() - after_flatten).as_secs_f32()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cube of `n` by `n` cells a side with every face its own patch, welded along the edges; `hole` leaves out the
    /// middle cell of one face.
    pub(super) fn cube_for_probe(n: u32) -> RawMesh {
        cube(n, false)
    }

    fn cube(n: u32, hole: bool) -> RawMesh {
        let mut weld: HashMap<[i64; 3], u32> = HashMap::new();
        let mut mesh = RawMesh::default();
        let mut patch: Vec<u32> = Vec::new();
        for (face, (axis, sign)) in [(0, 1.0f32), (0, -1.0), (1, 1.0), (1, -1.0), (2, 1.0), (2, -1.0)].into_iter().enumerate() {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let mut at = |i: u32, j: u32, mesh: &mut RawMesh| {
                let mut p = [0.0f32; 3];
                p[axis] = sign;
                p[u] = -1.0 + 2.0 * i as f32 / n as f32;
                p[v] = -1.0 + 2.0 * j as f32 / n as f32;
                let k = p.map(|c| (c * 1000.0).round() as i64);
                *weld.entry(k).or_insert_with(|| {
                    mesh.positions.push(p);
                    mesh.normals.push([0.0; 3]);
                    mesh.positions.len() as u32 - 1
                })
            };
            for i in 0..n {
                for j in 0..n {
                    if hole && face == 4 && i == n / 2 && j == n / 2 {
                        continue;
                    }
                    let (a, b, c, d) = (at(i, j, &mut mesh), at(i + 1, j, &mut mesh), at(i + 1, j + 1, &mut mesh), at(i, j + 1, &mut mesh));
                    let flip = (sign > 0.0) != (axis == 1);
                    for t in if flip { [[a, b, c], [a, c, d]] } else { [[a, c, b], [a, d, c]] } {
                        mesh.triangles.push(t);
                        patch.push(face as u32);
                    }
                }
            }
        }
        let mut edge: HashMap<(u32, u32), u32> = HashMap::new();
        for (f, t) in mesh.triangles.iter().enumerate() {
            for k in 0..3 {
                let e = key(t[k], t[(k + 1) % 3]);
                match edge.insert(e, patch[f]) {
                    Some(other) if other != patch[f] => mesh.patch_edges.push(e),
                    _ => {}
                }
            }
        }
        mesh.recompute_normals();
        mesh
    }

    fn island_count(mesh: &RawMesh, params: &UvParams) -> usize {
        labels(mesh, &mesh.positions, params, &mut |_| {}).unwrap().iter().collect::<HashSet<_>>().len()
    }

    #[test]
    fn a_mesh_with_no_marked_patches_is_refused() {
        let mut mesh = cube(2, false);
        mesh.patch_edges.clear();
        let err = crate::uvgen::generate(&mesh, &UvParams { patches: true, ..Default::default() }).unwrap_err();
        assert!(err.contains("patches"), "{err}");
    }

    #[test]
    fn each_patch_of_a_cube_is_an_island_when_nothing_may_join() {
        let mesh = cube(4, false);
        let params = UvParams { patches: true, join_patches: false, ..Default::default() };
        let uv = crate::uvgen::generate(&mesh, &params).unwrap();
        assert_eq!(uv.triangles.len(), mesh.triangles.len());
        let r = crate::meshquality::uv_report(&uv, 1024);
        eprintln!("{r}");
        assert!(r.overlap_fraction < 1e-4 && r.flipped == 0, "{r}");
        assert_eq!(r.islands, 6, "{r}");
        assert!(uv.uvs.iter().all(|t| (0.0..=1.0).contains(&t[0]) && (0.0..=1.0).contains(&t[1])));
    }

    #[test]
    fn faces_of_a_cube_that_unroll_flat_join_and_a_tight_limit_joins_none() {
        let mesh = cube(4, false);
        let loose = UvParams { patches: true, max_stretch: 1.3, ..Default::default() };
        let joined = island_count(&mesh, &loose);
        assert!((1..6).contains(&joined), "{joined} islands: two faces of a cube unroll flat, three round a corner do not");
        let uv = crate::uvgen::generate(&mesh, &loose).unwrap();
        let r = crate::meshquality::uv_report(&uv, 1024);
        eprintln!("{joined} islands\n{r}");
        assert!(r.overlap_fraction < 1e-4 && r.flipped == 0, "{r}");
        // Nothing can be stretched less than 1.
        assert_eq!(island_count(&mesh, &UvParams { patches: true, max_stretch: 0.99, ..Default::default() }), 6);
        // A face shares a quarter of its boundary with each neighbour: too little for a limit of a third.
        assert_eq!(island_count(&mesh, &UvParams { patches: true, min_border: 33.0, ..Default::default() }), 6);
    }

    #[test]
    fn a_ring_round_a_hole_is_cut_by_xatlas_and_the_atlas_stays_valid() {
        let mesh = cube(5, true);
        let uv = crate::uvgen::generate(&mesh, &UvParams { patches: true, join_patches: false, ..Default::default() }).unwrap();
        assert_eq!(uv.triangles.len(), mesh.triangles.len());
        let r = crate::meshquality::uv_report(&uv, 1024);
        eprintln!("{r}");
        assert!(r.overlap_fraction < 1e-4 && r.flipped == 0, "{r}");
        assert!(r.islands > 5, "{r}");
    }

    #[test]
    fn the_obj_keeps_the_mesh_connected_and_writes_quads_when_asked() {
        let mesh = cube(4, false);
        let uv = crate::uvgen::generate(&mesh, &UvParams { patches: true, join_patches: false, ..Default::default() }).unwrap();
        assert!(uv.positions.len() > mesh.positions.len(), "islands cut the points apart");
        let dir = std::env::temp_dir().join("geode-obj-test");
        std::fs::create_dir_all(&dir).unwrap();
        let (quads, triangles) = uv.write_obj_quads(&dir.join("cube.obj"), "cube").unwrap();
        let text = std::fs::read_to_string(dir.join("cube.obj")).unwrap();
        // One point per point of the cube, though the atlas cuts them apart; a UV for each cut point.
        assert_eq!(text.lines().filter(|l| l.starts_with("v ")).count(), mesh.positions.len());
        assert_eq!(text.lines().filter(|l| l.starts_with("vt ")).count(), uv.uvs.len());
        let faces: Vec<Vec<&str>> = text.lines().filter_map(|l| l.strip_prefix("f ")).map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(faces.iter().filter(|f| f.len() == 4).count(), quads);
        assert!(quads * 2 + triangles == mesh.triangles.len() && quads > mesh.triangles.len() / 4, "{quads} quads, {triangles} triangles");
        for face in faces.iter().flatten() {
            let v: usize = face.split('/').next().unwrap().parse().unwrap();
            assert!((1..=mesh.positions.len()).contains(&v));
        }
    }

    #[test]
    fn the_automatic_unwrap_relaxed_stays_overlap_free_and_inside_the_square() {
        let mesh = cube(5, false);
        let uv = crate::uvgen::generate(&mesh, &UvParams::default()).unwrap();
        assert_eq!(uv.triangles.len(), mesh.triangles.len());
        let r = crate::meshquality::uv_report(&uv, 1024);
        eprintln!("{r}");
        assert!(r.overlap_fraction < 1e-4 && r.flipped == 0, "{r}");
        assert!(uv.uvs.iter().all(|t| (0.0..=1.0).contains(&t[0]) && (0.0..=1.0).contains(&t[1])));
    }

    #[test]
    fn subdividing_keeps_the_patches() {
        let mesh = cube(2, false);
        let sub = crate::subdivide::subdivide(&mesh, &crate::subdivide::SubdivideParams::default()).unwrap();
        let params = UvParams { patches: true, join_patches: false, ..Default::default() };
        assert_eq!(sub.patch_edges.len(), 2 * mesh.patch_edges.len());
        assert_eq!(island_count(&sub, &params), 6);
    }

    #[test]
    fn a_quarter_cylinder_unrolls_without_stretch() {
        let (n, m) = (8u32, 8u32);
        let mut mesh = RawMesh::default();
        for i in 0..=n {
            for j in 0..=m {
                let a = std::f32::consts::FRAC_PI_2 * i as f32 / n as f32;
                mesh.positions.push([a.cos(), a.sin(), j as f32 / m as f32 * 2.0]);
            }
        }
        for i in 0..n {
            for j in 0..m {
                let v = |i: u32, j: u32| i * (m + 1) + j;
                mesh.triangles.push([v(i, j), v(i + 1, j), v(i + 1, j + 1)]);
                mesh.triangles.push([v(i, j), v(i + 1, j + 1), v(i, j + 1)]);
            }
        }
        let flat = flatten(&mesh.positions, &mesh.triangles, None).unwrap();
        assert!(flat.stretch < 1.02, "an unrolled cylinder is not stretched: {}", flat.stretch);
    }
}

#[cfg(test)]
mod pack_probe {
    use super::*;

    /// Does xatlas keep the islands it is handed as input UVs, and pack them?
    #[test]
    #[ignore]
    fn probe_input_uv_charts() {
        let mesh = super::tests::cube_for_probe(6);
        let uv = crate::uvgen::generate(&mesh, &UvParams { patches: true, join_patches: true, max_stretch: 1.3, ..Default::default() }).unwrap();
        let positions: Vec<f32> = uv.positions.iter().flatten().copied().collect();
        // World-sized UVs, as a unit of the surface (what the islands are in before packing).
        let uvs: Vec<f32> = uv.uvs.iter().flat_map(|t| [t[0] * 4.0, t[1] * 4.0]).collect();
        let indices: Vec<u32> = uv.triangles.iter().flatten().copied().collect();
        let decl = xatlas::MeshDecl {
            vertex_position_data: xatlas::MeshData::Contiguous(&positions),
            vertex_uv_data: Some(xatlas::MeshData::WithStride { data: bytemuck::cast_slice(&uvs), stride: 8 }),
            index_data: Some(xatlas::IndexData::U32(&indices)),
            face_count: uv.triangles.len() as u32,
            ..Default::default()
        };
        let mut atlas = xatlas::Xatlas::new();
        atlas.add_mesh(&decl).unwrap();
        atlas.generate(&xatlas::ChartOptions { use_input_mesh_uvs: true, max_cost: 1.0e6, ..Default::default() }, &xatlas::PackOptions { resolution: 1024, padding: 4, rotate_charts: true, ..Default::default() });
        let meshes = atlas.meshes();
        let m = meshes.first().unwrap();
        eprintln!("input islands {}, xatlas charts {} types {:?}", uv.triangles.iter().map(|t| uv.uvs[t[0] as usize].map(|x| (x * 1e5) as i64)).collect::<std::collections::HashSet<_>>().len(), m.chart_array.len(), m.chart_array.iter().map(|c| format!("{:?}", c.type_)).collect::<Vec<_>>());
        let out_uv: Vec<[f64; 2]> = m.vertex_array.iter().map(|v| [v.uv[0] as f64, v.uv[1] as f64]).collect();
        let at: Vec<[f64; 3]> = m.vertex_array.iter().map(|v| uv.positions[v.xref as usize].map(|c| c as f64)).collect();
        let tris: Vec<[u32; 3]> = m.index_array.as_chunks::<3>().0.iter().map(|t| [t[0], t[1], t[2]]).collect();
        eprintln!("stretch after xatlas packing {:?}", stretch(&out_uv, &at, &tris));
        eprintln!("atlas {}x{}", atlas.width(), atlas.height());
    }
}
