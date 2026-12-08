//! Tile Garden's judgement of a layout (`www/geom.js` in the Tile Garden repo): squareness, the fold test, the score
//! and the settle, to rank the candidates of `tile`.

use super::super::{V3, add, cross, dot, len, mul, sub, unit};

/// Two directions across `n`, with `n` a right-handed frame.
pub(in crate::quadfield) fn basis(n: V3) -> (V3, V3) {
    let u = unit(cross(n, if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }));
    (u, cross(n, u))
}

pub(in crate::quadfield) fn squareness(ps: [V3; 4]) -> f64 {
    let sides: Vec<f64> = (0..4).map(|i| len(sub(ps[(i + 1) % 4], ps[i]))).collect();
    let normal = cross(sub(ps[2], ps[0]), sub(ps[3], ps[1]));
    let mut off = 0.0;
    for i in 0..4 {
        let (u, v) = (unit(sub(ps[(i + 1) % 4], ps[i])), unit(sub(ps[(i + 3) % 4], ps[i])));
        let mut a = dot(u, v).clamp(-1.0, 1.0).acos().to_degrees();
        if dot(cross(u, v), normal) < 0.0 {
            a = 360.0 - a;
        }
        off += (a - 90.0).abs();
    }
    let most = sides.iter().copied().fold(0.0, f64::max);
    let s = sides.iter().copied().fold(f64::MAX, f64::min) / if most > 0.0 { most } else { 1.0 } * (1.0 - off / 4.0 / 90.0).max(0.0);
    if s > 1.0 - 1e-9 { 1.0 } else { s }
}

/// A quad that is folded over, has a flat or needle corner, or faces away from `n`.
pub(in crate::quadfield) fn bad(ps: [V3; 4], n: V3) -> bool {
    let mut convex = 0;
    for i in 0..4 {
        let (u, v) = (sub(ps[(i + 1) % 4], ps[i]), sub(ps[(i + 3) % 4], ps[i]));
        let s = dot(cross(u, v), n) / (len(u) * len(v)).max(1e-300);
        if s.abs() < 0.12 {
            return true;
        }
        if s > 0.0 {
            convex += 1;
        }
    }
    dot(cross(sub(ps[2], ps[0]), sub(ps[3], ps[1])), n) <= 0.0 || convex < 3
}

fn corners(points: &[V3], q: &[u32; 4]) -> [V3; 4] {
    q.map(|i| points[i as usize])
}

fn centre(ps: &[V3; 4]) -> V3 {
    mul(ps.iter().fold([0.0; 3], |s, &p| add(s, p)), 0.25)
}

/// The game's score: mean squareness, less for more tiles than `par`.
pub(super) fn score(points: &[V3], quads: &[[u32; 4]], par: f64) -> f64 {
    if quads.is_empty() {
        return 0.0;
    }
    let mean = quads.iter().map(|q| squareness(corners(points, q))).sum::<f64>() / quads.len() as f64;
    100.0 * mean * (par / quads.len() as f64).min(1.0).powf(0.3)
}

pub(super) fn any_bad(points: &[V3], quads: &[[u32; 4]], normal: &dyn Fn(V3) -> V3) -> bool {
    quads.iter().any(|q| {
        let ps = corners(points, q);
        bad(ps, normal(centre(&ps)))
    })
}

/// Whether `p` is inside the quad, seen along `n` (geom.js `inQuad` with margin 0).
fn inside(p: V3, ps: [V3; 4], n: V3) -> bool {
    let c = centre(&ps);
    let size = (0..4).map(|i| len(sub(ps[(i + 1) % 4], ps[i]))).sum::<f64>() / 4.0;
    let rel = sub(p, c);
    if dot(rel, n).abs() > 0.5 * size || len(rel) > 3.0 * size {
        return false;
    }
    let (u, v) = basis(n);
    let (x, y) = (dot(rel, u), dot(rel, v));
    let pp: Vec<(f64, f64)> = ps.iter().map(|&q| (dot(sub(q, c), u), dot(sub(q, c), v))).collect();
    let mut odd = false;
    let mut j = 3;
    for i in 0..4 {
        let ((ax, ay), (bx, by)) = (pp[j], pp[i]);
        if (ay > y) != (by > y) && x < ax + (y - ay) / (by - ay) * (bx - ax) {
            odd = !odd;
        }
        j = i;
    }
    odd
}

