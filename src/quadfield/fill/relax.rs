//! A last pass over finished, smoothed quads that makes the grid lines straighter and the mesh more regular, never at
//! the price of a flipped, crossing or folded quad or a bad corner.

use super::*;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};

/// Counts the rounds of `relax_patches`, so a thread knows whether its copy of the points is from this round.
static SNAPSHOT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// A thread's own copy of the points, and the round it was taken in.
    static SCRATCH: std::cell::RefCell<(u64, Vec<V3>)> = const { std::cell::RefCell::new((u64::MAX, Vec::new())) };
}

/// For every point with exactly four quads about it, its four neighbours in the order round it.
pub(super) fn crosses(quads: &[[u32; 4]], points: usize) -> Vec<Option<[u32; 4]>> {
    let mut around: Vec<Vec<(usize, usize)>> = vec![Vec::new(); points];
    for (f, q) in quads.iter().enumerate() {
        for (k, &a) in q.iter().enumerate() {
            around[a as usize].push((f, k));
        }
    }
    around.iter().map(|faces| {
        if faces.len() != 4 {
            return None;
        }
        let next = |&(f, k): &(usize, usize)| quads[f][(k + 1) % 4];
        let before = |&(f, k): &(usize, usize)| quads[f][(k + 3) % 4];
        let mut out = [next(&faces[0]); 4];
        let mut at = faces[0];
        for slot in out.iter_mut().skip(1) {
            at = *faces.iter().find(|&f| before(f) == next(&at))?;
            *slot = next(&at);
        }
        let mut sorted = out;
        sorted.sort_unstable();
        (sorted.windows(2).all(|w| w[0] != w[1]) && faces.iter().any(|f| before(f) == next(&at))).then_some(out)
    }).collect()
}

/// How many degrees the two lines through a point with these neighbours turn there, as one number that is led by the
/// larger turn (the corner is `to`).
fn bend(to: V3, near: &[V3; 4]) -> f64 {
    let turn = |a: V3, b: V3| 180.0 - dot(unit(sub(a, to)), unit(sub(b, to))).clamp(-1.0, 1.0).acos().to_degrees();
    let (a, b) = (turn(near[0], near[2]), turn(near[1], near[3]));
    (a * a + b * b).sqrt()
}

