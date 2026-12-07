//! The fill objective (lessons §3-6): the game's squareness is what scores, but people also keep the quad sizes smooth, the
//! irregular points few and out of knots. `penalty` is what that takes off a fill's score, in game points, so that every
//! place that ranks fills (the searched filler's candidates, the templates of `Quads::four_best`) and the cleanup
//! (`clean`) judge by the same measure: squareness less, per irregular point, a charge that grows with a knot of three
//! within two edges and with a like pair side by side; less for the p90 of the size ratio of quads that share an edge
//! beyond 1.15 and for max/min size beyond 1.5; less again for irregular points beyond the class budget.

use super::*;

/// `GEODE_OBJ=0` (read once, for measuring) leaves the ranking to squareness alone.
pub(in crate::quadfield) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_OBJ").map_or(true, |v| v != "0"))
}

/// What one irregular point costs, in quads' worth of squareness (about 0.9 game points on a patch of 25 quads).
pub(super) const IRREGULAR: f64 = 0.25;
/// What one more costs for each irregular point in a knot (3 or more within two edges): about 1.5 game points more at 25 quads.
const KNOT: f64 = 0.15;
/// A like pair of interior irregular points side by side.
const PAIR: f64 = 0.10;
/// An interior point of fewer than three quads.
const DOUBLET: f64 = 100.0;

/// The p90 size ratio and max/min size the people's layouts stay under (lessons §4), and the price per unit above (in the
/// mean squareness: the people's slopes were 49 and 17 game points per unit).
const RATIO_P90: f64 = 1.15;
const RATIO_COST: f64 = 0.5;
const SPREAD: f64 = 1.5;
const SPREAD_COST: f64 = 0.17;
/// `GEODE_OBJ_SCALE` (read once, measuring): the irregular, knot and pair charges times this.
fn scale() -> f64 {
    static S: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *S.get_or_init(|| std::env::var("GEODE_OBJ_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.6))
}

/// `GEODE_OBJ_SMOOTH` (read once, measuring): the size-smoothness charges times this.
fn smooth() -> f64 {
    static S: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *S.get_or_init(|| std::env::var("GEODE_OBJ_SMOOTH").ok().and_then(|v| v.parse().ok()).unwrap_or(0.3))
}

/// A quad with a corner outside 30..150 degrees (the harness' `bad`), in quads' worth: a layout that saves an irregular
/// point with squinting quads (small curved patches, where one point weighs most) does not win. `GEODE_OBJ_SQUINT` measuring.
fn squint_cost() -> f64 {
    static S: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *S.get_or_init(|| std::env::var("GEODE_OBJ_SQUINT").ok().and_then(|v| v.parse().ok()).unwrap_or(0.3))
}

fn squints(p: [V3; 4]) -> bool {
    (0..4).any(|k| {
        let a = dot(unit(sub(p[(k + 1) % 4], p[k])), unit(sub(p[(k + 3) % 4], p[k]))).clamp(-1.0, 1.0).acos().to_degrees();
        !(30.0..=150.0).contains(&a)
    })
}

pub(in crate::quadfield) fn squint_count(points: &[V3], quads: &[[u32; 4]]) -> usize {
    quads.iter().filter(|q| squints(q.map(|i| points[i as usize]))).count()
}

/// What an irregular point beyond the class budget costs, in quads' worth.
const OVER_BUDGET: f64 = 0.5;

pub(super) struct Graph {
    /// Quads at each point.
    pub faces: Vec<usize>,
    /// Neighbours of each point, sorted.
    pub next: Vec<Vec<u32>>,
}

pub(super) fn graph(quads: &[[u32; 4]], n: usize) -> Graph {
    let mut faces = vec![0usize; n];
    let mut next: Vec<Vec<u32>> = vec![Vec::new(); n];
    for q in quads {
        for k in 0..4 {
            faces[q[k] as usize] += 1;
            next[q[k] as usize].extend([q[(k + 1) % 4], q[(k + 3) % 4]]);
        }
    }
    next.iter_mut().for_each(|l| {
        l.sort_unstable();
        l.dedup();
    });
    Graph { faces, next }
}

pub(super) struct Frame<'a> {
    pub fixed: usize,
    /// The usual number of quads of each border point.
    pub usual: &'a [u8],
}

impl Frame<'_> {
    pub fn irregular(&self, g: &Graph, v: usize) -> bool {
        g.faces[v] != 0 && if v < self.fixed { g.faces[v] != self.usual[v] as usize } else { g.faces[v] != 4 }
    }

    /// The topology's price (see the module comment); None when a border point lost its last quad.
    pub fn price(&self, g: &Graph, used: &[bool]) -> Option<f64> {
        let n = g.faces.len();
        if (0..self.fixed).any(|v| used[v] && g.faces[v] == 0) {
            return None;
        }
        let irregular: Vec<bool> = (0..n).map(|v| self.irregular(g, v)).collect();
        let mut t = 0.0;
        for v in 0..n {
            if !irregular[v] {
                continue;
            }
            t += IRREGULAR;
            if v >= self.fixed && g.faces[v] < 3 {
                t += DOUBLET;
            }
            // Within two edges.
            let mut seen: Vec<u32> = vec![v as u32];
            let mut ring = vec![v as u32];
            for _ in 0..2 {
                let mut out = Vec::new();
                for &x in &ring {
                    for &y in &g.next[x as usize] {
                        if !seen.contains(&y) {
                            seen.push(y);
                            out.push(y);
                        }
                    }
                }
                ring = out;
            }
            if seen.iter().filter(|&&x| irregular[x as usize]).count() >= 3 {
                t += KNOT;
            }
            if v >= self.fixed {
                t += PAIR * g.next[v].iter().filter(|&&u| u as usize > v && u as usize >= self.fixed && irregular[u as usize] && g.faces[u as usize] == g.faces[v]).count() as f64;
            }
        }
        Some(t)
    }

    /// Graph distance from the border of every irregular interior point, summed: smaller is nearer the border.
    pub fn depth(&self, g: &Graph) -> usize {
        let n = g.faces.len();
        let mut d = vec![usize::MAX; n];
        let mut queue: std::collections::VecDeque<usize> = (0..self.fixed).filter(|&v| g.faces[v] > 0).collect();
        queue.iter().for_each(|&v| d[v] = 0);
        while let Some(x) = queue.pop_front() {
            for &y in &g.next[x] {
                if d[y as usize] == usize::MAX {
                    d[y as usize] = d[x] + 1;
                    queue.push_back(y as usize);
                }
            }
        }
        (self.fixed..n).filter(|&v| self.irregular(g, v) && d[v] != usize::MAX).map(|v| d[v]).sum()
    }
}


