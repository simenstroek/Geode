//! Topological cleanup of a filled patch: what a person does by hand after a rough fill. Local operators on the quad mesh,
//! every border point fixed in place (its role may change: a side point that takes three quads, a corner that takes two):
//! rotating an edge in the hexagon its two quads make, and collapsing a quad along a diagonal. A step is taken only when
//! the combined objective improves: squareness (both meshes settled a few rounds round the change, flat, on the surface's
//! local plane) against the topology's price, which is a charge per irregular point, one more for each that sits in a knot
//! of three within two edges, and a little for a like pair (3-3, 5-5) side by side (lessons §3-4, §6). Steepest step first,
//! ties by the position of the edge, to a fixed point, so the result does not depend on the point numbering.

use super::*;
use super::obj::{Frame, Graph, graph, IRREGULAR};
use std::collections::HashSet;

/// `GEODE_CLEAN=0` (read once, for measuring) turns the cleanup off.
pub(in crate::quadfield) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_CLEAN").map_or(true, |v| v != "0"))
}

/// `GEODE_CLEAN_TILE=0` (read once, measuring): the searched filler does not clean each candidate before it chooses.
pub(in crate::quadfield) fn in_candidates() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_CLEAN_TILE").map_or(true, |v| v != "0"))
}

/// Drops the points no quad uses (after collapses), renumbering the rest in order; the first `fixed` stay.
pub(in crate::quadfield) fn compact(points: &mut Vec<V3>, quads: &mut Vec<[u32; 4]>, fixed: usize) {
    let mut used = vec![false; points.len()];
    quads.iter().flatten().for_each(|&i| used[i as usize] = true);
    let mut renumber = vec![0u32; points.len()];
    let mut kept: Vec<V3> = Vec::new();
    for k in 0..points.len() {
        if k < fixed || used[k] {
            renumber[k] = kept.len() as u32;
            kept.push(points[k]);
        }
    }
    quads.iter_mut().for_each(|q| q.iter_mut().for_each(|i| *i = renumber[*i as usize]));
    *points = kept;
}

/// `GEODE_CLEAN_SLIDE=0` (read once, measuring) leaves out steps that leave as many irregular points but move them nearer the border.
fn slides() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_CLEAN_SLIDE").map_or(true, |v| v != "0"))
}

/// Settle rounds of the two meshes a step is judged on.
const ROUNDS: usize = 6;
/// Steps at most (each lowers the objective, so this is only a bound on the time).
const STEPS: usize = 300;
/// The least gain that makes a step.
/// Steps looked at geometrically per pass, the best by topology first.
pub(in crate::quadfield) const LOOKED: usize = 8;
const GAIN: f64 = 1e-4;

/// One step: the quads it leaves (all of them), the quads it replaces, and the point it removes.
struct Step {
    quads: Vec<[u32; 4]>,
    /// Indices of the quads it changed (in the old list; for a collapse the removed one).
    old: Vec<usize>,
    removed: Option<u32>,
    /// The point a collapse kept, and where it goes.
    moved: Option<(u32, V3)>,
}

fn spin(q: [u32; 4], at: usize) -> [u32; 4] {
    [q[at % 4], q[(at + 1) % 4], q[(at + 2) % 4], q[(at + 3) % 4]]
}

fn position(q: &[u32; 4], v: u32) -> Option<usize> {
    q.iter().position(|&x| x == v)
}

fn distinct(q: &[u32; 4]) -> bool {
    (0..4).all(|i| (i + 1..4).all(|j| q[i] != q[j]))
}

/// The steps that rotate edge (a, b), shared by quads `i` (a to b) and `j` (b to a), both ways.
fn rotations(quads: &[[u32; 4]], g: &Graph, i: usize, j: usize, a: u32, b: u32) -> Vec<Step> {
    let q1 = spin(quads[i], position(&quads[i], a).unwrap());
    let q2 = spin(quads[j], position(&quads[j], b).unwrap());
    // q1 = [a, b, c, d], q2 = [b, a, e, f]; the hexagon a e f b c d.
    let (c, d, e, f) = (q1[2], q1[3], q2[2], q2[3]);
    let mut out = Vec::new();
    for (one, two, x, y) in [([e, f, b, c], [c, d, a, e], e, c), ([f, b, c, d], [d, a, e, f], f, d)] {
        if !distinct(&one) || !distinct(&two) || g.next[x as usize].binary_search(&y).is_ok() {
            continue;
        }
        let mut q = quads.to_vec();
        q[i] = one;
        q[j] = two;
        out.push(Step { quads: q, old: vec![i, j], removed: None, moved: None });
    }
    out
}