impl Quads<'_> {
    /// Where the points that do not have four quads about them are: at the ends of arcs, inside arcs, or inside a patch
    /// filled in way 0 to 3 (see `patch`), as a line of counts.
    pub fn irregular_report(&self) -> String {
        let mut valence = vec![0usize; self.positions.len()];
        self.quads.iter().for_each(|q| q.iter().for_each(|&a| valence[a as usize] += 1));
        let mut node = vec![false; valence.len()];
        let mut inside = vec![false; valence.len()];
        for arc in &self.arcs {
            node[arc[0] as usize] = true;
            node[arc[arc.len() - 1] as usize] = true;
            arc[1..arc.len() - 1].iter().for_each(|&a| inside[a as usize] = true);
        }
        let mut way_of = vec![None; self.spans.len()];
        self.spans.iter().enumerate().for_each(|(p, s)| way_of[p] = s.2);
        let mut counts: std::collections::BTreeMap<String, [usize; 3]> = std::collections::BTreeMap::new();
        for (a, &v) in valence.iter().enumerate() {
            if v == 4 || v == 0 {
                continue;
            }
            let kind = if node[a] { "arc end".to_string() } else if inside[a] { "inside an arc".to_string() } else {
                let way = self.owner.get(a).and_then(|&p| way_of.get(p).copied().flatten());
                format!("patch way {way:?}")
            };
            counts.entry(kind).or_default()[(v.max(3) - 3).min(2)] += 1;
        }
        let mut patterns: std::collections::BTreeMap<[usize; 4], usize> = std::collections::BTreeMap::new();
        for q in &self.quads {
            let v = q.map(|a| valence[a as usize]);
            if v.iter().filter(|&&x| x != 4).count() >= 2 {
                // Rotated to the smallest start.
                let best = (0..4).map(|k| [v[k], v[(k + 1) % 4], v[(k + 2) % 4], v[(k + 3) % 4]]).min().unwrap();
                *patterns.entry(best).or_default() += 1;
            }
        }
        let mut common: Vec<_> = patterns.into_iter().collect();
        common.sort_by_key(|p| std::cmp::Reverse(p.1));
        common.truncate(12);
        format!("irregular points [valence 3, -, 5 or more] by place: {counts:?}; quads with two or more by valences: {common:?}")
    }

    /// Moves the points that have four quads about them (and are not `held`) towards the middle of their neighbours and
    /// back onto the surface, `rounds` times, so that the grid lines run straight through them. A point only moves when
    /// its lines bend less afterwards and its quads, which must all be good before, stay so: no worse a corner, no
    /// new crossing or fold, and no further from the surface (`off`) than `OFF` or than before.
    /// Returns how many moves it made.
    pub fn straighten(&mut self, held: &[bool], rounds: usize, normal: &dyn Fn(V3) -> V3, off: &dyn Fn(V3) -> f64, entering: &dyn Fn(usize)) -> usize {
        let n = self.positions.len();
        let faces: Vec<&[u32]> = self.quads.iter().map(|q| &q[..]).chain(self.triangles.iter().map(|t| &t[..])).collect();
        let mut around = vec![Vec::new(); n];
        let mut across: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, q) in faces.iter().enumerate() {
            for k in 0..q.len() {
                let (a, b) = (q[k], q[(k + 1) % q.len()]);
                across.entry((a.min(b), a.max(b))).or_default().push(i);
                around[a as usize].push(i);
            }
        }
        let mut open = vec![false; n];
        for (&(a, b), on) in &across {
            if on.len() != 2 {
                open[a as usize] = true;
                open[b as usize] = true;
            }
        }
        let rings = if self.triangles.is_empty() { crosses(&self.quads, n) } else { vec![None; n] };
        let edge_length = {
            let sum: f64 = across.keys().map(|&(a, b)| len(sub(self.positions[a as usize], self.positions[b as usize]))).sum();
            sum / across.len().max(1) as f64
        };
        let mut stirred = vec![true; n];
        let mut moves = 0;
        let mut facing: Vec<V3> = Vec::new();
        let mut grid = FaceGrid { cell: 1.0, cells: HashMap::new() };
        for round in 0..rounds {
            if crate::sdf_quads::stop() {
                break;
            }
            let was = std::mem::replace(&mut stirred, vec![false; n]);
            if round % 10 == 0 {
                facing = faces.iter().map(|q| normal(mul(q.iter().fold([0.0; 3], |s, &i| add(s, self.positions[i as usize])), 1.0 / q.len() as f64))).collect();
                grid = FaceGrid::new(&self.positions, &faces, 4.0 * edge_length);
            }
            for i in 0..n {
                let Some(ring) = rings[i].filter(|_| !held[i] && !open[i] && was[i]) else { continue };
                let p = self.positions[i];
                let positions = &self.positions;
                let near = ring.map(|j| positions[j as usize]);
                let before = bend(p, &near);
                if before < 0.5 {
                    continue;
                }
                entering(self.owner.get(i).copied().unwrap_or(usize::MAX));
                let moved = |f: usize, to: V3| {
                    let mut q = [[0.0; 3]; 4];
                    for (slot, &j) in q.iter_mut().zip(faces[f]) {
                        *slot = if j as usize == i { to } else { positions[j as usize] };
                    }
                    (q, faces[f].len())
                };
                let judge = |to: V3| around[i].iter().map(|&f| {
                    let (q, n) = moved(f, to);
                    cost(&q[..n], facing[f])
                }).sum::<f64>();
                if judge(p) > 1e-9 {
                    continue;
                }
                let height = |f: usize, to: V3| {
                    let (q, n) = moved(f, to);
                    let k = faces[f].iter().position(|&j| j as usize == i).unwrap_or(0);
                    let centre = off(mul(q[..n].iter().fold([0.0; 3], |s, &x| add(s, x)), 1.0 / n as f64));
                    [1, n - 1].iter().fold(centre, |w, &d| w.max(off(mul(add(q[k], q[(k + d) % n]), 0.5))))
                };
                let face_normal = |f: usize, to: V3| {
                    let (q, n) = if around[i].contains(&f) { moved(f, to) } else {
                        let mut q = [[0.0; 3]; 4];
                        for (slot, &j) in q.iter_mut().zip(faces[f]) {
                            *slot = positions[j as usize];
                        }
                        (q, faces[f].len())
                    };
                    unit((0..n).fold([0.0; 3], |s, k| add(s, cross(q[k], q[(k + 1) % n]))))
                };
                let folds = |to: V3| {
                    let mut count = 0;
                    for &f in &around[i] {
                        let face = faces[f];
                        let mine = face_normal(f, to);
                        for k in 0..face.len() {
                            let (a, b) = (face[k], face[(k + 1) % face.len()]);
                            if let Some(&g) = across[&(a.min(b), a.max(b))].iter().find(|&&g| g != f) {
                                count += (dot(mine, face_normal(g, to)) < FOLD_COS) as usize;
                            }
                        }
                    }
                    count
                };
                let crossed = |to: V3| {
                    let moved = |f: usize| moved(f, to);
                    crossings(positions, &faces, &grid, &around[i], &moved, 2.0 * edge_length)
                };
                let mean = near.iter().fold([0.0; 3], |s, &x| add(s, mul(x, 0.25)));
                let reach = near.iter().map(|&x| len(sub(x, p))).sum::<f64>() / 4.0;
                let mut crossings_before = None;
                let mut folds_before = None;
                let mut chosen = None;
                let aims = [mean, mul(add(near[0], near[2]), 0.5), mul(add(near[1], near[3]), 0.5)];
                for (aim, share) in [(0, 1.0), (0, 0.5), (1, 1.0), (2, 1.0), (1, 0.5), (2, 0.5), (0, 0.25)] {
                    let to = (self.project)(add(p, mul(sub(aims[aim], p), share)));
                    if len(sub(to, p)) > reach || len(sub(to, p)) < STILL * reach || bend(to, &near) > before - 0.1 || judge(to) > 1e-9 {
                        continue;
                    }
                    if !around[i].iter().all(|&f| height(f, to) <= OFF || height(f, to) <= height(f, p)) {
                        continue;
                    }
                    if folds(to) > *folds_before.get_or_insert_with(|| folds(p)) || crossed(to) > *crossings_before.get_or_insert_with(|| crossed(p)) {
                        continue;
                    }
                    chosen = Some(to);
                    break;
                }
                if let Some(to) = chosen {
                    self.positions[i] = to;
                    moves += 1;
                    stirred[i] = true;
                    ring.iter().for_each(|&j| stirred[j as usize] = true);
                }
            }
        }
        moves
    }
}