/// The usual number of quads at each point of a border of `ring` points, `corners` the indices of its corners: 1 at a
/// convex corner, 3 at a reflex one (seen along `up`; with `convex_only`, as for four sides or fewer, none is reflex), 2 elsewhere.
pub(in crate::quadfield) fn usual_of(ring: &[V3], corners: &[usize], up: V3, convex_only: bool) -> Vec<u8> {
    let n = ring.len();
    (0..n).map(|k| {
        if !corners.contains(&k) {
            return 2;
        }
        let (a, b, c) = (ring[(k + n - 1) % n], ring[k], ring[(k + 1) % n]);
        if convex_only || dot(cross(sub(b, a), sub(c, b)), up) >= 0.0 { 1 } else { 3 }
    }).collect()
}

/// The irregular points a patch of these side counts may have before it costs more: the people's p90 of the total (3 sides
/// 6, 5 sides 8, 6 sides 6, 7 or more 6) and for four sides the line of the side imbalance D, 1.4 + 0.56 D + 1.5 (§2, §6).
pub(in crate::quadfield) fn budget(sides: &[usize]) -> f64 {
    match sides.len() {
        3 => 6.0,
        4 => 2.9 + 0.56 * (sides[0].abs_diff(sides[2]) + sides[1].abs_diff(sides[3])) as f64,
        5 => 8.0,
        _ => 6.0,
    }
}

fn size_of(p: [V3; 4]) -> f64 {
    (0.5 * (len(cross(sub(p[1], p[0]), sub(p[2], p[0]))) + len(cross(sub(p[2], p[0]), sub(p[3], p[0]))))).sqrt()
}

/// The penalty, in game points, of a fill (`points` with the first `fixed` the border, `usual` its usual valences) with
/// `budget` irregular points allowed.
pub(in crate::quadfield) fn penalty(points: &[V3], quads: &[[u32; 4]], fixed: usize, usual: &[u8], budget: f64) -> f64 {
    if quads.is_empty() {
        return 0.0;
    }
    let g = graph(quads, points.len());
    let mut used = vec![false; points.len()];
    quads.iter().flatten().for_each(|&v| used[v as usize] = true);
    let frame = Frame { fixed, usual };
    let t = frame.price(&g, &used).unwrap_or(1e3);
    let irregular = (0..points.len()).filter(|&v| frame.irregular(&g, v)).count() as f64;
    let sizes: Vec<f64> = quads.iter().map(|q| size_of(q.map(|i| points[i as usize]))).collect();
    let mut shared: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
    for (i, q) in quads.iter().enumerate() {
        for k in 0..4 {
            let (a, b) = (q[k], q[(k + 1) % 4]);
            shared.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    let mut ratios: Vec<f64> = shared.values().filter(|v| v.len() == 2).map(|v| sizes[v[0]].max(sizes[v[1]]) / sizes[v[0]].min(sizes[v[1]]).max(1e-300)).collect();
    ratios.sort_by(f64::total_cmp);
    let p90 = if ratios.is_empty() { 1.0 } else { ratios[((ratios.len() - 1) as f64 * 0.9).round() as usize] };
    let spread = sizes.iter().copied().fold(0.0, f64::max) / sizes.iter().copied().fold(f64::MAX, f64::min).max(1e-300);
    let n = quads.len() as f64;
    let squint = squint_count(points, quads) as f64;
    100.0 * ((t * scale() + squint_cost() * squint + OVER_BUDGET * (irregular - budget).max(0.0)) / n + smooth() * (RATIO_COST * (p90 - RATIO_P90).max(0.0) + SPREAD_COST * (spread - SPREAD).max(0.0)))
}
