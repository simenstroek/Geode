//! Prototype (GEODE_LAYOUT_FILL=ring|span in the scoreboard test only): every border gets evenly spaced points from
//! its own length, and each patch is filled on its own in a flat chart of its shape. No count solver, no chunking.
//! ring: a straight grid inside, stitched to the border. span: rows from side to side, ending where counts differ.

use super::patches::{Label, Layout, edges_of};
use super::*;
use crate::sdf_model::{Primitive, PrimitiveKind, into_frame};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type P2 = [f64; 2];

fn sub2(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}
fn lerp2(a: P2, b: P2, t: f64) -> P2 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}
fn far(a: P2, b: P2) -> f64 {
    sub2(a, b)[0].hypot(sub2(a, b)[1])
}
fn area2(a: P2, b: P2, c: P2) -> f64 {
    let (u, v) = (sub2(b, a), sub2(c, a));
    u[0] * v[1] - u[1] * v[0]
}

/// Joins neighbouring patches of one face of one shape (only our own cuts apart) while the union stays a disk.
pub(super) fn merge(layout: &Layout, labels: &[Label], patch: &mut [u32], edges: &[((u32, u32), Vec<usize>)], v: &[V3]) {
    let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
    let owner: BTreeMap<u32, (usize, usize, u8)> = members.iter().map(|(&p, f)| {
        let mut count: BTreeMap<(usize, usize, u8), usize> = BTreeMap::new();
        f.iter().for_each(|&i| *count.entry((labels[i].0, labels[i].1, labels[i].2)).or_default() += 1);
        (p, count.into_iter().max_by_key(|c| c.1).unwrap().0)
    }).collect();
    let mut refused: BTreeSet<(u32, u32)> = BTreeSet::new();
    loop {
        let mut shared: BTreeMap<(u32, u32), f64> = BTreeMap::new();
        for ((a, b), f) in edges {
            if let [i, j] = f[..] {
                let (p, q) = (patch[i].min(patch[j]), patch[i].max(patch[j]));
                if p != q && owner[&p] == owner[&q] && !refused.contains(&(p, q)) {
                    *shared.entry((p, q)).or_default() += len(sub(v[*a as usize], v[*b as usize]));
                }
            }
        }
        let Some((&(p, q), _)) = shared.iter().max_by(|a, b| a.1.total_cmp(b.1)) else { return };
        let mut trial = patch.to_vec();
        let moved = members[&q].clone();
        moved.iter().for_each(|&i| trial[i] = p);
        let mut union = members[&p].clone();
        union.extend(&moved);
        if layout.corners(&trial, &union).is_some() {
            patch.copy_from_slice(&trial);
            members.insert(p, union);
            members.remove(&q);
            refused.retain(|r| r.0 != p && r.1 != p);
        } else {
            refused.insert((p, q));
        }
    }
}

/// A patch flattened: its shape's own directions, in lengths of the surface, triangles counter-clockwise.
fn chart(v: &[V3], triangles: &[[u32; 3]], faces: &[usize], shape: Option<(&Primitive, u8)>, assembly: &dyn Fn(V3) -> V3) -> (HashMap<u32, P2>, bool, bool) {
    let mut ids: Vec<u32> = faces.iter().flat_map(|&i| triangles[i]).collect();
    ids.sort();
    ids.dedup();
    // A chart that squashes the patch (a side seen end on) is no chart.
    let surface: f64 = faces.iter().map(|&i| {
        let [a, b, c] = triangles[i].map(|k| v[k as usize]);
        len(cross(sub(b, a), sub(c, a)))
    }).sum();
    let flipped = |uv: &HashMap<u32, P2>| {
        let areas: Vec<f64> = faces.iter().map(|&i| area2(uv[&triangles[i][0]], uv[&triangles[i][1]], uv[&triangles[i][2]])).collect();
        let total: f64 = areas.iter().sum();
        let against: f64 = areas.iter().filter(|a| **a * total < 0.0).map(|a| a.abs()).sum();
        (total, against / areas.iter().map(|a| a.abs()).sum::<f64>().max(1e-30))
    };
    // A polygon's side is flat: its best plane (below) is its chart.
    if let Some((s, face)) = shape.filter(|(s, face)| !matches!(s.kind, PrimitiveKind::Polygon | PrimitiveKind::Prism) || *face < 3) {
        let local: HashMap<u32, V3> = ids.iter().map(|&i| (i, into_frame(&s.frame, sub(assembly(v[i as usize]), s.centre)))).collect();
        let flat = match s.kind {
            PrimitiveKind::Box => Some([0, 1, 2].into_iter().filter(|&k| k != face as usize / 2).collect::<Vec<_>>()),
            PrimitiveKind::Cylinder if face != 0 => Some(vec![0, 2]),
            PrimitiveKind::Polygon => Some(vec![0, 2]),
            PrimitiveKind::Prism => Some(vec![0, 1]),
            _ => None,
        };
        let mut uv: HashMap<u32, P2> = match flat {
            Some(k) => ids.iter().map(|i| (*i, [local[i][k[0]], local[i][k[1]]])).collect(),
            None => {
                // Around the shape's axis, unwrapped by walking the patch, at its mean radius.
                let radius = ids.iter().map(|i| local[i][0].hypot(local[i][2])).sum::<f64>() / ids.len() as f64;
                let angle = |i: u32| local[&i][2].atan2(local[&i][0]);
                let mut turn: HashMap<u32, f64> = HashMap::new();
                turn.insert(triangles[faces[0]][0], angle(triangles[faces[0]][0]));
                let mut left = faces.to_vec();
                while !left.is_empty() {
                    let before = left.len();
                    left.retain(|&i| {
                        let Some(&known) = triangles[i].iter().find(|a| turn.contains_key(a)) else { return true };
                        for a in triangles[i] {
                            let from = turn[&known];
                            let step = (angle(a) - from + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                            turn.entry(a).or_insert(from + step);
                        }
                        false
                    });
                    if left.len() == before {
                        break;
                    }
                }
                ids.iter().map(|&i| (i, [turn.get(&i).copied().unwrap_or_else(|| angle(i)) * radius, local[&i][1]])).collect()
            }
        };
        let (total, wrong) = flipped(&uv);
        if wrong < 0.03 && (0.75..1.3).contains(&(total.abs() / surface)) {
            if total < 0.0 {
                uv.values_mut().for_each(|p| p[0] = -p[0]);
            }
            return (uv, true, true);
        }
    }
    // Its best plane.
    let normal = unit(faces.iter().fold([0.0; 3], |s, &i| {
        let [a, b, c] = triangles[i].map(|k| v[k as usize]);
        add(s, cross(sub(b, a), sub(c, a)))
    }));
    let across = unit(cross(normal, if normal[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] }));
    let up = cross(normal, across);
    let uv: HashMap<u32, P2> = ids.iter().map(|&i| (i, [dot(v[i as usize], across), dot(v[i as usize], up)])).collect();
    let (total, wrong) = flipped(&uv);
    let clean = wrong < 0.03 && total.abs() / surface.max(1e-30) > 0.75;
    (uv, false, clean)
}