/// The corner deviation from a right angle, in radians, that a move may always take a quad to.
const WORST_TURN: f64 = 0.7;

/// How much the spread of a quad's edge lengths counts against its corners being off square in `irregularity`.
const SPREAD_WEIGHT: f64 = 2.0;

/// The squared distance of a quad's corners from a right angle (radians) plus the squared relative spread of its edge
/// lengths: zero for a square.
fn irregularity(p: &[V3]) -> f64 {
    let n = p.len();
    let lengths: Vec<f64> = (0..n).map(|k| len(sub(p[(k + 1) % n], p[k]))).collect();
    let mean = lengths.iter().sum::<f64>() / n as f64;
    let spread: f64 = lengths.iter().map(|l| (l / mean.max(1e-12) - 1.0).powi(2)).sum();
    let turns: f64 = (0..n).map(|k| {
        let [at, next, last] = [k, k + 1, k + n - 1].map(|j| p[j % n]);
        let angle = dot(unit(sub(next, at)), unit(sub(last, at))).clamp(-1.0, 1.0).acos();
        (angle - std::f64::consts::FRAC_PI_2).powi(2)
    }).sum();
    turns + SPREAD_WEIGHT * spread
}

/// The largest distance of a corner from a right angle among the quads, in radians.
fn crookedest(quads: &[[V3; 4]]) -> f64 {
    quads.iter().flat_map(|p| (0..4).map(move |k| {
        let [at, next, last] = [k, k + 1, k + 3].map(|j| p[j % 4]);
        (dot(unit(sub(next, at)), unit(sub(last, at))).clamp(-1.0, 1.0).acos() - std::f64::consts::FRAC_PI_2).abs()
    })).fold(0.0, f64::max)
}