/// The steps that collapse quad `i` along either diagonal.
fn collapses(quads: &[[u32; 4]], g: &Graph, points: &[V3], fixed: usize, i: usize) -> Vec<Step> {
    let mut out = Vec::new();
    for k in 0..2 {
        let q = quads[i];
        let (a, b) = (q[k], q[k + 2]);
        let (x, y) = (q[k + 1], q[(k + 3) % 4]);
        if (a as usize) < fixed && (b as usize) < fixed {
            continue;
        }
        // Only the quad's other two corners may be next to both.
        let common = g.next[a as usize].iter().filter(|u| g.next[b as usize].binary_search(u).is_ok()).count();
        if common != 2 {
            continue;
        }
        let (keep, drop) = if (b as usize) < fixed { (b, a) } else { (a, b) };
        let _ = (x, y);
        let mut list: Vec<[u32; 4]> = Vec::with_capacity(quads.len() - 1);
        let mut ok = true;
        for (n, other) in quads.iter().enumerate() {
            if n == i {
                continue;
            }
            let mut o = *other;
            if o.contains(&drop) {
                if o.contains(&keep) {
                    ok = false;
                    break;
                }
                o.iter_mut().for_each(|v| if *v == drop { *v = keep });
            }
            list.push(o);
        }
        if !ok {
            continue;
        }
        let at = if (keep as usize) < fixed { points[keep as usize] } else { mul(add(points[a as usize], points[b as usize]), 0.5) };
        out.push(Step { quads: list, old: vec![i], removed: Some(drop), moved: Some((keep, at)) });
    }
    out
}

/// How many quads each point gains (or loses) by the step, for the points that change.
fn deltas(quads: &[[u32; 4]], g: &Graph, step: &Step) -> Vec<(u32, i64)> {
    let mut out: Vec<(u32, i64)> = Vec::new();
    let mut add = |v: u32, d: i64| match out.iter_mut().find(|e| e.0 == v) {
        Some(e) => e.1 += d,
        None => out.push((v, d)),
    };
    match step.moved {
        // A collapse: the point kept takes the quads of the one dropped, less the quad that goes; its other two corners lose it.
        Some((keep, _)) => {
            let q = quads[step.old[0]];
            let drop = step.removed.unwrap();
            add(keep, g.faces[drop as usize] as i64 - 2);
            add(drop, -(g.faces[drop as usize] as i64));
            for &v in &q {
                if v != keep && v != drop {
                    add(v, -1);
                }
            }
        }
        None => {
            for &i in &step.old {
                for &v in &quads[i] {
                    add(v, -1);
                }
                for &v in &step.quads[i] {
                    add(v, 1);
                }
            }
        }
    }
    out.retain(|e| e.1 != 0);
    out
}

fn plane(points: &[V3], quads: &[[u32; 4]]) -> V3 {
    let n = quads.iter().fold([0.0; 3], |s, q| {
        let p = q.map(|i| points[i as usize]);
        add(s, cross(sub(p[2], p[0]), sub(p[3], p[1])))
    });
    if len(n) > 1e-300 { unit(n) } else { [0.0, 0.0, 1.0] }
}

/// The border seen from above (along its mean normal): a step may not leave a quad that lies across it, e.g. a quad that
/// joins border points over a concave side (it would cross the neighbouring patch, which this patch never sees).
struct Outline {
    basis: [V3; 2],
    ring: Vec<[f64; 2]>,
}

impl Outline {
    fn new(points: &[V3], fixed: usize) -> Self {
        let middle = mul(points[..fixed].iter().fold([0.0; 3], |s, &p| add(s, p)), 1.0 / fixed.max(1) as f64);
        let up = plane_of_border(points, fixed, middle);
        let seed = if up[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let u = unit(cross(up, seed));
        let basis = [u, cross(up, u)];
        let ring = points[..fixed].iter().map(|&p| [dot(p, basis[0]), dot(p, basis[1])]).collect();
        Outline { basis, ring }
    }

    fn inside(&self, p: V3) -> bool {
        let (x, y) = (dot(p, self.basis[0]), dot(p, self.basis[1]));
        let mut inside = false;
        let n = self.ring.len();
        for k in 0..n {
            let (a, b) = (self.ring[k], self.ring[(k + 1) % n]);
            if (a[1] > y) != (b[1] > y) && x < a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
                inside = !inside;
            }
        }
        inside
    }

