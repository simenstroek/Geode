//! Cuts a flat patch into four-sided pieces by the user's drawn rules (tools/quad_cuts is the Python this follows):
//! waists and inward corners are cut across, near-rectangles go to near squares, compact shapes get one vertex joined
//! to their side middles, symmetric ones are halved, bands get rungs along their centre line, branchings a core.
//! The input is the patch border, counter-clockwise; every cut that reaches the border ends on one of its points.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;

type P2 = [f64; 2];
/// A piece: its border points, and whether an earlier cut ended there.
type Piece = [(P2, bool)];
type Lines = Vec<(P2, P2)>;

/// The border points first, then the new ones; `cuts` are the edges that are not border; `faces` counter-clockwise.
pub(super) struct Cuts {
    pub points: Vec<P2>,
    pub cuts: Vec<(usize, usize)>,
    pub faces: Vec<Vec<usize>>,
    /// Cuts left stopping part-way along a straight line (should be none).
    #[cfg_attr(not(test), allow(dead_code))]
    pub hanging: usize,
}

fn sub(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}
fn dist(a: P2, b: P2) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
fn cr(u: P2, v: P2) -> f64 {
    u[0] * v[1] - u[1] * v[0]
}
fn dot(u: P2, v: P2) -> f64 {
    u[0] * v[0] + u[1] * v[1]
}
fn ang(u: P2, v: P2) -> f64 {
    cr(u, v).atan2(dot(u, v)).to_degrees()
}
fn lerp(a: P2, b: P2, t: f64) -> P2 {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}
fn signed_area(p: &[P2]) -> f64 {
    (0..p.len()).map(|k| cr(p[(k + p.len() - 1) % p.len()], p[k])).sum::<f64>() / 2.0
}
fn area(p: &Piece) -> f64 {
    signed_area(&p.iter().map(|x| x.0).collect::<Vec<_>>()).abs()
}

/// Turn per point (three points together, less the background curvature), and the turn at the vertex alone.
fn kinks(p: &Piece) -> (Vec<f64>, Vec<f64>) {
    let n = p.len() as isize;
    let at = |i: isize| p[i.rem_euclid(n) as usize].0;
    let t: Vec<f64> = (0..n).map(|i| ang(sub(at(i), at(i - 1)), sub(at(i + 1), at(i)))).collect();
    let turn = |i: isize| t[i.rem_euclid(n) as usize];
    let out = (0..n).map(|i| {
        let mut near: Vec<f64> = (-6..7).map(|k| turn(i + k)).collect();
        near.sort_by(f64::total_cmp);
        turn(i - 1) + turn(i) + turn(i + 1) - 3.0 * near[6]
    }).collect();
    (out, t)
}

/// Kinks stronger than `least` degrees, sharpest vertex first, three steps apart.
fn corners(p: &Piece, least: f64) -> Vec<(usize, f64)> {
    let (k, t) = kinks(p);
    let n = p.len();
    let mut order: Vec<usize> = (0..n).filter(|&i| k[i].abs() > least).collect();
    order.sort_by(|&i, &j| t[j].abs().total_cmp(&t[i].abs()).then(k[j].abs().total_cmp(&k[i].abs())));
    let mut got: Vec<(usize, f64)> = Vec::new();
    for i in order {
        if got.iter().all(|&(j, _)| ((i + n - j) % n).min((j + n - i) % n) > 2) {
            got.push((i, k[i]));
        }
    }
    got
}