/// The shape and face most of the triangles belong to.
fn majority(labels: &[Label], faces: &[usize]) -> Label {
    let mut count: BTreeMap<(usize, usize, u8), (usize, Label)> = BTreeMap::new();
    faces.iter().for_each(|&i| count.entry((labels[i].0, labels[i].1, labels[i].2)).or_insert((0, labels[i])).0 += 1);
    count.values().max_by_key(|c| c.0).unwrap().1
}

struct Mesh {
    positions: Vec<V3>,
    faces: Vec<Vec<u32>>,
}

/// The cheapest faces between the chain `a` and the chain `b` on its left, both running the same way.
fn zip(mesh: &mut Mesh, a: &[(u32, P2)], b: &[(u32, P2)]) {
    // (steps along a, steps along b): quad, corner quads (three points on one side), triangles.
    const STEPS: [(usize, usize); 5] = [(1, 1), (2, 0), (0, 2), (1, 0), (0, 1)];
    let face = |i: usize, j: usize, (di, dj): (usize, usize)| -> Vec<(u32, P2)> {
        a[i..=i + di].iter().chain(b[j..=j + dj].iter().rev()).copied().collect()
    };
    let cost = |f: &[(u32, P2)]| {
        let n = f.len();
        let ideal = if n == 4 { 90.0 } else { 60.0 };
        let bend: f64 = (0..n).map(|k| {
            let (p, next, before) = (f[k].1, f[(k + 1) % n].1, f[(k + n - 1) % n].1);
            let (u, w) = (sub2(next, p), sub2(before, p));
            let angle = (u[0] * w[1] - u[1] * w[0]).atan2(u[0] * w[0] + u[1] * w[1]).to_degrees().rem_euclid(360.0);
            ((angle - ideal) / 90.0).powi(2) + if angle >= 178.0 || angle < 2.0 { 20.0 } else { 0.0 }
        }).sum();
        let length: f64 = (0..n).map(|k| far(f[k].1, f[(k + 1) % n].1)).sum::<f64>();
        // Long faces cost more, so the stitching stays local.
        (bend + if n == 3 { 0.6 } else { 0.0 }, length)
    };
    let (n, m) = (a.len(), b.len());
    let unit_length = a.windows(2).map(|w| far(w[0].1, w[1].1)).sum::<f64>() / (n.max(2) - 1) as f64;
    let mut best = vec![(f64::INFINITY, 0usize); n * m];
    best[0].0 = 0.0;
    for i in 0..n {
        for j in 0..m {
            let here = best[i * m + j].0;
            if !here.is_finite() {
                continue;
            }
            for (s, &(di, dj)) in STEPS.iter().enumerate() {
                if i + di >= n || j + dj >= m {
                    continue;
                }
                let (bend, length) = cost(&face(i, j, (di, dj)));
                let total = here + bend + 0.2 * (length / unit_length.max(1e-12) - 4.0).max(0.0);
                if total < best[(i + di) * m + j + dj].0 {
                    best[(i + di) * m + j + dj] = (total, s);
                }
            }
        }
    }
    let (mut i, mut j) = (n - 1, m - 1);
    while i + j > 0 {
        let step = STEPS[best[i * m + j].1];
        i -= step.0;
        j -= step.1;
        mesh.faces.push(face(i, j, step).iter().map(|p| p.0).collect());
    }
}

/// Is `p` inside the polygon, and how far from its border.
fn inside(poly: &[(u32, P2)], p: P2) -> (bool, f64) {
    let (mut odd, mut near) = (false, f64::INFINITY);
    for k in 0..poly.len() {
        let (a, b) = (poly[k].1, poly[(k + 1) % poly.len()].1);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            odd = !odd;
        }
        let d = sub2(b, a);
        let t = ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-30);
        near = near.min(far(p, lerp2(a, b, t.clamp(0.0, 1.0))));
    }
    (odd, near)
}