    /// How many of these quads lie across the border: the middle outside, or an edge between border points that are not
    /// neighbours on it with its middle outside.
    fn across(&self, points: &[V3], quads: &[[u32; 4]], fixed: usize) -> usize {
        let at = |i: u32| points[i as usize];
        quads.iter().filter(|q| {
            let middle = mul(q.iter().fold([0.0; 3], |s, &i| add(s, at(i))), 0.25);
            !self.inside(middle) || (0..4).any(|k| {
                let (a, b) = (q[k], q[(k + 1) % 4]);
                let (a, b) = (a as usize, b as usize);
                a < fixed && b < fixed && (a + 1) % fixed != b && (b + 1) % fixed != a && !self.inside(mul(add(at(a as u32), at(b as u32)), 0.5))
            })
        }).count()
    }
}

fn plane_of_border(points: &[V3], fixed: usize, middle: V3) -> V3 {
    let n = (0..fixed).fold([0.0; 3], |s, k| add(s, cross(sub(points[k], middle), sub(points[(k + 1) % fixed], middle))));
    if len(n) > 1e-300 { unit(n) } else { [0.0, 0.0, 1.0] }
}

/// Settles the points `movable` among `quads` (the rest hold) a few rounds, flat in the quads' own plane, and returns the
/// squareness summed, the least, and whether a quad is bad.
fn settled(points: &mut [V3], quads: &[[u32; 4]], movable: &HashSet<u32>, spacing: f64) -> (f64, f64, bool) {
    let mut local: Vec<u32> = Vec::new();
    let mut map: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    for pass in 0..2 {
        for q in quads {
            for &v in q {
                if movable.contains(&v) == (pass == 1) {
                    map.entry(v).or_insert_with(|| {
                        local.push(v);
                        local.len() as u32 - 1
                    });
                }
            }
        }
    }
    let frozen = local.iter().filter(|v| !movable.contains(v)).count();
    let mut at: Vec<V3> = local.iter().map(|&v| points[v as usize]).collect();
    let mapped: Vec<[u32; 4]> = quads.iter().map(|q| q.map(|v| map[&v])).collect();
    let up = plane(&at, &mapped);
    let identity = |p: V3| p;
    judge::relax(&mut at, &mapped, frozen, spacing, ROUNDS, &identity, &|_| up);
    for (k, &v) in local.iter().enumerate() {
        if movable.contains(&v) {
            points[v as usize] = at[k];
        }
    }
    let (mut sum, mut least, mut bad) = (0.0, 1.0f64, false);
    for q in &mapped {
        let p = q.map(|i| at[i as usize]);
        let s = judge::squareness(p);
        sum += s;
        least = least.min(s);
        bad |= judge::bad(p, up);
    }
    (sum, least, bad)
}

/// The step's gain: the squareness it brings (summed over the quads that differ, each against the patch's mean `m0`) less
/// the topology's price. Returns the gain and the points as the step leaves them.
fn judge_step(points: &[V3], quads: &[[u32; 4]], g: &Graph, step: &Step, fixed: usize, spacing: f64, m0: f64, outline: &Outline) -> Option<(f64, Vec<V3>)> {
    // The points that may move: the step's own points and their neighbours, but not border points.
    let mut changed: HashSet<u32> = HashSet::new();
    for &i in &step.old {
        changed.extend(quads[i]);
    }
    let mut movable: HashSet<u32> = HashSet::new();
    for &v in &changed {
        movable.insert(v);
        movable.extend(g.next[v as usize].iter().copied());
    }
    movable.retain(|&v| v as usize >= fixed && Some(v) != step.removed);
    let touching = |list: &[[u32; 4]]| list.iter().filter(|q| q.iter().any(|v| movable.contains(v))).copied().collect::<Vec<_>>();
    let before = touching(quads);
    let after = touching(&step.quads);
    let mut old_points = points.to_vec();
    let (old_sum, old_least, old_bad) = settled(&mut old_points, &before, &movable, spacing);
    let mut new_points = points.to_vec();
    if let Some((v, p)) = step.moved {
        new_points[v as usize] = p;
    }
    let (new_sum, new_least, new_bad) = settled(&mut new_points, &after, &movable, spacing);
    if (new_bad && !old_bad) || new_least < old_least.min(0.25) - 1e-9 {
        return None;
    }
    // Quads made only of border points are not in `after`: look at every quad the step's points are in.
    let near = |list: &[[u32; 4]]| list.iter().filter(|q| q.iter().any(|v| changed.contains(v))).copied().collect::<Vec<_>>();
    if outline.across(&new_points, &near(&step.quads), fixed) > outline.across(&old_points, &near(quads), fixed) {
        return None;
    }
    let gain = (new_sum - after.len() as f64 * m0) - (old_sum - before.len() as f64 * m0);
    Some((gain, new_points))
}