/// The game's settle (geom.js `relax`), repeated until nothing moves more than 0.002 spacings, at most `rounds` times.
/// The first `fixed` points (the border) never move. Every point is assumed to be inside a complete layout.
#[allow(clippy::too_many_arguments)]
pub(in crate::quadfield) fn relax(points: &mut [V3], quads: &[[u32; 4]], fixed: usize, spacing: f64, rounds: usize, project: &dyn Fn(V3) -> V3, normal: &dyn Fn(V3) -> V3) {
    let n = points.len();
    let mut mine: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut ring: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (qi, q) in quads.iter().enumerate() {
        for k in 0..4 {
            let i = q[k] as usize;
            mine[i].push(qi);
            for j in [q[(k + 1) % 4], q[(k + 3) % 4]] {
                if !ring[i].contains(&j) {
                    ring[i].push(j);
                }
            }
        }
    }
    // The quads near each point, for the test that it does not move into one.
    let near: Vec<Vec<usize>> = (0..n).map(|i| {
        let mut list: Vec<usize> = ring[i].iter().flat_map(|&j| mine[j as usize].iter().copied()).filter(|qi| !quads[*qi].contains(&(i as u32))).collect();
        list.sort_unstable();
        list.dedup();
        list
    }).collect();
    let quad_normal = |points: &[V3], q: &[u32; 4]| {
        let ps = corners(points, q);
        unit(ps.iter().fold(normal(centre(&ps)), |s, &p| add(s, normal(p))))
    };
    for _ in 0..rounds {
        let mut target = vec![[0.0; 3]; n];
        let mut count = vec![0usize; n];
        for q in quads {
            let ps = corners(points, q);
            let c = centre(&ps);
            let qn = unit(cross(sub(ps[2], ps[0]), sub(ps[3], ps[1])));
            let (u, v) = basis(qn);
            let (mut sin, mut cos) = (0.0, 0.0);
            for (k, p) in ps.iter().enumerate() {
                let (x, y) = (dot(sub(*p, c), u), dot(sub(*p, c), v));
                let a = k as f64 * std::f64::consts::FRAC_PI_2;
                cos += x * a.cos() + y * a.sin();
                sin += y * a.cos() - x * a.sin();
            }
            let turn = sin.atan2(cos);
            let side = ((0..4).map(|i| len(sub(ps[(i + 1) % 4], ps[i]))).sum::<f64>() / 4.0 + spacing) / 2.0;
            let r = side / std::f64::consts::SQRT_2;
            for (k, &i) in q.iter().enumerate() {
                let t = turn + k as f64 * std::f64::consts::FRAC_PI_2;
                target[i as usize] = add(target[i as usize], add(c, add(mul(u, r * t.cos()), mul(v, r * t.sin()))));
                count[i as usize] += 1;
            }
        }
        let normals: Vec<V3> = quads.iter().map(|q| quad_normal(points, q)).collect();
        let mut moved: f64 = 0.0;
        for i in fixed..n {
            if count[i] == 0 {
                continue;
            }
            let goal = mul(target[i], 1.0 / count[i] as f64);
            let around = mul(ring[i].iter().fold([0.0; 3], |s, &j| add(s, points[j as usize])), 1.0 / ring[i].len() as f64);
            let goal = mul(add(goal, around), 0.5);
            let old = points[i];
            let was_ok: Vec<bool> = mine[i].iter().map(|&qi| !bad(corners(points, &quads[qi]), normals[qi])).collect();
            for step in [0.5, 0.2] {
                let p = project(add(old, mul(sub(goal, old), step)));
                points[i] = p;
                let flips = mine[i].iter().zip(&was_ok).any(|(&qi, &ok)| ok && bad(corners(points, &quads[qi]), normals[qi]));
                let enters = !flips && near[i].iter().any(|&qi| {
                    let ps = corners(points, &quads[qi]);
                    inside(p, ps, normals[qi]) && !inside(old, ps, normals[qi])
                });
                if !flips && !enters {
                    moved = moved.max(len(sub(p, old)));
                    break;
                }
                points[i] = old;
            }
        }
        if moved <= 0.002 * spacing {
            break;
        }
    }
}