/// No grid fits: stitch the border to itself, between its two farthest points.
fn lens(mesh: &mut Mesh, border: &[(u32, P2)]) {
    let n = border.len();
    if n <= 4 {
        if n >= 3 {
            mesh.faces.push(border.iter().map(|p| p.0).collect());
        }
        return;
    }
    let (p, q) = (0..n).flat_map(|i| (i + 2..n).map(move |j| (i, j))).filter(|&(i, j)| i + n - j >= 2)
        .max_by(|x, y| far(border[x.0].1, border[x.1].1).total_cmp(&far(border[y.0].1, border[y.1].1))).unwrap();
    let a: Vec<_> = (p..=q).map(|i| border[i]).collect();
    let b: Vec<_> = (q + 1..p + n).rev().map(|i| border[i % n]).collect();
    zip(mesh, &a, &b);
}

/// A: a straight grid wherever it is half a quad clear of the border, and one band of faces out to the border.
fn ring(mesh: &mut Mesh, border: &[(u32, P2)], h: f64, lift: &mut dyn FnMut(&mut Mesh, P2) -> u32) {
    let low = border.iter().fold([f64::MAX; 2], |m, p| [m[0].min(p.1[0]), m[1].min(p.1[1])]);
    let high = border.iter().fold([f64::MIN; 2], |m, p| [m[0].max(p.1[0]), m[1].max(p.1[1])]);
    // The spacing that fits the extent a whole number of times, so a rectangle comes out exactly.
    let count = [0, 1].map(|k| (((high[k] - low[k]) / h).round() as usize).clamp(1, 600));
    let step = [0, 1].map(|k| (high[k] - low[k]) / count[k] as f64);
    let at = |i: usize, j: usize| [low[0] + i as f64 * step[0], low[1] + j as f64 * step[1]];
    let good: BTreeSet<(usize, usize)> = (0..=count[0]).flat_map(|i| (0..=count[1]).map(move |j| (i, j))).filter(|&(i, j)| {
        let (within, off) = inside(border, at(i, j));
        within && off >= 0.55 * step[0].min(step[1])
    }).collect();
    let mut cells: BTreeSet<(usize, usize)> = good.iter().copied().filter(|&(i, j)| [(i + 1, j), (i, j + 1), (i + 1, j + 1)].iter().all(|c| good.contains(c))).collect();
    // The largest connected block, with no two cells meeting only at a point.
    loop {
        let mut left = cells.clone();
        let mut largest = BTreeSet::new();
        while let Some(first) = left.pop_first() {
            let mut block = vec![first];
            let mut k = 0;
            while k < block.len() {
                let (i, j) = block[k];
                for c in [(i + 1, j), (i, j + 1), (i.wrapping_sub(1), j), (i, j.wrapping_sub(1))] {
                    if left.remove(&c) {
                        block.push(c);
                    }
                }
                k += 1;
            }
            if block.len() > largest.len() {
                largest = block.into_iter().collect();
            }
        }
        cells = largest;
        let pinch = cells.iter().copied().find(|&(i, j)| {
            [(i + 1, j + 1, (i + 1, j), (i, j + 1)), (i.wrapping_sub(1), j + 1, (i.wrapping_sub(1), j), (i, j + 1))]
                .iter().any(|&(a, b, c, d)| cells.contains(&(a, b)) && !cells.contains(&c) && !cells.contains(&d))
        });
        let Some(pinch) = pinch else { break };
        cells.remove(&pinch);
    }
    if cells.is_empty() {
        return lens(mesh, border);
    }
    let mut node: BTreeMap<(usize, usize), (u32, P2)> = BTreeMap::new();
    let mut sides: BTreeSet<((usize, usize), (usize, usize))> = BTreeSet::new();
    for &(i, j) in &cells {
        let corners = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)];
        let face: Vec<u32> = corners.iter().map(|&(a, b)| node.entry((a, b)).or_insert_with(|| (lift(mesh, at(a, b)), at(a, b))).0).collect();
        mesh.faces.push(face);
        for k in 0..4 {
            let (a, b) = (corners[k], corners[(k + 1) % 4]);
            if !sides.remove(&(b, a)) {
                sides.insert((a, b));
            }
        }
    }
    let next: BTreeMap<_, _> = sides.into_iter().collect();
    let start = *next.keys().next().unwrap();
    let (mut loop_, mut here) = (Vec::new(), start);
    loop {
        loop_.push(node[&here]);
        here = next[&here];
        if here == start || loop_.len() > next.len() {
            break;
        }
    }
    // Open the band where border and grid are closest, and stitch once around.
    let nearest = |p: P2| (0..loop_.len()).min_by(|&i, &j| far(loop_[i].1, p).total_cmp(&far(loop_[j].1, p))).unwrap();
    let from = (0..border.len()).min_by(|&i, &j| far(border[i].1, loop_[nearest(border[i].1)].1).total_cmp(&far(border[j].1, loop_[nearest(border[j].1)].1))).unwrap();
    let to = nearest(border[from].1);
    let a: Vec<_> = (0..=border.len()).map(|k| border[(from + k) % border.len()]).collect();
    let b: Vec<_> = (0..=loop_.len()).map(|k| loop_[(to + k) % loop_.len()]).collect();
    zip(mesh, &a, &b);
}