/// Cleans the mesh: `points` (the first `fixed` are the border, in loop order) and `quads`. Returns whether anything changed;
/// points a collapse took out are left in `points`, unused (the caller compacts).
pub(in crate::quadfield) fn run(points: &mut Vec<V3>, quads: &mut Vec<[u32; 4]>, fixed: usize, usual: &[u8], spacing: f64, looked: usize) -> bool {
    let frame = Frame { fixed, usual };
    let n = points.len();
    let outline = Outline::new(points, fixed);
    let start_across = outline.across(points, quads, fixed);
    let mut used = vec![false; n];
    quads.iter().flatten().for_each(|&v| used[v as usize] = true);
    let mut changed = false;
    let (started, mut geo, mut evals, mut passes) = (std::time::Instant::now(), 0.0f64, 0usize, 0usize);
    for _ in 0..STEPS {
        passes += 1;
        let g = graph(quads, n);
        let Some(now) = frame.price(&g, &used) else { break };
        if now < IRREGULAR - 1e-9 {
            break;
        }
        let depth_now = frame.depth(&g);
        let mean = quads.iter().map(|q| judge::squareness(q.map(|i| points[i as usize]))).sum::<f64>() / quads.len().max(1) as f64;
        // Edges and quads next to an irregular point.
        let near = |v: u32| frame.irregular(&g, v as usize) || g.next[v as usize].iter().any(|&u| frame.irregular(&g, u as usize));
        let mut edges: std::collections::BTreeMap<(u32, u32), (usize, usize)> = std::collections::BTreeMap::new();
        let mut owners: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
        for (i, q) in quads.iter().enumerate() {
            for k in 0..4 {
                owners.entry((q[k], q[(k + 1) % 4])).or_default().push(i);
            }
        }
        for (&(a, b), list) in &owners {
            if a < b {
                if let Some(other) = owners.get(&(b, a)) {
                    if (near(a) || near(b)) && list.len() == 1 && other.len() == 1 {
                        edges.insert((a, b), (list[0], other[0]));
                    }
                }
            }
        }
        let mut steps: Vec<(Step, [i64; 6])> = Vec::new();
        let key = |vs: &[u32]| {
            // The step's place: the mean of the points it touches, in 1/1000 of the spacing, and what it is.
            let m = mul(vs.iter().fold([0.0; 3], |s, &v| add(s, points[v as usize])), 1.0 / vs.len() as f64);
            [(m[0] / spacing * 1e3).round() as i64, (m[1] / spacing * 1e3).round() as i64, (m[2] / spacing * 1e3).round() as i64]
        };
        for (&(a, b), &(i, j)) in &edges {
            for (k, s) in rotations(quads, &g, i, j, a, b).into_iter().enumerate() {
                let m = key(&[a, b]);
                steps.push((s, [m[0], m[1], m[2], 0, k as i64, 0]));
            }
        }
        let mut seen_quads: HashSet<usize> = HashSet::new();
        for list in edges.values() {
            for &i in [list.0, list.1].iter() {
                if seen_quads.insert(i) {
                    for (k, s) in collapses(quads, &g, points, fixed, i).into_iter().enumerate() {
                        let m = key(&quads[i]);
                        steps.push((s, [m[0], m[1], m[2], 1, k as i64, 0]));
                    }
                }
            }
        }
        let mut best: Option<(f64, [i64; 6], usize, Vec<V3>)> = None;
        let mut taken_used = used.clone();
        let mut ranked: Vec<(f64, [i64; 6], usize)> = Vec::new();
        for (idx, (step, place)) in steps.iter().enumerate() {
            // Cheap first: the irregular points the step leaves, from the quads its points gain and lose.
            let change: i64 = deltas(quads, &g, step).iter().map(|&(v, d)| {
                let (v, was) = (v as usize, g.faces[v as usize]);
                let now = (was as i64 + d) as usize;
                let bad = |faces: usize| faces != 0 && if v < fixed { faces != usual[v] as usize } else { faces != 4 };
                bad(now) as i64 - bad(was) as i64
            }).sum();
            if change > 0 || (change == 0 && !slides()) {
                continue;
            }
            let g2 = graph(&step.quads, n);
            taken_used.clone_from(&used);
            if let Some(r) = step.removed {
                taken_used[r as usize] = false;
            }
            let Some(then) = frame.price(&g2, &taken_used) else { continue };
            let mut gain_topology = now - then;
            if gain_topology < 1e-9 {
                // No fewer or milder irregular points: only a step that takes them nearer the border.
                if gain_topology > -1e-9 && frame.depth(&g2) < depth_now {
                    gain_topology = 0.0;
                } else {
                    continue;
                }
            }
            ranked.push((gain_topology, *place, idx));
        }
        // Geometry only for the few steps the topology likes best.
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for &(gain_topology, place, idx) in ranked.iter().take(looked) {
            let (step, place) = (&steps[idx].0, &place);
            let t0 = std::time::Instant::now();
            let judged = judge_step(points, quads, &g, step, fixed, spacing, mean, &outline);
            geo += t0.elapsed().as_secs_f64();
            evals += 1;
            let Some((squareness, moved)) = judged else { continue };
            let gain = squareness + gain_topology;
            if gain <= GAIN {
                continue;
            }
            if best.as_ref().is_none_or(|b| gain > b.0 + 1e-9 || (gain > b.0 - 1e-9 && *place < b.1)) {
                best = Some((gain, *place, idx, moved));
            }
        }
        let Some((_, _, idx, moved)) = best else { break };
        let step = steps.swap_remove(idx).0;
        *points = moved;
        if let Some(r) = step.removed {
            used[r as usize] = false;
        }
        *quads = step.quads;
        changed = true;
    }
    static STATS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *STATS.get_or_init(|| std::env::var_os("GEODE_CLEAN_STATS").is_some()) {
        eprintln!("CLEAN across={} start={start_across} fixed={fixed}", outline.across(points, quads, fixed));
        eprintln!("CLEAN quads={} passes={passes} evals={evals} geo={:.1}ms total={:.1}ms", quads.len(), geo * 1e3, started.elapsed().as_secs_f64() * 1e3);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square grid of `side` x `side` quads, border first in loop order, then the inside.
    fn grid(side: usize) -> (Vec<V3>, Vec<[u32; 4]>, usize) {
        let m = side + 1;
        let mut ring: Vec<(usize, usize)> = Vec::new();
        for x in 0..side { ring.push((x, 0)); }
        for y in 0..side { ring.push((side, y)); }
        for x in (1..=side).rev() { ring.push((x, side)); }
        for y in (1..=side).rev() { ring.push((0, y)); }
        let mut id = vec![u32::MAX; m * m];
        let mut points = Vec::new();
        for &(x, y) in &ring {
            id[y * m + x] = points.len() as u32;
            points.push([x as f64, y as f64, 0.0]);
        }
        let fixed = points.len();
        for y in 1..side {
            for x in 1..side {
                id[y * m + x] = points.len() as u32;
                points.push([x as f64, y as f64, 0.0]);
            }
        }
        let mut quads = Vec::new();
        for y in 0..side {
            for x in 0..side {
                quads.push([id[y * m + x], id[y * m + x + 1], id[(y + 1) * m + x + 1], id[(y + 1) * m + x]]);
            }
        }
        (points, quads, fixed)
    }

    #[test]
    fn a_regular_grid_is_left_alone_and_a_rotated_edge_is_put_back() {
        let (mut points, mut quads, fixed) = grid(4);
        let usual: Vec<u8> = (0..fixed).map(|k| if [0, 4, 8, 12].contains(&k) { 1 } else { 2 }).collect();
        assert!(!run(&mut points, &mut quads, fixed, &usual, 1.0, LOOKED));
        // Turn the edge between interior points (1,1) and (2,1) of the grid: two 3s and two 5s appear...
        let (a, b) = (fixed as u32, fixed as u32 + 1);
        let g = graph(&quads, points.len());
        let (i, j) = (quads.iter().position(|q| position(q, a).is_some_and(|k| q[(k + 1) % 4] == b)).unwrap(), quads.iter().position(|q| position(q, b).is_some_and(|k| q[(k + 1) % 4] == a)).unwrap());
        let step = rotations(&quads, &g, i, j, a, b).remove(0);
        quads = step.quads;
        let before = graph(&quads, points.len());
        assert!((fixed..points.len()).any(|v| before.faces[v] != 4));
        // ...and the cleanup finds the way back (some way: no irregular interior point left, border usual again).
        run(&mut points, &mut quads, fixed, &usual, 1.0, LOOKED);
        let after = graph(&quads, points.len());
        let frame = Frame { fixed, usual: &usual };
        assert_eq!((0..points.len()).filter(|&v| frame.irregular(&after, v)).count(), 0);
    }
}