/// The smallest sine of a corner angle of the face, seen against `normal`: negative when a corner is turned over.
fn flattest(p: &[V3], normal: V3) -> f64 {
    let n = p.len();
    (0..n).map(|k| {
        let [at, next, last] = [k, k + 1, k + n - 1].map(|j| p[j % n]);
        let (a, b) = (sub(next, at), sub(last, at));
        dot(cross(a, b), normal) / (len(a) * len(b)).max(1e-18)
    }).fold(f64::MAX, f64::min)
}

/// The square that fits a quad best (same middle, size and facing), as its four corners.
fn square_of(p: &[V3; 4], normal: V3) -> [V3; 4] {
    let middle = mul(p.iter().fold([0.0; 3], |s, &x| add(s, x)), 0.25);
    let (d0, d1) = (sub(p[2], p[0]), sub(p[3], p[1]));
    // In a square facing `normal`, the second diagonal is the first turned a quarter round.
    let across = cross(normal, d1);
    let half = mul(sub(d0, across), 0.25);
    let side = cross(normal, half);
    [sub(middle, half), sub(middle, side), add(middle, half), add(middle, side)]
}

impl Quads<'_> {
    /// Relaxes the inside of each patch towards square quads of even size: every point that is not `held` (and has
    /// closed quads about it) moves towards the mean of the corners it would have in the best-fitting squares of its
    /// quads, and back onto the surface, up to `rounds` times or until nothing moves. A move is made only when it lowers
    /// the irregularity of the point's faces and keeps all their corners turned the right way, makes no new crossing or
    /// fold, and takes nothing further from the surface (`off`) than `OFF` or than it was. Points only look at the
    /// faces they belong to, so a patch is relaxed on its own. Returns the rounds it took.
    pub fn relax_patches(&mut self, held: &[bool], rounds: usize, normal: &(dyn Fn(V3) -> V3 + Sync), off: &(dyn Fn(V3) -> f64 + Sync), entering: &(dyn Fn(usize) + Sync)) -> usize {
        let n = self.positions.len();
        let faces: Vec<&[u32]> = self.quads.iter().map(|q| &q[..]).chain(self.triangles.iter().map(|t| &t[..])).collect();
        let quad_count = self.quads.len();
        let mut around = vec![Vec::new(); n];
        let mut across: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, q) in faces.iter().enumerate() {
            for k in 0..q.len() {
                let (a, b) = (q[k], q[(k + 1) % q.len()]);
                across.entry((a.min(b), a.max(b))).or_default().push(i);
                around[a as usize].push(i);
            }
        }
        let mut open = vec![false; n];
        for (&(a, b), on) in &across {
            if on.len() != 2 {
                open[a as usize] = true;
                open[b as usize] = true;
            }
        }
        let edge_length = {
            let sum: f64 = across.keys().map(|&(a, b)| len(sub(self.positions[a as usize], self.positions[b as usize]))).sum();
            sum / across.len().max(1) as f64
        };
        let mut grid = FaceGrid { cell: 1.0, cells: HashMap::new() };
        let mut done = 0;
        // The points each patch moves, in index order. Patches are relaxed side by side, each seeing the others as they were at
        // the start of the round.
        let mut by_patch: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for i in 0..n {
            if !(held[i] || open[i] || around[i].is_empty()) && self.owner.get(i).is_some_and(|&o| o != usize::MAX) {
                by_patch.entry(self.owner[i]).or_default().push(i);
            }
        }
        let by_patch: Vec<Vec<usize>> = by_patch.into_values().collect();
        let project = self.project;
        let owner = &self.owner;
        for round in 0..rounds {
            if crate::sdf_quads::stop() {
                break;
            }
            done = round + 1;
            let facing: Vec<V3> = faces.par_iter().map(|q| normal(mul(q.iter().fold([0.0; 3], |s, &i| add(s, self.positions[i as usize])), 1.0 / q.len() as f64))).collect();
            if round % 10 == 0 {
                grid = FaceGrid::new(&self.positions, &faces, 4.0 * edge_length);
            }
            let stamp = SNAPSHOT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let start = &self.positions;
            let moves: Vec<Vec<(usize, V3)>> = by_patch.par_iter().map(|points| SCRATCH.with(|cell| {
                let mut scratch = cell.borrow_mut();
                if scratch.0 != stamp {
                    scratch.0 = stamp;
                    scratch.1.clear();
                    scratch.1.extend_from_slice(start);
                }
                let local = &mut scratch.1;
                let mut moved_here: Vec<(usize, V3)> = Vec::new();
            for &i in points {
                let p = local[i];
                let positions: &[V3] = &local[..];
                let mut target = [0.0; 3];
                let mut count = 0;
                for &f in around[i].iter().filter(|&&f| f < quad_count) {
                    let face = faces[f];
                    let Some(k) = face.iter().position(|&j| j as usize == i) else { continue };
                    let corners = [0, 1, 2, 3].map(|d| positions[face[d] as usize]);
                    target = add(target, square_of(&corners, facing[f])[k]);
                    count += 1;
                }
                if count == 0 {
                    continue;
                }
                let target = mul(target, 1.0 / count as f64);
                let moved = |f: usize, to: V3| {
                    let mut q = [[0.0; 3]; 4];
                    for (slot, &j) in q.iter_mut().zip(faces[f]) {
                        *slot = if j as usize == i { to } else { positions[j as usize] };
                    }
                    (q, faces[f].len())
                };
                let energy = |to: V3| around[i].iter().filter(|&&f| f < quad_count).map(|&f| irregularity(&moved(f, to).0)).sum::<f64>();
                let turned = |to: V3| around[i].iter().map(|&f| {
                    let (q, n) = moved(f, to);
                    flattest(&q[..n], facing[f])
                }).fold(f64::MAX, f64::min);
                let height = |f: usize, to: V3| {
                    let (q, n) = moved(f, to);
                    let k = faces[f].iter().position(|&j| j as usize == i).unwrap_or(0);
                    let centre = off(mul(q[..n].iter().fold([0.0; 3], |s, &x| add(s, x)), 1.0 / n as f64));
                    [1, n - 1].iter().fold(centre, |w, &d| w.max(off(mul(add(q[k], q[(k + d) % n]), 0.5))))
                };
                let face_normal = |f: usize, to: V3| {
                    let (q, n) = if around[i].contains(&f) { moved(f, to) } else {
                        let mut q = [[0.0; 3]; 4];
                        for (slot, &j) in q.iter_mut().zip(faces[f]) {
                            *slot = positions[j as usize];
                        }
                        (q, faces[f].len())
                    };
                    unit((0..n).fold([0.0; 3], |s, k| add(s, cross(q[k], q[(k + 1) % n]))))
                };
                let folds = |to: V3| {
                    let mut count = 0;
                    for &f in &around[i] {
                        let face = faces[f];
                        let mine = face_normal(f, to);
                        for k in 0..face.len() {
                            let (a, b) = (face[k], face[(k + 1) % face.len()]);
                            if let Some(&g) = across[&(a.min(b), a.max(b))].iter().find(|&&g| g != f) {
                                count += (dot(mine, face_normal(g, to)) < FOLD_COS) as usize;
                            }
                        }
                    }
                    count
                };
                let crossed = |to: V3| {
                    let moved = |f: usize| moved(f, to);
                    crossings(positions, &faces, &grid, &around[i], &moved, 2.0 * edge_length)
                };
                entering(owner[i]);
                let crooked = |to: V3| crookedest(&around[i].iter().filter(|&&f| f < quad_count).map(|&f| moved(f, to).0).collect::<Vec<_>>());
                let (before, flat_before, crooked_before) = (energy(p), turned(p), crooked(p));
                if before < 1e-9 {
                    continue;
                }
                let reach = around[i].iter().map(|&f| faces[f].iter().map(|&j| len(sub(positions[j as usize], p))).sum::<f64>() / faces[f].len() as f64).sum::<f64>() / around[i].len() as f64;
                // Candidates: the square fit, and a damped Newton step on the irregularity along the surface.
                let mut aims = vec![add(p, mul(sub(target, p), 1.0)), add(p, mul(sub(target, p), 0.5))];
                let n0 = facing[around[i][0]];
                let helper = if n0[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                let u = unit(cross(n0, helper));
                let w = cross(n0, u);
                let h = 0.02 * reach;
                let at = |a: f64, b: f64| add(p, add(mul(u, a * h), mul(w, b * h)));
                let [e_p, e_u, e_mu, e_w, e_mw, e_uw] = [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0), (1.0, 1.0)].map(|(a, b)| energy(at(a, b)));
                let gradient = [(e_u - e_mu) / (2.0 * h), (e_w - e_mw) / (2.0 * h)];
                let hessian = [[(e_u - 2.0 * e_p + e_mu) / (h * h), (e_uw - e_u - e_w + e_p) / (h * h)], [0.0, (e_w - 2.0 * e_p + e_mw) / (h * h)]];
                let det = hessian[0][0] * hessian[1][1] - hessian[0][1] * hessian[0][1];
                if hessian[0][0] > 0.0 && det > 1e-12 {
                    let step = [-(hessian[1][1] * gradient[0] - hessian[0][1] * gradient[1]) / det, -(hessian[0][0] * gradient[1] - hessian[0][1] * gradient[0]) / det];
                    let to = add(p, add(mul(u, step[0]), mul(w, step[1])));
                    aims.push(to);
                    aims.push(add(p, mul(sub(to, p), 0.5)));
                }
                let size = (gradient[0] * gradient[0] + gradient[1] * gradient[1]).sqrt().max(1e-18);
                for s in [0.3, 0.1, 0.03] {
                    aims.push(add(p, mul(add(mul(u, -gradient[0]), mul(w, -gradient[1])), s * reach / size)));
                }
                let mut chosen: Option<(f64, V3)> = None;
                let (mut folds_before, mut crossings_before) = (None, None);
                for aim in aims {
                    let to = project(aim);
                    let step = len(sub(to, p));
                    if step > reach || step < STILL * reach {
                        continue;
                    }
                    let after = energy(to);
                    if after >= before - 1e-9 || chosen.is_some_and(|(best, _)| after >= best) {
                        continue;
                    }
                    if crooked(to) > crooked_before.max(WORST_TURN) || turned(to) < flat_before.min(0.1) || !around[i].iter().all(|&f| height(f, to) <= OFF || height(f, to) <= height(f, p)) {
                        continue;
                    }
                    if folds(to) > *folds_before.get_or_insert_with(|| folds(p)) || crossed(to) > *crossings_before.get_or_insert_with(|| crossed(p)) {
                        continue;
                    }
                    chosen = Some((after, to));
                }
                let chosen = chosen.map(|(_, to)| to);
                if let Some(to) = chosen {
                    local[i] = to;
                    moved_here.push((i, to));
                }
            }
            // Put the patch's points back, so the next patch this thread takes sees the start of the round.
            for &(i, _) in &moved_here {
                local[i] = start[i];
            }
            moved_here
            })).collect();
            let mut furthest: f64 = 0.0;
            for (i, to) in moves.into_iter().flatten() {
                furthest = furthest.max(len(sub(to, self.positions[i])));
                self.positions[i] = to;
            }
            if furthest < 1e-4 * edge_length {
                break;
            }
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_of_quads(side: usize) -> (Vec<V3>, Vec<[u32; 4]>) {
        let w = side as u32 + 1;
        let positions = (0..w * w).map(|i| [(i % w) as f64, (i / w) as f64, 0.0]).collect();
        let mut quads = Vec::new();
        for y in 0..side as u32 {
            for x in 0..side as u32 {
                let a = y * w + x;
                quads.push([a, a + 1, a + 1 + w, a + w]);
            }
        }
        (positions, quads)
    }

    fn quads_of<'a>(positions: Vec<V3>, quads: Vec<[u32; 4]>, project: &'a (dyn Fn(V3) -> V3 + Sync)) -> Quads<'a> {
        Quads { positions, quads, triangles: Vec::new(), tris: 0.0, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), redo: Default::default(), arcs: Vec::new(), lines: Vec::new(), project, normal: None, whole: false, tiled: Vec::new(), prefetched: None }
    }

    #[test]
    fn the_four_neighbours_of_an_inner_point_come_in_order() {
        let (_, quads) = grid_of_quads(2);
        let ring = crosses(&quads, 9);
        assert!(ring[0].is_none() && ring[1].is_none());
        let ring = ring[4].unwrap();
        let mut sorted = ring;
        sorted.sort_unstable();
        assert_eq!(sorted, [1, 3, 5, 7]);
        assert_eq!(ring[0] + ring[2], 8);
        assert_eq!(ring[1] + ring[3], 8);
    }

    #[test]
    fn straightening_moves_a_pushed_point_back_and_leaves_held_ones() {
        let flat = |p: V3| [p[0], p[1], 0.0];
        let (mut positions, quads) = grid_of_quads(4);
        let straight = positions.clone();
        positions[12] = [2.3, 1.8, 0.0];
        let mut out = quads_of(positions, quads, &flat);
        let up = |_| [0.0, 0.0, 1.0];
        let level = |p: V3| p[2].abs();
        let mut held = vec![true; 25];
        assert_eq!(out.straighten(&held, 20, &up, &level, &|_| {}), 0);
        held[12] = false;
        assert!(out.straighten(&held, 40, &up, &level, &|_| {}) > 0);
        assert!(len(sub(out.positions[12], straight[12])) < 0.05, "{:?}", out.positions[12]);
        assert!((0..25).all(|i| i == 12 || out.positions[i] == straight[i]));
    }

    #[test]
    fn straightening_never_turns_a_quad_over() {
        let flat = |p: V3| [p[0], p[1], 0.0];
        let (mut positions, quads) = grid_of_quads(2);
        positions[4] = [0.9, 1.1, 0.0];
        let mut out = quads_of(positions, quads, &flat);
        let up = |_| [0.0, 0.0, 1.0];
        let mut held = vec![true; 9];
        held[4] = false;
        out.straighten(&held, 20, &up, &|p: V3| p[2].abs(), &|_| {});
        for q in &out.quads {
            let at = |k: usize| out.positions[q[k % 4] as usize];
            let turn = (0..4).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))));
            assert!(turn[2] > 0.0);
        }
    }
}