/// The point a share `t` of the way along a chain, by length.
fn along2(chain: &[(u32, P2)], t: f64) -> P2 {
    let total: f64 = chain.windows(2).map(|w| far(w[0].1, w[1].1)).sum();
    let mut left = t * total;
    for w in chain.windows(2) {
        let step = far(w[0].1, w[1].1);
        if left <= step {
            return lerp2(w[0].1, w[1].1, left / step.max(1e-30));
        }
        left -= step;
    }
    chain[chain.len() - 1].1
}

/// B: four sides, rows from the left side to the right, each row as many points as lies between bottom and top.
fn span(mesh: &mut Mesh, border: &[(u32, P2)], h: f64, lift: &mut dyn FnMut(&mut Mesh, P2) -> u32) {
    let n = border.len();
    if n <= 4 {
        return lens(mesh, border);
    }
    let length: Vec<f64> = (0..n).map(|i| far(border[i].1, border[(i + 1) % n].1)).collect();
    let total: f64 = length.iter().sum();
    let s: Vec<f64> = length.iter().scan(0.0, |a, l| {
        let at = *a;
        *a += l;
        Some(at)
    }).collect();
    let apart = |i: usize, j: usize| {
        let d = (s[i] - s[j]).abs();
        d.min(total - d)
    };
    // How much the border turns at each point, looking about a quad either way.
    let turn: Vec<f64> = (0..n).map(|i| {
        let find = |dir: usize| (1..n).map(|k| (i + k * dir) % n).find(|&j| apart(i, j) >= 0.9 * h).unwrap_or((i + dir) % n);
        let (before, after) = (border[find(n - 1)].1, border[find(1)].1);
        let (u, w) = (sub2(border[i].1, before), sub2(after, border[i].1));
        (u[0] * w[1] - u[1] * w[0]).atan2(u[0] * w[0] + u[1] * w[1]) + 0.3 * area2(border[(i + n - 1) % n].1, border[i].1, border[(i + 1) % n].1).signum() * 1e-3
    }).collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| turn[j].total_cmp(&turn[i]));
    let mut corners: Vec<usize> = Vec::new();
    for &i in &order {
        if corners.len() < 4 && turn[i] > 0.6 && corners.iter().all(|&c| apart(i, c) > (total / 12.0).min(2.5 * h)) {
            corners.push(i);
        }
    }
    if corners.is_empty() {
        corners.push(order[0]);
    }
    // Too few real corners: split the longest stretch between them.
    while corners.len() < 4 {
        corners.sort();
        let gap = |k: usize| {
            let (a, b) = (corners[k], corners[(k + 1) % corners.len()]);
            let d = (s[b] - s[a]).rem_euclid(total);
            if corners.len() == 1 { total } else { d }
        };
        let k = (0..corners.len()).max_by(|&i, &j| gap(i).total_cmp(&gap(j))).unwrap();
        let middle = (s[corners[k]] + gap(k) / 2.0) % total;
        let Some(i) = (0..n).filter(|i| !corners.contains(i)).min_by(|&i, &j| (s[i] - middle).abs().total_cmp(&(s[j] - middle).abs())) else { return lens(mesh, border) };
        corners.push(i);
    }
    corners.sort();
    let side = |k: usize| {
        let (a, b) = (corners[k], corners[(k + 1) % 4]);
        (0..=(b + n - a) % n).map(|i| border[(a + i) % n]).collect::<Vec<_>>()
    };
    rows(mesh, [side(0), side(1), side(2), side(3)], lift);
}

/// The four sides of a piece, in order round it, filled with rows from one side to the other.
fn rows(mesh: &mut Mesh, mut four: [Vec<(u32, P2)>; 4], lift: &mut dyn FnMut(&mut Mesh, P2) -> u32) {
    // Rows run between the two sides that make them most evenly spaced: turn so left and right differ least.
    let differ = |a: &Vec<(u32, P2)>, b: &Vec<(u32, P2)>| a.len().abs_diff(b.len()) as f64 / a.len().max(b.len()) as f64;
    if differ(&four[0], &four[2]) < differ(&four[1], &four[3]) {
        four.rotate_left(1);
    }
    let [bottom, right, mut top, mut left] = four;
    top.reverse();
    left.reverse();
    let count_rows = left.len().max(right.len()) - 1;
    let (nb, nt) = ((bottom.len() - 1) as f64, (top.len() - 1) as f64);
    let mut below = bottom.clone();
    for j in 1..=count_rows {
        let w = j as f64 / count_rows as f64;
        let above = if j == count_rows {
            top.clone()
        } else {
            let pick = |side: &[(u32, P2)]| side[(w * (side.len() - 1) as f64).round() as usize];
            let (l, r) = (pick(&left), pick(&right));
            let count = (nb + (nt - nb) * w).round().max(1.0) as usize;
            let mix = |u: f64| lerp2(along2(&bottom, u), along2(&top, u), w);
            let (start, end) = (sub2(l.1, mix(0.0)), sub2(r.1, mix(1.0)));
            let mut row = vec![l];
            for i in 1..count {
                let u = i as f64 / count as f64;
                let m = mix(u);
                let p = [m[0] + start[0] * (1.0 - u) + end[0] * u, m[1] + start[1] * (1.0 - u) + end[1] * u];
                row.push((lift(mesh, p), p));
            }
            row.push(r);
            row
        };
        // An end the two rows share is dropped from the upper one, which keeps its edge as the end of the strip.
        let from = (above[0].0 == below[0].0) as usize;
        let to = above.len() - (above[above.len() - 1].0 == below[below.len() - 1].0) as usize;
        if from < to {
            zip(mesh, &below, &above[from..to]);
        } else {
            lens(mesh, &below);
        }
        // shortcut: sides of unequal count are stitched, not solved; equal counts need the border points to agree.
        below = above;
    }
}