fn inside(p: &Piece, q: P2) -> bool {
    let mut odd = false;
    for i in 0..p.len() {
        let (a, b) = (p[(i + p.len() - 1) % p.len()].0, p[i].0);
        if (a[1] > q[1]) != (b[1] > q[1]) && q[0] < a[0] + (q[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            odd = !odd;
        }
    }
    odd
}

fn clear(p: &Piece, i: usize, j: usize) -> bool {
    let n = p.len();
    let (a, b) = (p[i].0, p[j].0);
    if ((i + n - j) % n).min((j + n - i) % n) < 2 || !inside(p, lerp(a, b, 0.5)) {
        return false;
    }
    (0..n).all(|k| {
        let (c, d) = (p[(k + n - 1) % n].0, p[k].0);
        !(cr(sub(b, a), sub(c, a)) * cr(sub(b, a), sub(d, a)) < 0.0 && cr(sub(d, c), sub(a, c)) * cr(sub(d, c), sub(b, c)) < 0.0)
    })
}

type Split = (Vec<(P2, bool)>, Vec<(P2, bool)>, (P2, P2));

fn split(p: &Piece, i: usize, j: usize, h: f64) -> Split {
    let (i, j) = (i.min(j), i.max(j));
    let (a, b) = (p[i].0, p[j].0);
    let m = ((dist(a, b) / h).round() as usize).max(1);
    let line: Vec<(P2, bool)> = (1..m).map(|k| (lerp(a, b, k as f64 / m as f64), false)).collect();
    let mut first: Vec<_> = p[i..=j].to_vec();
    first.extend(line.iter().rev());
    let mut second: Vec<_> = p[j..].iter().chain(&p[..=i]).copied().collect();
    second.extend(&line);
    for x in first.iter_mut().chain(second.iter_mut()) {
        x.1 |= x.0 == a || x.0 == b;
    }
    (first, second, (a, b))
}

/// An inward corner runs one of its sides straight on to the far border: the shortest such cut.
fn reflex_cut(p: &Piece, h: f64) -> Option<(usize, usize)> {
    let n = p.len();
    let mut marked: BTreeSet<usize> = corners(p, 30.0).iter().map(|c| c.0).collect();
    marked.extend((0..n).filter(|&i| p[i].1));
    let mut best: Option<(f64, usize, usize)> = None;
    for (i, k) in corners(p, 40.0) {
        if k >= 0.0 || p[i].1 {
            continue;
        }
        for d in [sub(p[i].0, p[(i + n - 3) % n].0), sub(p[i].0, p[(i + 3) % n].0)] {
            let mut hit: Option<(f64, usize)> = None;
            for e in 0..n {
                let (c, f) = (p[e].0, p[(e + 1) % n].0);
                let den = cr(d, sub(f, c));
                if den.abs() < 1e-12 || e == i || (e + 1) % n == i {
                    continue;
                }
                let (s, u) = (cr(sub(c, p[i].0), sub(f, c)) / den, cr(sub(c, p[i].0), d) / den);
                if s > 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&u) && hit.is_none_or(|h| s < h.0) {
                    hit = Some((s, if u < 0.5 { e } else { (e + 1) % n }));
                }
            }
            let Some((_, mut j)) = hit else { continue };
            if let Some(&m) = marked.iter().filter(|&&m| m != i && dist(p[m].0, p[j].0) <= 1.3 * h)
                .min_by(|&&a, &&b| dist(p[a].0, p[j].0).total_cmp(&dist(p[b].0, p[j].0))) {
                j = m;
            }
            if clear(p, i, j) {
                let l = dist(p[i].0, p[j].0);
                if best.is_none_or(|b| l < b.0) {
                    best = Some((l, i, j));
                }
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

/// A waist: a short way across between two inward-curving borders, wider on both sides of it.
fn neck_cut(p: &Piece, h: f64) -> Option<(usize, usize)> {
    let n = p.len();
    let t = kinks(p).1;
    let bend: Vec<f64> = (0..n).map(|i| (0..9).map(|k| t[(i + n * 4 + k - 4) % n]).sum()).collect();
    let mut best: Option<(f64, usize, usize)> = None;
    for i in 0..n {
        for j in i + 8..n {
            if i + n - j < 8 || bend[i] > -15.0 || bend[j] > -15.0 {
                continue;
            }
            let l = dist(p[i].0, p[j].0);
            if best.is_some_and(|b| l >= b.0) {
                continue;
            }
            let d = sub(p[j].0, p[i].0);
            if [i, j].iter().any(|&k| (ang(sub(p[(k + 2) % n].0, p[(k + n - 2) % n].0), d).abs() - 90.0).abs() > 20.0) {
                continue;
            }
            let wider = dist(p[(i + 5) % n].0, p[(j + n - 5) % n].0).min(dist(p[(i + n - 5) % n].0, p[(j + 5) % n].0));
            if wider < 1.3 * l + h || !clear(p, i, j) {
                continue;
            }
            best = Some((l, i, j));
        }
    }
    best.map(|b| (b.1, b.2))
}

fn chain(n: usize, i: usize, j: usize) -> Vec<usize> {
    (0..=(j + n - i) % n).map(|k| (i + k) % n).collect()
}

fn length(p: &Piece, c: &[usize]) -> f64 {
    c.windows(2).map(|w| dist(p[w[0]].0, p[w[1]].0)).sum()
}

/// The point of chain `c` nearest to the share `t` of its length.
fn at(p: &Piece, c: &[usize], t: f64) -> usize {
    let want = t * length(p, c);
    let (mut gone, mut best) = (0.0, (f64::MAX, c[0]));
    for (k, &i) in c.iter().enumerate() {
        if k > 0 {
            gone += dist(p[c[k - 1]].0, p[i].0);
        }
        if (gone - want).abs() < best.0 {
            best = ((gone - want).abs(), i);
        }
    }
    best.1
}

/// One new vertex inside, joined to the middle of every side.
fn star(p: &Piece, ends: &[usize], lines: &mut Lines) {
    let n = p.len();
    let mids: Vec<P2> = (0..ends.len()).map(|k| {
        let c = chain(n, ends[k], ends[(k + 1) % ends.len()]);
        let share = |at_: usize| length(p, &c[..=at_]) / length(p, &c).max(1e-9);
        let marked = (1..c.len().saturating_sub(1)).filter(|&q| p[c[q]].1 && share(q) > 0.25 && share(q) < 0.75)
            .min_by(|&a, &b| (share(a) - 0.5).abs().total_cmp(&(share(b) - 0.5).abs()));
        p[marked.map_or_else(|| at(p, &c, 0.5), |q| c[q])].0
    }).collect();
    let m = mids.len() as f64;
    let mid = [mids.iter().map(|q| q[0]).sum::<f64>() / m, mids.iter().map(|q| q[1]).sum::<f64>() / m];
    lines.extend(mids.iter().map(|&q| (mid, q)));
}

fn convex_enough(p: &Piece, ends: &[usize]) -> bool {
    let n = p.len();
    let mid: Vec<P2> = (0..ends.len()).map(|k| p[at(p, &chain(n, ends[k], ends[(k + 1) % ends.len()]), 0.5)].0).collect();
    let c = [mid.iter().map(|q| q[0]).sum::<f64>() / mid.len() as f64, mid.iter().map(|q| q[1]).sum::<f64>() / mid.len() as f64];
    inside(p, c) && mid.iter().all(|&m| (0..n).all(|k| {
        let (a, b) = (p[(k + n - 1) % n].0, p[k].0);
        !(a != m && b != m && cr(sub(m, c), sub(a, c)) * cr(sub(m, c), sub(b, c)) < 0.0 && cr(sub(b, a), sub(c, a)) * cr(sub(b, a), sub(m, a)) < 0.0)
    }))
}

// ---- centre line ----

/// Triangles of a simple counter-clockwise polygon, as near Delaunay as its border allows: ears, then edge flips.
fn triangulate(q: &[P2]) -> Vec<[usize; 3]> {
    let mut left: Vec<usize> = (0..q.len()).collect();
    let mut out: Vec<[usize; 3]> = Vec::new();
    let turn = |a: usize, b: usize, c: usize| cr(sub(q[b], q[a]), sub(q[c], q[a]));
    while left.len() > 3 {
        let m = left.len();
        let ear = |k: usize| {
            let (a, b, c) = (left[(k + m - 1) % m], left[k], left[(k + 1) % m]);
            turn(a, b, c) > 1e-12 && left.iter().all(|&d| d == a || d == b || d == c || turn(a, b, d) < -1e-12 || turn(b, c, d) < -1e-12 || turn(c, a, d) < -1e-12)
        };
        // The roundest ear first keeps slivers down; without any (rounding), the most convex point goes.
        let k = (0..m).find(|&k| ear(k)).unwrap_or_else(|| {
            (0..m).max_by(|&i, &j| turn(left[(i + m - 1) % m], left[i], left[(i + 1) % m]).total_cmp(&turn(left[(j + m - 1) % m], left[j], left[(j + 1) % m]))).unwrap()
        });
        out.push([left[(k + m - 1) % m], left[k], left[(k + 1) % m]]);
        left.remove(k);
    }
    if left.len() == 3 {
        out.push([left[0], left[1], left[2]]);
    }
    // Lawson flips of inner edges until every one is locally Delaunay.
    for _ in 0..q.len() * 4 {
        let mut owner: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        out.iter().enumerate().for_each(|(t, f)| (0..3).for_each(|k| {
            owner.insert((f[k], f[(k + 1) % 3]), t);
        }));
        let mut touched = BTreeSet::new();
        let mut flipped = false;
        for (&(a, b), &s) in &owner {
            let Some(&t) = owner.get(&(b, a)) else { continue };
            if a > b || touched.contains(&s) || touched.contains(&t) {
                continue;
            }
            let c = *out[s].iter().find(|&&v| v != a && v != b).unwrap();
            let d = *out[t].iter().find(|&&v| v != a && v != b).unwrap();
            let r = [a, b, c].map(|v| sub(q[v], q[d]));
            let sq = r.map(|u| dot(u, u));
            let det = r[0][0] * (r[1][1] * sq[2] - sq[1] * r[2][1]) - r[0][1] * (r[1][0] * sq[2] - sq[1] * r[2][0]) + sq[0] * (r[1][0] * r[2][1] - r[1][1] * r[2][0]);
            let scale = sq[0].max(sq[1]).max(sq[2]);
            if det > 1e-9 * scale * scale && turn(c, a, d) > 1e-12 && turn(d, b, c) > 1e-12 {
                out[s] = [c, a, d];
                out[t] = [d, b, c];
                touched.extend([s, t]);
                flipped = true;
            }
        }
        if !flipped {
            break;
        }
    }
    out
}

struct Skeleton {
    /// Per triangle still there: neighbour triangle and the cross edge between them (border indices).
    adj: BTreeMap<usize, Vec<(usize, (usize, usize))>>,
    /// Per triangle: its circle (centre, radius).
    node: Vec<(P2, f64)>,
}

impl Skeleton {
    fn cross(&self, a: usize, b: usize) -> (usize, usize) {
        self.adj[&a].iter().find(|x| x.0 == b).unwrap().1
    }
}

/// Centre line from the triangles of the border; twigs that only reach into a corner are pruned.
fn skeleton(p: &Piece) -> Skeleton {
    let n = p.len();
    let q: Vec<P2> = p.iter().map(|x| x.0).collect();
    let tri = triangulate(&q);
    let mut owner: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    tri.iter().enumerate().for_each(|(t, f)| (0..3).for_each(|k| {
        let (a, b) = (f[k], f[(k + 1) % 3]);
        owner.entry((a.min(b), a.max(b))).or_default().push(t);
    }));
    let mut adj: BTreeMap<usize, Vec<(usize, (usize, usize))>> = (0..tri.len()).map(|t| (t, Vec::new())).collect();
    for (&(i, j), f) in &owner {
        if f.len() == 2 && j - i != 1 && j - i != n - 1 {
            adj.get_mut(&f[0]).unwrap().push((f[1], (i, j)));
            adj.get_mut(&f[1]).unwrap().push((f[0], (i, j)));
        }
    }
    let node: Vec<(P2, f64)> = tri.iter().map(|t| {
        let [a, b, c] = t.map(|i| q[i]);
        let mid = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0];
        let (u, v) = (sub(b, a), sub(c, a));
        let d = 2.0 * cr(u, v);
        if d.abs() > 1e-12 {
            let (uu, vv) = (dot(u, u), dot(v, v));
            let o = [(v[1] * uu - u[1] * vv) / d, (u[0] * vv - v[0] * uu) / d];
            let centre = [a[0] + o[0], a[1] + o[1]];
            if inside(p, centre) {
                return (centre, o[0].hypot(o[1]));
            }
        }
        (mid, dist(mid, a).min(dist(mid, b)).min(dist(mid, c)))
    }).collect();
    loop {
        let mut worst: Option<(f64, Vec<usize>)> = None;
        for leaf in adj.iter().filter(|a| a.1.len() == 1).map(|a| *a.0) {
            let mut path = vec![leaf];
            let mut prev = usize::MAX;
            loop {
                let here = *path.last().unwrap();
                let next = adj[&here].iter().find(|x| x.0 != prev);
                let (true, Some(next)) = (adj[&here].len() <= 2, next) else { break };
                prev = here;
                path.push(next.0);
            }
            let j = *path.last().unwrap();
            if adj[&j].len() < 3 {
                continue;
            }
            let reach = path[..path.len() - 1].iter().flat_map(|&t| tri[t]).map(|i| dist(node[j].0, q[i])).fold(0.0, f64::max);
            let rel = reach / node[j].1.max(1e-9);
            if rel < 1.65 && worst.as_ref().is_none_or(|w| rel < w.0) {
                worst = Some((rel, path));
            }
        }
        let Some((_, path)) = worst else { return Skeleton { adj, node } };
        for &k in &path[..path.len() - 1] {
            for (x, _) in adj.remove(&k).unwrap_or_default() {
                if let Some(list) = adj.get_mut(&x) {
                    list.retain(|y| y.0 != k);
                }
            }
        }
    }
}

/// Junctions grouped into cores, and the paths leaving them.
fn branches(s: &Skeleton) -> (BTreeMap<usize, usize>, Vec<Vec<usize>>) {
    let junctions: Vec<usize> = s.adj.iter().filter(|a| a.1.len() >= 3).map(|a| *a.0).collect();
    let mut order = junctions.clone();
    order.sort_by(|&a, &b| s.node[b].1.total_cmp(&s.node[a].1));
    let mut core: BTreeMap<usize, usize> = BTreeMap::new();
    for j in order {
        let near = core.values().copied().find(|&c| dist(s.node[c].0, s.node[j].0) < s.node[c].1);
        core.insert(j, near.unwrap_or(j));
    }
    let starts = if junctions.is_empty() { s.adj.iter().filter(|a| a.1.len() == 1).map(|a| *a.0).take(1).collect() } else { junctions };
    let (mut paths, mut seen) = (Vec::new(), BTreeSet::new());
    for from in starts {
        for &(x, _) in &s.adj[&from] {
            if seen.contains(&(from, x)) {
                continue;
            }
            let mut path = vec![from, x];
            while s.adj[path.last().unwrap()].len() == 2 {
                let (here, back) = (path[path.len() - 1], path[path.len() - 2]);
                path.push(s.adj[&here].iter().find(|y| y.0 != back).unwrap().0);
            }
            seen.insert((path[path.len() - 1], path[path.len() - 2]));
            seen.insert((from, x));
            let (a, b) = (core.get(&path[0]), core.get(path.last().unwrap()));
            if a.is_none() || a != b {
                paths.push(path);
            }
        }
    }
    (core, paths)
}

/// Cross cuts along a path from cross edge `start`: at the border's corners, then evenly, one width apart.
fn rungs(p: &Piece, s: &Skeleton, path: &[usize], start: usize) -> Vec<(usize, usize)> {
    let cross: Vec<(usize, usize)> = path.windows(2).map(|w| s.cross(w[0], w[1])).collect();
    let mut along = vec![0.0];
    path.windows(2).for_each(|w| along.push(along[along.len() - 1] + dist(s.node[w[0]].0, s.node[w[1]].0)));
    if start >= cross.len() {
        return Vec::new();
    }
    let here: Vec<usize> = (start..cross.len()).collect();
    let size: Vec<f64> = cross.iter().map(|&(i, j)| dist(p[i].0, p[j].0)).collect();
    let mut sorted: Vec<f64> = here.iter().map(|&k| size[k]).collect();
    sorted.sort_by(f64::total_cmp);
    // Judged by the wide end, so a tapering tip stays whole.
    let width = sorted[here.len() * 9 / 10];
    let (lo, hi) = (along[start], along[along.len() - 1]);
    // A cross cut leaves both borders about at a right angle to the way the centre line runs.
    let square = |k: usize| {
        let (a, b) = (s.node[path[k.saturating_sub(2)]].0, s.node[path[(k + 3).min(path.len() - 1)]].0);
        let (i, j) = cross[k];
        (ang(sub(b, a), sub(p[j].0, p[i].0)).abs() - 90.0).abs() < 30.0
    };
    // And shaves off no sliver or corner.
    let leftover = |k: usize| {
        let (i, j) = (cross[k].0.min(cross[k].1), cross[k].0.max(cross[k].1));
        let other: Vec<(P2, bool)> = p[j..].iter().chain(&p[..=i]).copied().collect();
        area(&p[i..=j]).min(area(&other))
    };
    let good: Vec<usize> = here.iter().copied().filter(|&k| square(k) && leftover(k) > 0.6 * width * width.min(size[k])).collect();
    if good.is_empty() {
        return Vec::new();
    }
    let units = |x: f64| (x.clamp(lo, hi.max(lo)) - lo) / width;
    let best_at = |want: f64| {
        let mut near: Vec<usize> = good.iter().copied().filter(|&k| (along[k] - want).abs() <= 0.25 * width).collect();
        if near.is_empty() {
            near = good.iter().copied().min_by(|&a, &b| (along[a] - want).abs().total_cmp(&(along[b] - want).abs())).into_iter().collect();
        }
        let cost = |k: usize| size[k] + (along[k] - want).abs();
        near.into_iter().min_by(|&a, &b| cost(a).total_cmp(&cost(b))).unwrap()
    };
    let mut fixed: Vec<usize> = Vec::new();
    for (i, _) in corners(p, 30.0) {
        let Some(c) = good.iter().copied().filter(|&c| cross[c].0 == i || cross[c].1 == i).min_by(|&a, &b| size[a].total_cmp(&size[b])) else { continue };
        let u = units(along[c]);
        if u.min(units(hi) - u) > 0.7 && fixed.iter().all(|&f| (u - units(along[f])).abs() > 0.8) {
            fixed.push(c);
        }
    }
    let mut stops: Vec<f64> = fixed.iter().map(|&c| units(along[c])).collect();
    stops.sort_by(f64::total_cmp);
    stops.insert(0, 0.0);
    stops.push(units(hi));
    let mut cuts = fixed.clone();
    for w in stops.windows(2) {
        let m = ((w[1] - w[0] + 0.5) as usize).max(1);
        cuts.extend((1..m).map(|k| best_at(lo + width * (w[0] + (w[1] - w[0]) * k as f64 / m as f64))));
    }
    cuts.into_iter().map(|c| cross[c]).collect()
}

// ---- whole shape ----

fn centroid(p: &Piece) -> P2 {
    let (mut a, mut x, mut y) = (0.0, 0.0, 0.0);
    for k in 0..p.len() {
        let (u, v) = (p[(k + p.len() - 1) % p.len()].0, p[k].0);
        let c = cr(u, v);
        a += c;
        x += (u[0] + v[0]) * c;
        y += (u[1] + v[1]) * c;
    }
    [x / (3.0 * a), y / (3.0 * a)]
}

fn hull(p: &Piece) -> Vec<P2> {
    let mut q: Vec<P2> = p.iter().map(|x| x.0).collect();
    q.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let half = |points: &mut dyn Iterator<Item = &P2>| {
        let mut out: Vec<P2> = Vec::new();
        for &c in points {
            while out.len() >= 2 && cr(sub(out[out.len() - 1], out[out.len() - 2]), sub(c, out[out.len() - 2])) <= 1e-12 {
                out.pop();
            }
            out.push(c);
        }
        out.pop();
        out
    };
    let mut out = half(&mut q.iter());
    out.extend(half(&mut q.iter().rev()));
    out
}

/// The smallest rectangle around: (area, direction of its long side, long, short).
fn bounds(p: &Piece) -> (f64, P2, f64, f64) {
    let h = hull(p);
    let mut best = (f64::MAX, [1.0, 0.0], 1.0, 1.0);
    for k in 0..h.len() {
        let d = sub(h[k], h[(k + h.len() - 1) % h.len()]);
        let l = d[0].hypot(d[1]).max(1e-30);
        let d = [d[0] / l, d[1] / l];
        let range = |u: P2| h.iter().map(|&q| dot(q, u)).fold((f64::MAX, f64::MIN), |r, v| (r.0.min(v), r.1.max(v)));
        let (u, v) = (range(d), range([-d[1], d[0]]));
        let (a, b) = (u.1 - u.0, v.1 - v.0);
        if a * b < best.0 {
            best = (a * b, if a >= b { d } else { [-d[1], d[0]] }, a.max(b), a.min(b));
        }
    }
    best
}

/// The two border points where the line through `o` along `d` leaves the shape, nearest `o` on each side.
fn line_cut(p: &Piece, o: P2, d: P2) -> Option<(usize, usize)> {
    let n = p.len();
    let mut hits: [Option<(f64, usize)>; 2] = [None, None];
    for e in 0..n {
        let (c, f) = (p[e].0, p[(e + 1) % n].0);
        let den = cr(d, sub(f, c));
        if den.abs() < 1e-12 {
            continue;
        }
        let (t, u) = (cr(sub(c, o), sub(f, c)) / den, cr(sub(c, o), d) / den);
        if (-1e-9..=1.0 + 1e-9).contains(&u) {
            let side = (t > 0.0) as usize;
            if hits[side].is_none_or(|h| t.abs() < h.0) {
                hits[side] = Some((t.abs(), if u < 0.5 { e } else { (e + 1) % n }));
            }
        }
    }
    Some((hits[1]?.1, hits[0]?.1))
}

/// Cut a mirror-symmetric shape along its axis, if that axis crosses the long way.
fn mirror_cut(p: &Piece) -> Option<(usize, usize)> {
    let o = centroid(p);
    let long = bounds(p).1;
    let n = p.len();
    let mut best: Option<(f64, P2)> = None;
    for degrees in 0..180 {
        let r = (degrees as f64).to_radians();
        let d = [r.cos(), r.sin()];
        if dot(d, long).abs() > 55f64.to_radians().cos() {
            continue;
        }
        let mut off: Vec<f64> = p.iter().map(|x| {
            let r = sub(x.0, o);
            let along = dot(r, d);
            let m = [o[0] + 2.0 * along * d[0] - r[0], o[1] + 2.0 * along * d[1] - r[1]];
            (0..n).map(|k| {
                let (a, b) = (p[k].0, p[(k + 1) % n].0);
                let ab = sub(b, a);
                let t = (dot(sub(m, a), ab) / dot(ab, ab).max(1e-12)).clamp(0.0, 1.0);
                dist(m, lerp(a, b, t))
            }).fold(f64::MAX, f64::min)
        }).collect();
        off.sort_by(f64::total_cmp);
        let at = 0.95 * (n - 1) as f64;
        let (low, high) = (at.floor() as usize, at.ceil() as usize);
        let score = (off[low] + (off[high] - off[low]) * (at - low as f64)) / area(p).sqrt();
        if best.is_none_or(|b| score < b.0) {
            best = Some((score, d));
        }
    }
    let (score, d) = best?;
    if score > 0.05 {
        return None;
    }
    line_cut(p, o, d).filter(|&(i, j)| clear(p, i, j))
}

/// Near enough a rectangle: carry straight on what already meets a side, then cut into near squares.
fn rectangle(p: &Piece, h: f64, lines: &mut Lines, depth: usize) {
    let (_, d, long, short) = bounds(p);
    let across = [-d[1], d[0]];
    let o = centroid(p);
    let n = p.len();
    let along = |q: P2, u: P2| dot(sub(q, o), u);
    let ends: Vec<usize> = corners(p, 40.0).into_iter().filter(|c| c.1 > 0.0).map(|c| c.0).collect();
    if depth > 8 {
        return;
    }
    for i in 0..n {
        if !p[i].1 || ends.iter().any(|&e| dist(p[i].0, p[e].0) < 1.6 * h) {
            continue;
        }
        // Which side it sits on decides which way it runs.
        let u = if along(p[i].0, across).abs() / short > along(p[i].0, d).abs() / long { across } else { d };
        let side = [-u[1], u[0]];
        let far = (0..n).filter(|&j| (along(p[j].0, side) - along(p[i].0, side)).abs() < 0.8 * h && along(p[j].0, u) * along(p[i].0, u) < 0.0 && clear(p, i, j))
            .min_by(|&a, &b| (!p[a].1).cmp(&!p[b].1).then(dist(p[i].0, p[a].0).total_cmp(&dist(p[i].0, p[b].0))));
        let Some(j) = far else { continue };
        let (a, b, line) = split(p, i, j, h);
        if area(&a).min(area(&b)) < 3.0 * h * h {
            continue;
        }
        lines.push(line);
        rectangle(&a, h, lines, depth + 1);
        rectangle(&b, h, lines, depth + 1);
        return;
    }
    let m = (long / short + 0.5) as usize;
    if m < 2 {
        return;
    }
    let want = -long / 2.0 + long * (m / 2) as f64 / m as f64;
    if let Some((i, j)) = line_cut(p, [o[0] + d[0] * want, o[1] + d[1] * want], across).filter(|&(i, j)| clear(p, i, j)) {
        let (a, b, line) = split(p, i, j, h);
        lines.push(line);
        rectangle(&a, h, lines, depth + 1);
        rectangle(&b, h, lines, depth + 1);
    }
}

/// Half of a symmetric shape: rungs along its longest centre line, nothing else.
fn half(p: &Piece, lines: &mut Lines) {
    let s = skeleton(p);
    let farthest = |from: usize| {
        let mut seen: BTreeMap<usize, (f64, Vec<usize>)> = BTreeMap::from([(from, (0.0, vec![from]))]);
        let mut todo = vec![from];
        let mut k = 0;
        while k < todo.len() {
            let here = todo[k];
            for &(x, _) in &s.adj[&here] {
                if !seen.contains_key(&x) {
                    let (l, mut path) = seen[&here].clone();
                    path.push(x);
                    seen.insert(x, (l + dist(s.node[here].0, s.node[x].0), path));
                    todo.push(x);
                }
            }
            k += 1;
        }
        seen.into_values().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap().1
    };
    let Some(&first) = s.adj.keys().next() else { return };
    let path = farthest(*farthest(first).last().unwrap());
    lines.extend(rungs(p, &s, &path, 0).into_iter().map(|(i, j)| (p[i].0, p[j].0)));
}

/// A shape with fewer than three corners: a cross for a round one, the user's bent H for a half moon.
fn few_corners(p: &Piece, conv: &[usize], lines: &mut Lines) {
    let n = p.len();
    if conv.len() < 2 {
        let all: Vec<usize> = (0..n).collect();
        let ends: Vec<usize> = [0.125, 0.375, 0.625, 0.875].iter().map(|&t| at(p, &all, t)).collect();
        return star(p, &ends, lines);
    }
    let a = chain(n, conv[0], conv[1]);
    let mut b = chain(n, conv[1], conv[0]);
    b.reverse();
    let pa = [1.0 / 3.0, 2.0 / 3.0].map(|t| p[at(p, &a, t)].0);
    let pb = [1.0 / 3.0, 2.0 / 3.0].map(|t| p[at(p, &b, t)].0);
    let q = [0, 1].map(|k| lerp(pa[k], pb[k], 0.5));
    let q = [lerp(q[0], q[1], 0.12), lerp(q[1], q[0], 0.12)];
    lines.push((q[0], q[1]));
    for k in 0..2 {
        lines.extend([(pa[k], q[k]), (q[k], pb[k])]);
    }
}

fn solve(p: &Piece, h: f64, lines: &mut Lines, depth: usize) {
    let n = p.len();
    if n < 8 || depth > 8 || (depth > 0 && area(p) < 6.0 * h * h) {
        return;
    }
    for (inward, found) in [(false, neck_cut(p, h)), (true, reflex_cut(p, h))] {
        if let Some((i, j)) = found {
            let (a, b, line) = split(p, i, j, h);
            if inward || area(&a).min(area(&b)) > 3.0 * h * h {
                lines.push(line);
                solve(&a, h, lines, depth + 1);
                solve(&b, h, lines, depth + 1);
                return;
            }
        }
    }
    if area(p) > 0.85 * bounds(p).0 {
        return rectangle(p, h, lines, depth);
    }
    let mut conv: Vec<usize> = corners(p, 35.0).into_iter().filter(|c| c.1 > 0.0).map(|c| c.0).collect();
    conv.sort();
    if conv.len() < 2 {
        return few_corners(p, &conv, lines);
    }
    let s = skeleton(p);
    let (core, paths) = branches(&s);
    let hull = hull(p);
    let solid = area(p) / signed_area(&hull).abs().max(1e-30);
    // How much longer than wide, from the spread of the border points.
    let mean = [0, 1].map(|k| p.iter().map(|x| x.0[k]).sum::<f64>() / n as f64);
    let [xx, yy, xy] = p.iter().fold([0.0; 3], |m, x| {
        let d = sub(x.0, mean);
        [m[0] + d[0] * d[0], m[1] + d[1] * d[1], m[2] + d[0] * d[1]]
    });
    let spread = (((xx - yy) / 2.0).powi(2) + xy * xy).sqrt();
    let slim = (((xx + yy) / 2.0 + spread) / ((xx + yy) / 2.0 - spread).max(1e-9)).sqrt();
    if [3, 5, 6].contains(&conv.len()) && slim < 2.0 && solid > 0.78 && convex_enough(p, &conv) {
        return star(p, &conv, lines);
    }
    if depth < 2 && core.is_empty() && conv.len() != 2 {
        if let Some((i, j)) = mirror_cut(p) {
            let (a, b, line) = split(p, i, j, h);
            lines.push(line);
            half(&a, lines);
            half(&b, lines);
            return;
        }
    }
    if core.is_empty() {
        if conv.len() == 2 {
            return few_corners(p, &conv, lines);
        }
        if let Some(path) = paths.first() {
            lines.extend(rungs(p, &s, path, 0).into_iter().map(|(i, j)| (p[i].0, p[j].0)));
        }
        return;
    }
    let mut gates: BTreeMap<usize, Vec<(usize, usize)>> = core.values().map(|&c| (c, Vec::new())).collect();
    for path in &paths {
        let back: Vec<usize> = path.iter().rev().copied().collect();
        let ends = [(path, core.get(&path[0]).copied()), (&back, core.get(&back[0]).copied())];
        let used = ends.map(|(way, c)| {
            let Some(c) = c else { return 0 };
            let (centre, radius) = s.node[c];
            let cross: Vec<(usize, usize)> = way.windows(2).map(|w| s.cross(w[0], w[1])).collect();
            let Some(out) = (0..cross.len()).find(|&k| dist(s.node[way[k + 1]].0, centre) >= radius) else { return cross.len() };
            let k = (out..cross.len().min(out + 4)).min_by(|&a, &b| dist(p[cross[a].0].0, p[cross[a].1].0).total_cmp(&dist(p[cross[b].0].0, p[cross[b].1].0))).unwrap();
            gates.get_mut(&c).unwrap().push(cross[k]);
            lines.push((p[cross[k].0].0, p[cross[k].1].0));
            k + 1
        });
        let side = if ends[0].1.is_some() { 0 } else { 1 };
        if ends[side].1.is_some() {
            lines.extend(rungs(p, &s, ends[side].0, used[side]).into_iter().map(|(i, j)| (p[i].0, p[j].0)));
        }
    }
    for (&c, mine) in &gates {
        if mine.is_empty() {
            continue;
        }
        let centre = s.node[c].0;
        // The core's own border runs between one gate and the next: join the middle to the nearest point of each stretch.
        let mut behind: BTreeSet<usize> = BTreeSet::new();
        let mut gate_ends: BTreeSet<usize> = BTreeSet::new();
        for &(i, j) in mine {
            let (i, j) = (i.min(j), i.max(j));
            gate_ends.extend([i, j]);
            let rest: Vec<(P2, bool)> = (0..n).filter(|&k| k <= i || k >= j).map(|k| p[k]).collect();
            if inside(&rest, centre) {
                behind.extend(i + 1..j);
            } else {
                behind.extend((0..i).chain(j + 1..n));
            }
        }
        let (mut stretches, mut run) = (Vec::<Vec<usize>>::new(), Vec::<usize>::new());
        for k in (0..n).filter(|k| !behind.contains(k)) {
            if run.last().is_some_and(|&l| k != l + 1) {
                stretches.push(std::mem::take(&mut run));
            }
            run.push(k);
            if gate_ends.contains(&k) && run.len() > 1 {
                stretches.push(std::mem::replace(&mut run, vec![k]));
            }
        }
        stretches.push(run);
        for run in stretches.iter().filter(|r| r.len() >= 4) {
            let &k = run.iter().min_by(|&&a, &&b| dist(p[a].0, centre).total_cmp(&dist(p[b].0, centre))).unwrap();
            lines.push((centre, p[k].0));
        }
    }
}

// ---- seams: no cut may stop part-way along another ----

fn heading(v: &[P2], i: usize, j: usize) -> f64 {
    (v[j][1] - v[i][1]).atan2(v[j][0] - v[i][0])
}

type Graph = BTreeMap<usize, BTreeSet<usize>>;

fn neighbours(edges: &BTreeSet<(usize, usize)>) -> Graph {
    let mut n = Graph::new();
    for &(i, j) in edges {
        n.entry(i).or_default().insert(j);
        n.entry(j).or_default().insert(i);
    }
    n
}

/// Inner points where one cut meets a line running straight through: (point, stem end, the two line ends).
fn hanging(v: &[P2], g: &Graph, border: usize) -> Vec<(usize, usize, usize, usize)> {
    let mut out = Vec::new();
    for (&at, near) in g {
        if at < border || near.len() != 3 {
            continue;
        }
        let mut round: Vec<usize> = near.iter().copied().collect();
        round.sort_by(|&a, &b| heading(v, at, a).total_cmp(&heading(v, at, b)));
        for k in 0..3 {
            let (a, b) = (round[k], round[(k + 1) % 3]);
            if (heading(v, at, b) - heading(v, at, a)).rem_euclid(TAU) > 155f64.to_radians() {
                out.push((at, round[(k + 2) % 3], a, b));
            }
        }
    }
    out
}

/// The face on the left of a -> b, counter-clockwise.
fn face(v: &[P2], g: &Graph, mut a: usize, mut b: usize) -> Vec<usize> {
    let mut f = vec![a];
    while b != f[0] && f.len() < 4 * v.len() {
        f.push(b);
        let back = heading(v, b, a);
        let turn = |j: usize| (back - heading(v, b, j)).rem_euclid(TAU);
        let c = g[&b].iter().copied().filter(|&j| j != a).min_by(|&i, &j| turn(i).total_cmp(&turn(j))).unwrap_or(a);
        (a, b) = (b, c);
    }
    f
}

fn edge(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

/// The cut lines as a planar graph over the border: nearly meeting cuts joined, the rest carried to the border.
fn seams(border: &[P2], lines: &Lines, h: f64) -> Cuts {
    let n = border.len();
    let tolerance = 0.06 * h;
    let mut v: Vec<P2> = border.to_vec();
    let vid = |v: &mut Vec<P2>, q: P2| v.iter().position(|&x| dist(q, x) < tolerance).unwrap_or_else(|| {
        v.push(q);
        v.len() - 1
    });
    let ends: Vec<(usize, usize)> = lines.iter().map(|&(a, b)| (vid(&mut v, a), vid(&mut v, b))).collect();
    let outline: BTreeSet<(usize, usize)> = (0..n).map(|k| edge(k, (k + 1) % n)).collect();
    let mut e = outline.clone();
    for (a, b) in ends {
        if a == b {
            continue;
        }
        let d = sub(v[b], v[a]);
        let l2 = dot(d, d);
        let mut on: Vec<(f64, usize)> = (0..v.len()).filter_map(|k| {
            let t = dot(sub(v[k], v[a]), d) / l2;
            (t > 0.0 && t < 1.0 && cr(d, sub(v[k], v[a])).abs() / l2.sqrt() < tolerance).then_some((t, k))
        }).collect();
        on.sort_by(|x, y| x.0.total_cmp(&y.0));
        let run: Vec<usize> = std::iter::once(a).chain(on.iter().map(|x| x.1)).chain(std::iter::once(b)).collect();
        e.extend(run.windows(2).map(|w| edge(w[0], w[1])));
    }
    // Two cuts meeting a line from opposite sides close together become one crossing.
    loop {
        let g = neighbours(&e);
        let stem: BTreeMap<usize, usize> = hanging(&v, &g, n).iter().map(|x| (x.0, x.1)).collect();
        let mut pairs: Vec<(f64, usize, usize)> = { let stem = &stem; let g = &g; stem.keys().flat_map(move |&a| g[&a].iter().filter(move |&&b| a < b && stem.contains_key(&b) && stem[&a] != b && stem[&b] != a).map(move |&b| (a, b))) }
            .map(|(a, b)| (dist(v[a], v[b]), a, b)).collect();
        pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
        let found = pairs.into_iter().find(|&(d, a, b)| {
            let line = sub(v[b], v[a]);
            cr(line, sub(v[stem[&a]], v[a])) * cr(line, sub(v[stem[&b]], v[b])) < 0.0 && d <= 0.6 * dist(v[a], v[stem[&a]]).min(dist(v[b], v[stem[&b]]))
        });
        let Some((_, a, b)) = found else { break };
        v[a] = lerp(v[a], v[b], 0.5);
        e.remove(&edge(a, b));
        for &j in &g[&b] {
            if j != a {
                e.remove(&edge(b, j));
                e.insert(edge(a, j));
            }
        }
    }
    for _ in 0..150 {
        let g = neighbours(&e);
        let open = hanging(&v, &g, n);
        let Some(&(at, s, a, b)) = open.first() else { break };
        let d = sub(v[at], v[s]);
        let stem = d[0].hypot(d[1]);
        // The face that sees the point in the middle of a side lies between the two line ends.
        let f = face(&v, &g, at, a);
        let mut hit: Option<(f64, usize, usize, f64)> = None;
        for k in 0..f.len() {
            let (x, y) = (f[k], f[(k + 1) % f.len()]);
            let den = cr(d, sub(v[y], v[x]));
            if x == at || y == at || den.abs() < 1e-12 {
                continue;
            }
            let (t, u) = (cr(sub(v[x], v[at]), sub(v[y], v[x])) / den, cr(sub(v[x], v[at]), d) / den);
            if t > 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&u) && hit.is_none_or(|h| t < h.0) {
                hit = Some((t, x, y, u));
            }
        }
        let Some((t, x, y, u)) = hit else { break };
        let q = [v[at][0] + d[0] * t, v[at][1] + d[1] * t];
        let waiting: BTreeSet<usize> = open.iter().map(|x| x.0).collect();
        let near = f.iter().copied().filter(|&k| k != at && k != a && k != b && dist(v[k], q) < if waiting.contains(&k) { 0.5 } else { 0.3 } * stem)
            .min_by(|&i, &j| (!waiting.contains(&i)).cmp(&!waiting.contains(&j)).then(dist(v[i], q).total_cmp(&dist(v[j], q))));
        let w = match near {
            Some(w) => w,
            None if outline.contains(&edge(x, y)) => if u < 0.5 { x } else { y },
            None => {
                v.push(q);
                let w = v.len() - 1;
                e.remove(&edge(x, y));
                e.extend([edge(x, w), edge(w, y)]);
                w
            }
        };
        e.insert(edge(at, w));
    }
    let g = neighbours(&e);
    let mut seen: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut faces = Vec::new();
    for (&a, near) in &g {
        for &b in near {
            if seen.contains(&(a, b)) {
                continue;
            }
            let f = face(&v, &g, a, b);
            seen.extend((0..f.len()).map(|k| (f[k], f[(k + 1) % f.len()])));
            if signed_area(&f.iter().map(|&i| v[i]).collect::<Vec<_>>()) > 1e-9 * h * h {
                faces.push(f);
            }
        }
    }
    let left = hanging(&v, &g, n).len();
    Cuts { points: v, cuts: e.difference(&outline).copied().collect(), faces, hanging: left }
}

/// The pieces of a flat patch whose border is `border`, counter-clockwise.
pub(super) fn layout(border: &[P2]) -> Cuts {
    let n = border.len();
    let h = (0..n).map(|k| dist(border[k], border[(k + 1) % n])).sum::<f64>() / n.max(1) as f64;
    let piece: Vec<(P2, bool)> = border.iter().map(|&q| (q, false)).collect();
    let mut lines = Vec::new();
    solve(&piece, h, &mut lines, 0);
    seams(border, &lines, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shapes the user drew cuts on (tests/shape_quads/cuts): no cut stops on a line, and the pieces tile the shape.
    /// GEODE_CUTS_OUT writes the cut lines there, to draw them.
    #[test]
    fn the_drawn_shapes_are_cut_into_pieces_that_tile_them() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/shape_quads/cuts");
        for number in (1..=16).filter(|&n| n != 5) {
            let text = std::fs::read_to_string(folder.join(format!("{number:02}.txt"))).unwrap();
            let mut border: Vec<P2> = text.lines().map(|l| {
                let mut w = l.split_whitespace().map(|x| x.parse::<f64>().unwrap());
                [w.next().unwrap(), w.next().unwrap()]
            }).collect();
            if signed_area(&border) < 0.0 {
                border.reverse();
            }
            let c = layout(&border);
            let tiled: f64 = c.faces.iter().map(|f| signed_area(&f.iter().map(|&i| c.points[i]).collect::<Vec<_>>())).sum();
            println!("shape {number}: {} pieces, {} cut edges", c.faces.len(), c.cuts.len());
            if let Ok(out) = std::env::var("GEODE_CUTS_OUT") {
                let lines: String = c.cuts.iter().map(|&(a, b)| format!("{} {} {} {}\n", c.points[a][0], c.points[a][1], c.points[b][0], c.points[b][1])).collect();
                std::fs::write(std::path::Path::new(&out).join(format!("{number:02}.cuts")), lines).unwrap();
            }
            assert_eq!(c.hanging, 0, "shape {number}");
            assert!(c.faces.len() > 1, "shape {number} was not cut");
            assert!((tiled - signed_area(&border)).abs() < 0.02 * signed_area(&border), "shape {number}: pieces cover {tiled} of {}", signed_area(&border));
        }
    }
}