/// How the border turns at each point (positive: a convex corner), looking about a quad either way, and the
/// directions it arrives and leaves by.
fn turns(border: &[(u32, P2)], h: f64) -> Vec<(f64, P2, P2)> {
    let n = border.len();
    (0..n).map(|i| {
        let find = |dir: usize| {
            let mut gone = 0.0;
            let mut at = i;
            for _ in 1..n / 2 {
                let next = (at + dir) % n;
                gone += far(border[at].1, border[next].1);
                at = next;
                if gone >= 0.9 * h {
                    break;
                }
            }
            border[at].1
        };
        let (before, after) = (find(n - 1), find(1));
        let (u, w) = (sub2(border[i].1, before), sub2(after, border[i].1));
        ((u[0] * w[1] - u[1] * w[0]).atan2(u[0] * w[0] + u[1] * w[1]), u, w)
    }).collect()
}

/// The corners: the sharpest point of each run that turns by more than 40 degrees. (convex, reflex)
fn corner_counts(border: &[(u32, P2)], h: f64) -> (usize, usize) {
    let t = turns(border, h);
    let n = border.len();
    let mut taken: Vec<usize> = Vec::new();
    let mut order: Vec<usize> = (0..n).filter(|&i| t[i].0.abs() > 0.7).collect();
    order.sort_by(|&i, &j| t[j].0.abs().total_cmp(&t[i].0.abs()));
    for i in order {
        if taken.iter().all(|&c| far(border[i].1, border[c].1) > 1.6 * h) {
            taken.push(i);
        }
    }
    let convex = taken.iter().filter(|&&i| t[i].0 > 0.0).count();
    (convex, taken.len() - convex)
}

fn crosses(a: P2, b: P2, c: P2, d: P2) -> bool {
    area2(a, b, c) * area2(a, b, d) < 0.0 && area2(c, d, a) * area2(c, d, b) < 0.0
}

/// The straight cut that best leaves the border at a right angle or runs on from it, as border indices.
fn best_cut(border: &[(u32, P2)], h: f64) -> Option<(usize, usize)> {
    let n = border.len();
    let t = turns(border, h);
    let across: f64 = (0..n).map(|k| area2([0.0; 2], border[k].1, border[(k + 1) % n].1)).sum::<f64>().abs().sqrt().max(h);
    // The penalty of leaving the border at `i` towards `to`: both angles it makes want to be 90 or 180 degrees.
    let end = |i: usize, to: P2| -> Option<f64> {
        let (turn, _, out) = t[i];
        let inner = std::f64::consts::PI - turn;
        let d = sub2(to, border[i].1);
        let first = (out[0] * d[1] - out[1] * d[0]).atan2(out[0] * d[0] + out[1] * d[1]).rem_euclid(std::f64::consts::TAU);
        let second = inner - first;
        if first < 0.6 || second < 0.6 {
            return None;
        }
        let off = |a: f64| {
            let q = a / std::f64::consts::FRAC_PI_2;
            (q - q.round().clamp(1.0, 2.0)).powi(2)
        };
        // An inward corner is the place to cut from.
        Some(off(first) + off(second) - if turn < -0.7 { 0.5 } else { 0.0 })
    };
    let mut candidates: Vec<(f64, usize, usize)> = Vec::new();
    for i in 0..n {
        for j in i + 3..n {
            if i + n - j < 3 {
                continue;
            }
            let (Some(a), Some(b)) = (end(i, border[j].1), end(j, border[i].1)) else { continue };
            candidates.push((4.0 * (a + b) + far(border[i].1, border[j].1) / across, i, j));
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best: Option<(f64, usize, usize)> = None;
    let mut seen = 0;
    for (cost, i, j) in candidates {
        let (a, b) = (border[i].1, border[j].1);
        let clear = inside(border, lerp2(a, b, 0.5)).0
            && (0..n).all(|k| !crosses(a, b, border[k].1, border[(k + 1) % n].1))
            && (1..8).all(|k| {
                let p = lerp2(a, b, k as f64 / 8.0);
                far(p, a).min(far(p, b)) < 0.8 * h || inside(border, p).1 > 0.6 * h
            });
        if !clear {
            continue;
        }
        // How far each half is from four corners and no inward one.
        let half = |from: usize, to: usize| {
            let mut piece: Vec<(u32, P2)> = (0..=(to + n - from) % n).map(|k| border[(from + k) % n]).collect();
            let (p, q) = (piece[piece.len() - 1].1, piece[0].1);
            let steps = (far(p, q) / h).round() as usize;
            piece.extend((1..steps).map(|k| (u32::MAX, lerp2(p, q, k as f64 / steps as f64))));
            let (convex, reflex) = corner_counts(&piece, h);
            convex.abs_diff(4) as f64 * 0.5 + reflex as f64
        };
        let total = cost + half(i, j) + half(j, i);
        if best.is_none_or(|b| total < b.0) {
            best = Some((total, i, j));
        }
        seen += 1;
        if seen == 80 {
            break;
        }
    }
    best.map(|b| (b.1, b.2))
}

/// B with the patch first cut into four-sided pieces; the cuts run between points the border already has.
fn cut(mesh: &mut Mesh, border: &[(u32, P2)], h: f64, depth: usize, lift: &mut dyn FnMut(&mut Mesh, P2) -> u32) {
    let n = border.len();
    if n <= 6 {
        return lens(mesh, border);
    }
    let (convex, reflex) = corner_counts(border, h);
    // A round disk has no sides to follow: a straight grid suits it.
    if convex == 0 && reflex == 0 {
        return ring(mesh, border, h, lift);
    }
    if (convex == 4 && reflex == 0) || (convex == 3 && reflex == 0 && n <= 16) || depth == 14 {
        return span(mesh, border, h, lift);
    }
    let Some((i, j)) = best_cut(border, h) else { return span(mesh, border, h, lift) };
    let (a, b) = (border[i], border[j]);
    let steps = ((far(a.1, b.1) / h).round() as usize).max(1);
    let line: Vec<(u32, P2)> = (1..steps).map(|k| {
        let p = lerp2(a.1, b.1, k as f64 / steps as f64);
        (lift(mesh, p), p)
    }).collect();
    let mut first: Vec<_> = border[i..=j].to_vec();
    first.extend(line.iter().rev());
    let mut second: Vec<_> = (0..=(i + n - j)).map(|k| border[(j + k) % n]).collect();
    second.extend(line.iter());
    cut(mesh, &first, h, depth + 1, lift);
    cut(mesh, &second, h, depth + 1, lift);
}

/// C: the user's cuts (cuts.rs) first. Each cut edge gets one point count, shared by the pieces on both sides, chosen
/// so opposite sides of a piece agree where the border allows it.
fn pieces(mesh: &mut Mesh, border: &[(u32, P2)], h: f64, lift: &mut dyn FnMut(&mut Mesh, P2) -> u32) {
    let n = border.len();
    if n < 8 {
        return span(mesh, border, h, lift);
    }
    let plan = super::cuts::layout(&border.iter().map(|p| p.1).collect::<Vec<_>>());
    let mut ids: Vec<u32> = border.iter().map(|p| p.0).collect();
    ids.extend(plan.points[n..].iter().map(|&q| lift(mesh, q)));
    let key = |a: usize, b: usize| (a.min(b), a.max(b));
    let wanted: BTreeMap<(usize, usize), f64> = plan.cuts.iter().map(|&(a, b)| (key(a, b), far(plan.points[a], plan.points[b]) / h)).collect();
    let mut count: BTreeMap<(usize, usize), usize> = wanted.iter().map(|(&e, &l)| (e, (l.round() as usize).max(1))).collect();
    // Per piece: its corners, as positions in its face.
    let corners: Vec<Vec<usize>> = plan.faces.iter().map(|f| corners_of(&f.iter().map(|&i| (ids[i], plan.points[i])).collect::<Vec<_>>(), h)).collect();
    let sides: Vec<Vec<Vec<(usize, usize)>>> = plan.faces.iter().zip(&corners).map(|(f, c)| {
        (0..c.len()).map(|k| {
            let (from, to) = (c[k], c[(k + 1) % c.len()]);
            (0..(to + f.len() - from) % f.len()).map(|s| (f[(from + s) % f.len()], f[(from + s + 1) % f.len()])).collect()
        }).collect()
    }).collect();
    let mismatch = |count: &BTreeMap<(usize, usize), usize>, piece: usize| {
        if sides[piece].len() != 4 {
            return 0.0;
        }
        let total = |k: usize| sides[piece][k].iter().map(|&(a, b)| *count.get(&key(a, b)).unwrap_or(&1)).sum::<usize>() as f64;
        (total(0) - total(2)).powi(2) + (total(1) - total(3)).powi(2)
    };
    let mut touching: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    sides.iter().enumerate().for_each(|(piece, s)| s.iter().flatten().for_each(|&(a, b)| touching.entry(key(a, b)).or_default().push(piece)));
    for _ in 0..60 {
        let mut changed = false;
        for (&e, &l) in &wanted {
            let cost = |count: &BTreeMap<(usize, usize), usize>| {
                touching.get(&e).map_or(0.0, |t| t.iter().map(|&p| mismatch(count, p)).sum::<f64>()) + 0.1 * (count[&e] as f64 - l).powi(2)
            };
            let now = count[&e];
            let mut best = (cost(&count), now);
            for to in [now + 1, now.saturating_sub(1).max(1)] {
                count.insert(e, to);
                let c = cost(&count);
                if c < best.0 - 1e-9 {
                    best = (c, to);
                }
            }
            count.insert(e, best.1);
            changed |= best.1 != now;
        }
        if !changed {
            break;
        }
    }
    let mut chains: BTreeMap<(usize, usize), Vec<(u32, P2)>> = BTreeMap::new();
    for (&(a, b), &parts) in &count {
        let mut chain = vec![(ids[a], plan.points[a])];
        for k in 1..parts {
            let q = lerp2(plan.points[a], plan.points[b], k as f64 / parts as f64);
            chain.push((lift(mesh, q), q));
        }
        chain.push((ids[b], plan.points[b]));
        chains.insert((a, b), chain);
    }
    let along = |a: usize, b: usize| -> Vec<(u32, P2)> {
        match chains.get(&key(a, b)) {
            Some(c) if a < b => c.clone(),
            Some(c) => c.iter().rev().copied().collect(),
            None => vec![(ids[a], plan.points[a]), (ids[b], plan.points[b])],
        }
    };
    let joined = |edges: &[(usize, usize)]| {
        let mut out: Vec<(u32, P2)> = Vec::new();
        for &(a, b) in edges {
            out.pop();
            out.extend(along(a, b));
        }
        out
    };
    for (piece, s) in sides.iter().enumerate() {
        if s.len() == 4 {
            rows(mesh, [joined(&s[0]), joined(&s[1]), joined(&s[2]), joined(&s[3])], lift);
        } else {
            let f = &plan.faces[piece];
            let mut round = joined(&(0..f.len()).map(|k| (f[k], f[(k + 1) % f.len()])).collect::<Vec<_>>());
            round.pop();
            span(mesh, &round, h, lift);
        }
    }
}

/// Four corners of a piece (positions in its border), the sharpest turns first; none if it has fewer than four points.
fn corners_of(face: &[(u32, P2)], h: f64) -> Vec<usize> {
    let n = face.len();
    if n < 4 {
        return Vec::new();
    }
    let mut s = vec![0.0];
    (0..n).for_each(|i| s.push(s[i] + far(face[i].1, face[(i + 1) % n].1)));
    let total = s[n];
    let apart = |i: usize, j: usize| (s[i] - s[j]).abs().min(total - (s[i] - s[j]).abs());
    let turn: Vec<f64> = turns(face, h).iter().map(|t| t.0).collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| turn[j].total_cmp(&turn[i]));
    let mut corners: Vec<usize> = Vec::new();
    for &i in &order {
        if corners.len() < 4 && turn[i] > 0.4 && corners.iter().all(|&c| apart(i, c) > (total / 16.0).min(1.5 * h)) {
            corners.push(i);
        }
    }
    if corners.is_empty() {
        corners.push(order[0]);
    }
    // Too few real corners: split the longest stretch between them.
    while corners.len() < 4 {
        corners.sort();
        let gap = |k: usize| {
            let d = (s[corners[(k + 1) % corners.len()]] - s[corners[k]]).rem_euclid(total);
            if corners.len() == 1 { total } else { d }
        };
        let k = (0..corners.len()).max_by(|&i, &j| gap(i).total_cmp(&gap(j))).unwrap();
        let middle = (s[corners[k]] + gap(k) / 2.0) % total;
        let i = (0..n).filter(|i| !corners.contains(i)).min_by(|&i, &j| (s[i] - middle).abs().total_cmp(&(s[j] - middle).abs())).unwrap();
        corners.push(i);
    }
    corners.sort();
    corners
}

/// Fills every patch that is a disk. Returns positions, faces and the patches filled.
#[allow(clippy::too_many_arguments)]
pub(super) fn fill(v: &[V3], triangles: &[[u32; 3]], labels: &[Label], patch: &[u32], size: f64, target: f64, way: u8, shape: &dyn Fn(Label) -> Option<Primitive>, assembly: &dyn Fn(usize, V3) -> V3, project: &dyn Fn(V3) -> V3, note: &dyn Fn(&str)) -> (Vec<V3>, Vec<Vec<u32>>, Vec<u32>, Vec<u32>) {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
    // For `cut`: a patch that will not lie flat is halved across its longest direction until its pieces do.
    let mut patch = patch.to_vec();
    if way >= 3 {
        let mut next = triangles.len() as u32 * 2;
        let mut queue: Vec<u32> = members.keys().copied().collect();
        let mut halved = 0;
        while let Some(id) = queue.pop() {
            let faces = members[&id].clone();
            if faces.len() < 60 {
                continue;
            }
            let label = majority(labels, &faces);
            let owner = shape(label);
            if chart(v, triangles, &faces, owner.as_ref().map(|s| (s, label.2)), &|p| assembly(label.0, p)).2 && layout.corners(&patch, &faces).is_some() {
                continue;
            }
            let centres: Vec<V3> = faces.iter().map(|&i| mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0)).collect();
            let spread = |k: usize| centres.iter().map(|c| c[k]).fold(f64::MIN, f64::max) - centres.iter().map(|c| c[k]).fold(f64::MAX, f64::min);
            let k = (0..3).max_by(|&i, &j| spread(i).total_cmp(&spread(j))).unwrap();
            let mut values: Vec<f64> = centres.iter().map(|c| c[k]).collect();
            values.sort_by(f64::total_cmp);
            let middle = values[values.len() / 2];
            let side: super::patches::Sides = faces.iter().zip(&centres).map(|(&i, c)| (i, c[k] > middle)).collect();
            let pieces = layout.components(&faces, &side);
            if pieces.len() < 2 {
                continue;
            }
            halved += 1;
            members.remove(&id);
            for piece in pieces {
                piece.iter().for_each(|&i| patch[i] = next);
                members.insert(next, piece);
                queue.push(next);
                next += 1;
            }
        }
        note(&format!("  {halved} patches halved to lie flat"));
    }
    let patch = &patch[..];
    let node = |a: u32| layout.around(a).iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len() >= 3;
    // Borders as arcs between the points where three or more patches meet; both neighbours name an arc alike.
    let mut arcs: BTreeMap<Vec<u32>, Vec<u32>> = BTreeMap::new();
    let mut borders: Vec<(u32, Vec<(Vec<u32>, bool)>)> = Vec::new();
    for (&id, faces) in &members {
        if layout.corners(patch, faces).is_none() {
            continue;
        }
        let mut round = layout.loops(patch, faces).remove(0);
        let first = round.iter().position(|&a| node(a)).unwrap_or_else(|| (0..round.len()).min_by_key(|&i| round[i]).unwrap());
        round.rotate_left(first);
        round.push(round[0]);
        let mut mine = Vec::new();
        let mut from = 0;
        for k in 1..round.len() {
            if k + 1 < round.len() && !node(round[k]) {
                continue;
            }
            let run = round[from..=k].to_vec();
            let mut back: Vec<u32> = run.iter().rev().copied().collect();
            let reversed = back < run;
            if !reversed {
                back = run;
            }
            arcs.entry(back.clone()).or_default();
            mine.push((back, reversed));
            from = k;
        }
        borders.push((id, mine));
    }
    // Evenly spaced points on every arc, once: (point, the dense edge it lies on and how far along it).
    let mut ends: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    arcs.keys().for_each(|a| *ends.entry((a[0].min(a[a.len() - 1]), a[0].max(a[a.len() - 1]))).or_default() += 1);
    let mut mesh = Mesh { positions: Vec::new(), faces: Vec::new() };
    let mut corner_ids: BTreeMap<u32, u32> = BTreeMap::new();
    let mut spots: BTreeMap<Vec<u32>, Vec<(u32, u32, u32, f64)>> = BTreeMap::new();
    for arc in arcs.keys() {
        let (a, b) = (arc[0], arc[arc.len() - 1]);
        let lengths: Vec<f64> = arc.windows(2).map(|w| len(sub(v[w[1] as usize], v[w[0] as usize]))).collect();
        let total: f64 = lengths.iter().sum();
        let least = if a == b { 3 } else if ends[&(a.min(b), a.max(b))] > 1 { 2 } else { 1 };
        let n = ((total / target).round() as usize).max(least);
        let mut points = Vec::new();
        let mut end = |mesh: &mut Mesh, i: u32| *corner_ids.entry(i).or_insert_with(|| {
            mesh.positions.push(v[i as usize]);
            mesh.positions.len() as u32 - 1
        });
        points.push((end(&mut mesh, a), a, a, 0.0));
        let (mut segment, mut gone) = (0, 0.0);
        for k in 1..n {
            let wanted = total * k as f64 / n as f64;
            while segment + 1 < lengths.len() && gone + lengths[segment] < wanted {
                gone += lengths[segment];
                segment += 1;
            }
            let t = ((wanted - gone) / lengths[segment].max(1e-30)).clamp(0.0, 1.0);
            let (p, q) = (arc[segment], arc[segment + 1]);
            mesh.positions.push(project(add(v[p as usize], mul(sub(v[q as usize], v[p as usize]), t))));
            points.push((mesh.positions.len() as u32 - 1, p, q, t));
        }
        points.push((end(&mut mesh, b), b, b, 0.0));
        spots.insert(arc.clone(), points);
    }
    let (mut filled, mut planar) = (Vec::new(), 0);
    for (id, mine) in &borders {
        if crate::sdf_quads::stop() {
            break;
        }
        let faces = &members[id];
        let label = majority(labels, faces);
        let owner = shape(label);
        let (uv, own, _) = chart(v, triangles, faces, owner.as_ref().map(|s| (s, label.2)), &|p| assembly(label.0, p));
        planar += !own as usize;
        let mut border: Vec<(u32, P2)> = Vec::new();
        for (key, reversed) in mine {
            let mut points = spots[key].clone();
            if *reversed {
                points.reverse();
            }
            points.pop();
            border.extend(points.iter().map(|&(i, p, q, t)| (i, lerp2(uv[&p], uv[&q], t))));
        }
        // From a place in the chart back to the surface.
        let mut lift = |mesh: &mut Mesh, p: P2| {
            let mut best = (f64::MIN, [0.0; 3]);
            for &i in faces {
                let t = triangles[i];
                let [a, b, c] = t.map(|k| uv[&k]);
                let whole = area2(a, b, c);
                if whole.abs() < 1e-20 {
                    continue;
                }
                let w = [area2(p, b, c) / whole, area2(a, p, c) / whole, area2(a, b, p) / whole];
                let least = w[0].min(w[1]).min(w[2]);
                if least > best.0 {
                    let w = w.map(|x| x.max(0.0));
                    let sum = w.iter().sum::<f64>().max(1e-30);
                    best = (least, (0..3).fold([0.0; 3], |s, k| add(s, mul(v[t[k] as usize], w[k] / sum))));
                    if least >= 0.0 {
                        break;
                    }
                }
            }
            mesh.positions.push(project(best.1));
            mesh.positions.len() as u32 - 1
        };
        match way {
            2 => span(&mut mesh, &border, target, &mut lift),
            3 => cut(&mut mesh, &border, target, 0, &mut lift),
            4 => pieces(&mut mesh, &border, target, &mut lift),
            _ => ring(&mut mesh, &border, target, &mut lift),
        }
        filled.push(*id);
    }
    note(&format!("  filled {} of {} patches, {planar} in a flat plane for want of their shape's directions", filled.len(), members.len()));
    (mesh.positions, mesh.faces, filled, patch.to_vec())
}
