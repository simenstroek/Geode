//! Fills a patch layout with quads. Neighbouring patches share their border points, so the result is conforming.
//! Four sides become one grid; three, five and six sides are split from the middle into one grid per corner. Unequal
//! opposite sides get rows where three segments become one; whatever is left is one grid with corners moved along the
//! border; more than six sides are cut in two first. So every disk with an even number of border segments is filled.

use super::{V3, add, cross, dot, len, mul, sub, unit};
use rayon::prelude::*;

mod relax;
pub mod alone;
mod canon;
pub(super) mod tile;

/// Inside angles (degrees, reach two points) over which a corner of a three-sided patch counts as flat (`recornered`).
const FLAT_CORNER: f64 = 150.0;
/// Inside angles under which a side point counts as a sharp turn (`recornered`).
const SHARP_SIDE: f64 = 75.0;

/// `GEODE_RECORNER=1` (read once) turns `recornered` on (off by default: on the outfit it gives the crescents rows along them but
/// folds a few rounder patches).
fn recorner_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_RECORNER").is_ok_and(|v| v != "0"))
}

/// `GEODE_TILE_CURVED=1` (read once): curved three- and four-sided patches go to the searched filler too (it refuses those that
/// wrap round the surface: they then go the usual way).
fn tile_curved() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_TILE_CURVED").map_or(true, |v| v != "0"))
}

/// `GEODE_UNTANGLE=1` (read once): a fill that crosses itself is refused and the patch cut (off: on Boat01 0.1 the cut fills
/// were worse, bad 16.2 -> 19.4%, crossing 115 -> 147).
fn untangle_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_UNTANGLE").is_ok_and(|v| v != "0"))
}

fn curved_facing() -> f64 {
    static ON: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_CURVED_FACING").map_or(0.0, |v| v.parse().unwrap()))
}

/// Curved patches with more border points than this and a border more than that many spacings out of its plane go the usual way.
const BIG_BENT: (usize, f64) = (40, 2.0);

fn curved_bent() -> f64 {
    static ON: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_CURVED_BENT").map_or(f64::INFINITY, |v| v.parse().unwrap()))
}

/// A patch: its sides in order round it, each a run of border arcs (index, walked backwards).
pub type Patch = Vec<Vec<(usize, bool)>>;

/// For 3, 5 or 6 sides of `s` segments each, the segments on the line from each side's split point to the middle: side
/// `i` is `x[i - 1]` segments then `x[i + 1]`.
fn spokes(s: &[i64]) -> Vec<i64> {
    let n = s.len();
    let mut x = vec![0; n];
    if n == 6 {
        for o in 0..2 {
            let [a, b, c] = [s[o], s[o + 2], s[o + 4]];
            x[(o + 1) % 6] = (a + b - c) / 2;
            x[(o + 3) % 6] = (b + c - a) / 2;
            x[(o + 5) % 6] = (c + a - b) / 2;
        }
    } else {
        // s[2k + 1] = x[2k] + x[2k + 2]: round the odd cycle, then back to the start.
        let first: i64 = (0..n).map(|k| if k % 2 == 0 { 1 } else { -1 } * s[(2 * k + 1) % n]).sum::<i64>() / 2;
        x[0] = first;
        for k in 0..n - 1 {
            x[(2 * k + 2) % n] = s[(2 * k + 1) % n] - x[2 * k % n];
        }
    }
    x
}

/// How far the side counts are from fillable; 0 when they are.
fn penalty(s: &[i64]) -> f64 {
    match s.len() {
        4 => ((s[0] - s[2]).abs() + (s[1] - s[3]).abs()) as f64 / 2.0,
        3 | 5 | 6 => spokes(s).iter().map(|&x| (1 - x).max(0)).sum::<i64>() as f64,
        _ => 0.0,
    }
}

/// Whether four sides of `s` segments are filled as a grid whose surplus lines end in triangles: unequal opposite sides,
/// each pair differing by at most the share `tris` of the shorter one, and height enough. `tris` 0: never.
fn takes_triangles(s: [usize; 4], tris: f64) -> bool {
    let fits = |a: usize, b: usize| a.abs_diff(b) as f64 <= tris * a.min(b) as f64;
    tris > 0.0 && (s[0] != s[2] || s[1] != s[3]) && fits(s[0], s[2]) && fits(s[1], s[3]) && s.iter().sum::<usize>() % 2 == 0
        && transitions(s, true).is_some()
}

/// Whether `Quads::patch` fills four sides of `s` segments as a grid, with transition rows or triangles where opposite
/// sides differ, rather than by moving the corners.
fn fills_four(s: [usize; 4], tris: f64) -> bool {
    takes_triangles(s, tris) || transitions(s, false).is_some()
}

/// The weight of one violated constraint (a side of odd count, four sides no grid fills, a missing spoke) against
/// spacing costs, which are a fraction of a unit per segment.
const CONSTRAINT: f64 = 30.0;
/// Opposite sides of a four-sided patch whose lengths differ by at most this share of the shorter are nudged to equal
/// counts; others follow their own lengths, and the fill takes up the difference with transition rows.
const NEAR_EQUAL: f64 = 0.15;
/// The nudge per two segments of difference between such near-equal opposite sides.
const NUDGE: f64 = 1.0;
/// The weight of a patch's cells being long where they should be wide, per side segment.
const ASPECT: f64 = 0.05;

/// What a patch's side counts `s` (of sides `lengths` long, in wanted segments) cost: the constraints broken (odd sides,
/// four sides no grid fills, too few spokes); the nudge towards equal counts on near-equal opposite sides of four; and,
/// for four sides, the cells being wider than high or the other way.
fn patch_cost(s: &[i64], lengths: &[f64], tris: f64) -> (f64, f64, f64) {
    let odd = s.iter().filter(|c| *c % 2 != 0).count() as f64;
    if s.len() != 4 {
        return (CONSTRAINT * (odd + penalty(s)), 0.0, 0.0);
    }
    let four = [0, 1, 2, 3].map(|k| s[k].max(0) as usize);
    let unfillable = !fills_four(four, tris) as usize as f64;
    let nudge: f64 = (0..2).filter(|&k| {
        let (a, b) = (lengths[k], lengths[k + 2]);
        a.max(b) <= (1.0 + NEAR_EQUAL) * a.min(b)
    }).map(|k| NUDGE * (s[k] - s[k + 2]).abs() as f64 / 2.0).sum();
    let aspect = if s.iter().all(|&c| c > 0) {
        let wide = (lengths[0] + lengths[2]) / (s[0] + s[2]) as f64;
        let high = (lengths[1] + lengths[3]) / (s[1] + s[3]) as f64;
        ASPECT * (s[0] + s[1]) as f64 * (wide / high).ln().powi(2)
    } else {
        0.0
    };
    (CONSTRAINT * (odd + unfillable), nudge, aspect)
}

/// The cost of `n` segments on an arc of `length` wanted segments: the squared log of the spacing against the wanted
/// one, per segment, so that too wide and too narrow cost the same.
fn spacing_cost(n: i64, length: f64) -> f64 {
    n as f64 * (n as f64 / length.max(0.05)).ln().powi(2)
}

/// The integer problem of the arc counts: one variable per arc, so each arc can follow its own length.
struct Counts<'a> {
    target: &'a [f64],
    patches: &'a [Patch],
    tris: f64,
    /// Patches filled whole by `tile`: their counts need not split from the middle.
    whole: &'a [bool],
    /// The variable of each arc.
    slot: Vec<usize>,
    members: Vec<Vec<usize>>,
    /// A variable that is a whole side somewhere must be even: it counts in steps of two.
    step: Vec<i64>,
    /// The patches using each variable, and the variables of each patch.
    of: Vec<Vec<usize>>,
    groups: Vec<Vec<usize>>,
}

impl<'a> Counts<'a> {
    fn new(target: &'a [f64], patches: &'a [Patch], tris: f64, whole: &'a [bool]) -> Self {
        let count = target.len();
        let mut single = vec![false; count];
        for side in patches.iter().flatten() {
            if let [(a, _)] = side.as_slice() {
                single[*a] = true;
            }
        }
        let slot: Vec<usize> = (0..count).collect();
        let members: Vec<Vec<usize>> = (0..count).map(|a| vec![a]).collect();
        let step: Vec<i64> = members.iter().map(|m| if m.iter().any(|&a| single[a]) { 2 } else { 1 }).collect();
        let mut of = vec![Vec::new(); members.len()];
        let mut groups = Vec::new();
        for (p, patch) in patches.iter().enumerate() {
            let mut list: Vec<usize> = patch.iter().flatten().map(|&(a, _)| slot[a]).collect();
            list.sort_unstable();
            list.dedup();
            for &g in &list {
                of[g].push(p);
            }
            groups.push(list);
        }
        Counts { target, patches, tris, whole, slot, members, step, of, groups }
    }

    fn own(&self, g: usize, n: i64) -> f64 {
        self.members[g].iter().map(|&a| spacing_cost(n, self.target[a])).sum()
    }

    /// What a patch costs: the constraints it breaks, the nudge towards equal near-equal opposite sides, and the shape
    /// of its cells.
    fn costs(&self, n: &[i64], p: usize) -> (f64, f64, f64) {
        let sides: Vec<i64> = self.patches[p].iter().map(|side| side.iter().map(|&(a, _)| n[self.slot[a]]).sum()).collect();
        let lengths: Vec<f64> = self.patches[p].iter().map(|side| side.iter().map(|&(a, _)| self.target[a]).sum()).collect();
        let (broken, nudge, aspect) = patch_cost(&sides, &lengths, self.tris);
        if self.whole.get(p).copied().unwrap_or(false) && (sides.len() == 5 || sides.len() == 6) {
            // Only the odd sides count: `tile` fills any even total.
            return (CONSTRAINT * sides.iter().filter(|c| *c % 2 != 0).count() as f64, nudge, aspect);
        }
        (broken, nudge, aspect)
    }

    /// Whether patch `p` breaks a constraint or has near-equal opposite sides apart: what `repair` and the kicks work on.
    fn broken(&self, n: &[i64], p: usize) -> bool {
        let (broken, nudge, _) = self.costs(n, p);
        broken + nudge > 1e-9
    }

    /// The cost of the variables `groups` and the patches `list`.
    fn energy(&self, n: &[i64], groups: &[usize], list: &[usize]) -> f64 {
        groups.iter().map(|&g| self.own(g, n[g])).sum::<f64>() + list.iter().map(|&p| { let c = self.costs(n, p); c.0 + c.1 + c.2 }).sum::<f64>()
    }

    /// Applies steps (variable, change in steps of its size), logging the old values, and returns the change in cost.
    fn apply(&self, n: &mut [i64], moves: &[(usize, i64)], log: &mut Vec<(usize, i64)>) -> f64 {
        let mut groups: Vec<usize> = moves.iter().map(|m| m.0).collect();
        groups.sort_unstable();
        groups.dedup();
        let mut list: Vec<usize> = groups.iter().flat_map(|&g| self.of[g].iter().copied()).collect();
        list.sort_unstable();
        list.dedup();
        let before = self.energy(n, &groups, &list);
        for &(g, d) in moves {
            log.push((g, n[g]));
            n[g] += d * self.step[g];
        }
        self.energy(n, &groups, &list) - before
    }

    fn allowed(&self, n: &[i64], g: usize, d: i64) -> bool {
        n[g] + d * self.step[g] >= self.step[g]
    }

    /// Whether the segments round patch `p` add up to an odd number, which no fill can close.
    fn odd_total(&self, n: &[i64], p: usize) -> bool {
        self.patches[p].iter().flatten().map(|&(a, _)| n[self.slot[a]]).sum::<i64>() % 2 != 0
    }

    /// The patches whose total a change of one segment in variable `g` turns from even to odd or back.
    fn flips(&self, g: usize) -> Vec<usize> {
        self.of[g].iter().copied().filter(|&p| self.patches[p].iter().flatten().filter(|&&(a, _)| self.slot[a] == g).count() % 2 == 1).collect()
    }

    /// Every patch with an odd total (what is left after `repair`) is paired with another along the shortest chain of
    /// variables that each change by one segment: a patch is filled whenever its total is even, however its sides
    /// divide it. The variable that costs least to change by one goes first; whole sides (steps of two) cost more.
    fn even_totals(&self, n: &mut [i64]) {
        for _ in 0..self.patches.len() {
            let Some(start) = (0..self.patches.len()).find(|&p| self.odd_total(n, p)) else { return };
            // Shortest chain to another odd patch: (cost, patch) with where each came from.
            let mut best: std::collections::HashMap<usize, (f64, Option<(usize, usize)>)> = std::collections::HashMap::new();
            best.insert(start, (0.0, None));
            let mut queue = std::collections::BinaryHeap::from([std::cmp::Reverse((0u64, start))]);
            let mut goal = None;
            while let Some(std::cmp::Reverse((d, x))) = queue.pop() {
                if f64::from_bits(d) > best[&x].0 {
                    continue;
                }
                if x != start && self.odd_total(n, x) {
                    goal = Some(x);
                    break;
                }
                for &g in &self.groups[x] {
                    let cost = if self.step[g] == 1 { 1.0 } else { 3.0 };
                    let flips = self.flips(g);
                    if !flips.contains(&x) {
                        continue;
                    }
                    for y in flips.into_iter().filter(|&y| y != x) {
                        let there = best[&x].0 + cost;
                        if best.get(&y).is_none_or(|old| there < old.0) {
                            best.insert(y, (there, Some((x, g))));
                            queue.push(std::cmp::Reverse((there.to_bits(), y)));
                        }
                    }
                }
            }
            let Some(mut at) = goal else { return };
            while let Some((from, g)) = best[&at].1 {
                let up = n[g] + 1;
                let down = n[g] - 1;
                n[g] = if down >= 1 && self.own(g, down) <= self.own(g, up) { down } else { up };
                at = from;
            }
        }
    }

    /// Steps of one variable, or two sharing a patch, that lower the cost, taken from the patches in `queue` (and those
    /// of what they move) while a broken one has one. Variables in `frozen` stay. Returns the change in cost.
    fn repair(&self, n: &mut [i64], mut queue: Vec<usize>, frozen: &[usize], log: &mut Vec<(usize, i64)>) -> f64 {
        let mut total = 0.0;
        let mut budget = 20 * queue.len() + 2000;
        while let Some(p) = queue.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            if !self.broken(n, p) {
                continue;
            }
            let groups: Vec<usize> = self.groups[p].iter().copied().filter(|g| !frozen.contains(g)).collect();
            let mut best: Option<(f64, Vec<(usize, i64)>)> = None;
            let mut consider = |n: &mut [i64], moves: Vec<(usize, i64)>, best: &mut Option<(f64, Vec<(usize, i64)>)>| {
                if moves.iter().any(|&(g, d)| !self.allowed(n, g, d)) {
                    return;
                }
                let delta = self.apply(n, &moves, &mut Vec::new());
                for &(g, d) in &moves {
                    n[g] -= d * self.step[g];
                }
                if delta < -1e-9 && best.as_ref().is_none_or(|b| delta < b.0) {
                    *best = Some((delta, moves));
                }
            };
            for (i, &g) in groups.iter().enumerate() {
                for dg in [-1, 1] {
                    consider(n, vec![(g, dg)], &mut best);
                    for &h in &groups[i + 1..] {
                        for dh in [-1, 1] {
                            consider(n, vec![(g, dg), (h, dh)], &mut best);
                        }
                    }
                }
            }
            if let Some((delta, moves)) = best {
                self.apply(n, &moves, log);
                total += delta;
                for &(g, _) in &moves {
                    queue.extend(self.of[g].iter().copied());
                }
            }
        }
        total
    }
}

/// The segment count of each arc, `target` being its length in wanted segments: every side has an even count, four sides
/// fill as a grid (with transition rows where opposite sides differ), three, five and six have spokes, and the spacing
/// strays least from the wanted one. Opposite sides of four whose lengths are within `NEAR_EQUAL` are nudged equal, and
/// the cells of four sides stay about as wide as high.
/// Each variable starts at its best count. What the sums over several arcs break is repaired by steps that lower the cost,
/// of one variable or two sharing a patch; where none helps, a kick of one or two variables of the broken patch followed by
/// the same repairs is kept when it lowers the total. Nothing is random, so equal input gives equal counts.
fn solve(target: &[f64], patches: &[Patch], tris: f64, whole: &[bool]) -> Vec<i64> {
    let problem = Counts::new(target, patches, tris, whole);
    let mut n: Vec<i64> = (0..problem.members.len()).map(|g| {
        let step = problem.step[g];
        let mean = problem.members[g].iter().map(|&a| target[a]).sum::<f64>() / problem.members[g].len() as f64;
        let low = ((mean / step as f64).floor() as i64 - 1).max(1) * step;
        (0..4).map(|k| low + k * step).min_by(|&x, &y| problem.own(g, x).total_cmp(&problem.own(g, y)).then(x.cmp(&y))).unwrap()
    }).collect();
    let everything: Vec<usize> = (0..patches.len()).collect();
    problem.repair(&mut n, everything.clone(), &[], &mut Vec::new());
    for _ in 0..3 {
        let mut better = false;
        for &p in &everything {
            if crate::sdf_quads::stop() {
                break;
            }
            if !problem.broken(&n, p) {
                continue;
            }
            // Kicks: one variable of the patch either way, then two together.
            let groups = &problem.groups[p];
            let mut kicks: Vec<Vec<(usize, i64)>> = Vec::new();
            for (i, &g) in groups.iter().enumerate() {
                for dg in [-1, 1] {
                    kicks.push(vec![(g, dg)]);
                    for &h in &groups[i + 1..] {
                        for dh in [-1, 1] {
                            kicks.push(vec![(g, dg), (h, dh)]);
                        }
                    }
                }
            }
            kicks.sort_by_key(Vec::len);
            for kick in kicks {
                if kick.iter().any(|&(g, d)| !problem.allowed(&n, g, d)) {
                    continue;
                }
                let mut log = Vec::new();
                let frozen: Vec<usize> = kick.iter().map(|k| k.0).collect();
                let mut delta = problem.apply(&mut n, &kick, &mut log);
                let queue: Vec<usize> = frozen.iter().flat_map(|&g| problem.of[g].iter().copied()).collect();
                delta += problem.repair(&mut n, queue, &frozen, &mut log);
                if delta < -1e-9 {
                    better = true;
                    break;
                }
                for &(g, old) in log.iter().rev() {
                    n[g] = old;
                }
            }
        }
        if !better {
            break;
        }
    }
    if !super::stage_off("even") {
        problem.even_totals(&mut n);
    }
    if std::env::var_os("GEODE_DBG_PATCH").is_some() {
        for p in 0..patches.len() {
            if problem.costs(&n, p).0 < 1e-9 {
                continue;
            }
            eprintln!("BROKEN patch {p}:");
            for &g in &problem.groups[p] {
                let lens: Vec<String> = problem.members[g].iter().map(|&a| format!("{}:{:.2}", a, target[a])).collect();
                eprintln!("  group {g} n={} step={} members {lens:?}", n[g], problem.step[g]);
                for &q in &problem.of[g] {
                    let sides: Vec<String> = problem.patches[q].iter().map(|side| side.iter().map(|&(a, _)| format!("{}", n[problem.slot[a]])).collect::<Vec<_>>().join("+")).collect();
                    eprintln!("     patch {q} sides {sides:?} arcs {:?}", problem.patches[q].iter().map(|s| s.iter().map(|x| x.0).collect::<Vec<_>>()).collect::<Vec<_>>());
                }
            }
        }
        for a in 0..target.len() {
            let g = problem.slot[a];
            let ratio = target[a] / n[g] as f64;
            if !problem.of[g].is_empty() && !(0.65..=1.5).contains(&ratio) {
                eprintln!("COARSE arc {a} length {:.2} count {} ratio {ratio:.2} group {g} step {} patches {:?}", target[a], n[g], problem.step[g], problem.of[g].iter().map(|&p| (p, problem.patches[p].len())).collect::<Vec<_>>());
            }
        }
    }
    (0..target.len()).map(|a| if problem.of[problem.slot[a]].is_empty() { 2 } else { n[problem.slot[a]] }).collect()
}

/// The segment counts of the rows that take `a` segments down to `c`, a row at most to a third and by an even number.
fn narrowing(mut a: usize, c: usize) -> Vec<usize> {
    let mut rows = Vec::new();
    while a > c {
        let mut next = a.div_ceil(3);
        next += (a - next) % 2;
        a = next.max(c);
        rows.push(a);
    }
    rows
}

/// A three- or four-sided patch with a corner sharper than this (radians) gets a wedge (`Quads::wedged`).
const SHARP: f64 = 0.70;
/// The sharpest corner `Quads::repair` may wedge.
const WIDE_SHARP: f64 = 1.2;
/// Wedges one inside the other.
const MOST_WEDGES: usize = 2;

/// Whether sides of these counts are filled by a grid with transition rows, or from the middle.
fn fillable(counts: &[usize]) -> bool {
    match counts.len() {
        4 => transitions([counts[0], counts[1], counts[2], counts[3]], false).is_some(),
        3 | 5 | 6 => counts.iter().all(|c| c % 2 == 0) && penalty(&counts.iter().map(|&c| c as i64).collect::<Vec<i64>>()) == 0.0,
        _ => false,
    }
}

/// The segment counts of the rungs of a wedge, from the base (`base` segments) towards the tip, `legs` segments away: each
/// follows the width the wedge has there, at most three segments becoming one from rung to rung, the last rung being 2
/// segments. None when the base is too wide for that.
fn ladder_widths(base: usize, legs: usize) -> Option<Vec<usize>> {
    if legs < 2 || base < 2 || base % 2 != 0 {
        return None;
    }
    let most = |r: usize| 2 * 3usize.saturating_pow((legs - 1 - r) as u32);
    if base > most(0) {
        return None;
    }
    let mut widths = vec![base];
    for r in 1..legs {
        let before = widths[r - 1];
        let wanted = 2 * (base as f64 * (legs - r) as f64 / legs as f64 / 2.0).round() as usize;
        let least = before.div_ceil(3);
        let least = least + least % 2;
        widths.push(wanted.max(least).max(2).min(before).min(most(r)));
    }
    Some(widths)
}

/// How to fill four sides of `s` segments (opposite sides differing by even numbers) with transition rows: the quarter
/// turns that bring the longer of an unequal pair to the bottom, and the rows there. None when there is too little
/// height for them.
/// With `triangles` one row takes up the whole difference of a pair.
fn transitions(s: [usize; 4], triangles: bool) -> Option<(usize, Vec<usize>)> {
    if s[0] == s[2] && s[1] == s[3] {
        return Some((0, Vec::new()));
    }
    (0..4).find_map(|turns| {
        let [a, b, c, d] = [0, 1, 2, 3].map(|k| s[(k + turns) % 4]);
        if a <= c || (a - c) % 2 != 0 {
            return None;
        }
        let rows = if triangles { vec![c] } else { narrowing(a, c) };
        let k = rows.len();
        let fits = if b == d { k <= b } else { k < b.min(d) && transitions([c, b - k, c, d - k], triangles).is_some() };
        fits.then_some((turns, rows))
    })
}

/// `GEODE_OLD_TEMPLATES=1` (read once, for measuring): four sides whose opposite counts differ take the first plan of
/// `transitions` as before, not the best of `Quads::four_best`.
fn old_templates() -> bool {
    static OLD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OLD.get_or_init(|| std::env::var("GEODE_OLD_TEMPLATES").is_ok_and(|v| v == "1"))
}

/// `GEODE_FILL_SERIAL=1` (read once, for measuring): patches are filled one after the other, in place.
fn serial_fill() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_FILL_SERIAL").is_ok_and(|v| v == "1"))
}

/// A patch filled on its own (see `fill`): its border's global ids, its points (the border's first, as numbered locally), quads, triangles.
struct Alone {
    border: Vec<u32>,
    positions: Vec<V3>,
    quads: Vec<[u32; 4]>,
    triangles: Vec<[u32; 3]>,
    tiled: Vec<tile::Report>,
    way: Option<usize>,
    took: f64,
}

/// `GEODE_TILE_FOUR=0` (read once, for measuring): the searched filler leaves flat four-sided patches to the templates.
fn tile_four() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_TILE_FOUR").map_or(true, |v| v != "0"))
}

/// `GEODE_TILE_THREE=0` (read once, for measuring): the searched filler leaves flat three-sided patches to the templates.
fn tile_three() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_TILE_THREE").map_or(true, |v| v != "0"))
}

/// What moving the corners costs in `Quads::four_best`, in mean squareness: its grid looks square before smoothing,
/// but puts irregular points on the border and bends quads round the real corners. `GEODE_MOVED_PENALTY` (measuring).
fn moved_penalty() -> f64 {
    static PENALTY: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *PENALTY.get_or_init(|| std::env::var("GEODE_MOVED_PENALTY").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0))
}

/// Curved strips fewer rows high than this, and at least `LONG_STRIP` long, take no `Rows::Spread` (`Quads::four_best`).
const THIN_STRIP: usize = 4;
const LONG_STRIP: usize = 10;

/// `GEODE_THIN_RULE` (measuring), where curved patches take no `Rows::Spread`: 0 nowhere, 1 rows across a strip under
/// `THIN_STRIP` rows high, 3 everywhere, 4 (the default) in long thin curved strips (a pair of sides under
/// `THIN_STRIP` segments, the other `LONG_STRIP` or more), whose layout tends to fold already: more rows there meant
/// more folded quads on TopoTest04, while short ones (TopoTest01's) come out squarer with them.
fn thin_rule() -> u8 {
    static RULE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *RULE.get_or_init(|| std::env::var("GEODE_THIN_RULE").ok().and_then(|v| v.parse().ok()).unwrap_or(4))
}

/// Settle rounds before `Quads::four_best` judges a template (`GEODE_SETTLE_ROUNDS`, measuring; 0 judges as built).
fn settle_rounds() -> usize {
    static ROUNDS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *ROUNDS.get_or_init(|| std::env::var("GEODE_SETTLE_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// Weight of the number of folded quads in `Quads::settled_score` (`GEODE_FOLDED_WEIGHT`, measuring).
fn folded_weight() -> f64 {
    static WEIGHT: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *WEIGHT.get_or_init(|| std::env::var("GEODE_FOLDED_WEIGHT").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0))
}

/// How the transition rows of four sides are laid: as few as fit next to the longer side (`Stacked`, the plan of
/// `transitions`), or spread over the height there is, each row's count following a straight line from the longer
/// side to the shorter (`Spread`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rows {
    Stacked,
    Spread,
}

/// The counts of `height` rows that take `a` segments down to `c` along a straight line, each row at most a third of
/// the one below and by an even number; rows past the first that reaches `c` are left out. None when the line does
/// not reach `c` in that height.
fn spread_rows(a: usize, c: usize, height: usize) -> Option<Vec<usize>> {
    let mut rows = Vec::new();
    let mut before = a;
    for j in 1..=height {
        let line = c as f64 + (a - c) as f64 * (height - j) as f64 / height as f64;
        let wanted = c + 2 * ((line - c as f64) / 2.0).round() as usize;
        let least = before.div_ceil(3);
        let least = least + (before - least) % 2;
        let width = wanted.max(least).max(c).min(before);
        rows.push(width);
        before = width;
        if width == c {
            return Some(rows);
        }
    }
    None
}

/// Like `transitions` (without triangles), with the rows laid as `style` says and, when `turn` is given, the first
/// pair taken up the one that quarter turn brings to the bottom. Some exactly when `transitions` is, for `turn` None.
fn plan(s: [usize; 4], style: Rows, turn: Option<usize>) -> Option<(usize, Vec<usize>)> {
    if s[0] == s[2] && s[1] == s[3] {
        return Some((0, Vec::new()));
    }
    let Some(turn) = turn else {
        let (turns, stacked) = transitions(s, false)?;
        return Some(plan(s, style, Some(turns)).unwrap_or((turns, stacked)));
    };
    let [a, b, c, d] = [0, 1, 2, 3].map(|k| s[(k + turn) % 4]);
    if a <= c || (a - c) % 2 != 0 {
        return None;
    }
    let stacked = narrowing(a, c);
    let rest = |k: usize| transitions([c, b - k, c, d - k], false).is_some();
    let fits = |k: usize| if b == d { k <= b } else { k < b.min(d) && rest(k) };
    if !fits(stacked.len()) {
        return None;
    }
    if style == Rows::Stacked {
        return Some((turn, stacked));
    }
    // As many rows as fit, the rows below a pair that differs too: what is left is filled with what that leaves.
    let most = if b == d { b } else { (stacked.len()..b.min(d)).rev().find(|&k| rest(k)).unwrap_or(stacked.len()) };
    let rows = (stacked.len()..=most).rev().find_map(|k| spread_rows(a, c, k).filter(|r| fits(r.len()))).unwrap_or(stacked);
    Some((turn, rows))
}

fn reversed(ids: &[u32]) -> Vec<u32> {
    ids.iter().rev().copied().collect()
}

/// The point a share `t` of the way along the polyline.
fn along(line: &[V3], t: f64) -> V3 {
    let total: f64 = line.windows(2).map(|w| len(sub(w[1], w[0]))).sum();
    let mut left = t * total;
    for w in line.windows(2) {
        let d = len(sub(w[1], w[0]));
        if left <= d && d > 0.0 {
            return add(w[0], mul(sub(w[1], w[0]), left / d));
        }
        left -= d;
    }
    line[line.len() - 1]
}

/// How much worse (in `cost`) a point's quads may get for a move that evens out the spacing.
const SLACK: f64 = 0.02;
/// A move shorter than this share of the way to the neighbours counts as none.
const STILL: f64 = 0.005;
/// The distance from the surface, in quads, a move may always take a quad to.
const OFF: f64 = 0.1;
/// What a face passing through another costs, as `cost` counts.
const CROSSING: f64 = 100.0;
/// What a fold between neighbouring faces costs, as `cost` counts, and the cosine of the angle between normals it starts at.
const FOLDING: f64 = 50.0;
const FOLD_COS: f64 = -0.866;
/// A point whose quads cost more than this each searches for something better.
const POOR: f64 = 0.05;

/// How bad a face is, seen against `normal`: for a quad, what each corner is more than 45 degrees off square (signed, so
/// a turned corner counts as far more), squared. A triangle only counts when a corner gets under 20 degrees: making it
/// equilateral would bend the lines about it.
fn cost(p: &[V3], normal: V3) -> f64 {
    let n = p.len();
    (0..n).map(|k| {
        let [at, next, last] = [k, k + 1, k + n - 1].map(|j| p[j % n]);
        let (a, b) = (sub(next, at), sub(last, at));
        let turn = cross(a, b);
        let angle = len(turn).atan2(dot(a, b));
        let angle = if dot(turn, normal) < 0.0 { -angle } else { angle };
        let off = if n == 4 { (angle - std::f64::consts::FRAC_PI_2).abs() } else { 3.0 * (0.35 - angle).max(0.0) };
        // Only beyond 45 degrees: evening out good quads is left to the averaging, which keeps lines straight.
        8.0 * (off - 0.8).max(0.0).powi(2)
    }).sum()
}

/// Whether the segment from `p` to `q` goes through the inside of triangle `t` (Moller-Trumbore).
fn segment_hits(p: V3, q: V3, t: [V3; 3]) -> bool {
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
}

/// Whether two triangles that share no point pass through each other.
fn triangles_cross(a: [V3; 3], b: [V3; 3]) -> bool {
    (0..3).any(|k| segment_hits(a[k], a[(k + 1) % 3], b)) || (0..3).any(|k| segment_hits(b[k], b[(k + 1) % 3], a))
}

/// Faces by the cell of their middle, to find the ones near a moved face.
struct FaceGrid {
    cell: f64,
    cells: std::collections::HashMap<[i64; 3], Vec<u32>>,
}

impl FaceGrid {
    fn at(&self, p: V3) -> [i64; 3] {
        p.map(|x| (x / self.cell).floor() as i64)
    }

    fn new(positions: &[V3], faces: &[&[u32]], cell: f64) -> Self {
        let mut grid = FaceGrid { cell, cells: std::collections::HashMap::new() };
        for (i, f) in faces.iter().enumerate() {
            let middle = mul(f.iter().fold([0.0; 3], |s, &j| add(s, positions[j as usize])), 1.0 / f.len() as f64);
            grid.cells.entry(grid.at(middle)).or_default().push(i as u32);
        }
        grid
    }

    /// The faces whose middle is within `reach` of the box round `corners`.
    fn near(&self, corners: &[V3], reach: f64) -> Vec<u32> {
        let low = [0, 1, 2].map(|k| corners.iter().map(|p| p[k]).fold(f64::MAX, f64::min) - reach);
        let high = [0, 1, 2].map(|k| corners.iter().map(|p| p[k]).fold(f64::MIN, f64::max) + reach);
        let (a, b) = (self.at(low), self.at(high));
        let mut out = Vec::new();
        for x in a[0]..=b[0] {
            for y in a[1]..=b[1] {
                for z in a[2]..=b[2] {
                    if let Some(list) = self.cells.get(&[x, y, z]) {
                        out.extend_from_slice(list);
                    }
                }
            }
        }
        out
    }
}

/// How many faces of `corners` (one slice of points per face) pass through a face of `faces` that shares no point with
/// them, looking only at the faces `grid` finds near them.
fn crossings(positions: &[V3], faces: &[&[u32]], grid: &FaceGrid, own: &[usize], moved: &dyn Fn(usize) -> ([V3; 4], usize), reach: f64) -> usize {
    let fan = |p: &[V3; 4], n: usize| (1..n - 1).map(|k| [p[0], p[k], p[k + 1]]).collect::<Vec<[V3; 3]>>();
    let mut count = 0;
    for &f in own {
        let (p, n) = moved(f);
        let mine = fan(&p, n);
        let mut others = grid.near(&p[..n], reach);
        others.sort_unstable();
        others.dedup();
        for g in others {
            let g = g as usize;
            if g == f || faces[g].iter().any(|j| faces[f].contains(j)) {
                continue;
            }
            let theirs: Vec<V3> = faces[g].iter().map(|&j| positions[j as usize]).collect();
            let others = (1..theirs.len() - 1).map(|k| [theirs[0], theirs[k], theirs[k + 1]]);
            if others.into_iter().any(|b| mine.iter().any(|&a| triangles_cross(a, b))) {
                count += 1;
            }
        }
    }
    count
}

pub struct Quads<'a> {
    pub positions: Vec<V3>,
    pub quads: Vec<[u32; 4]>,
    /// Where a line of a grid ends; none unless `tris` is above 0.
    pub triangles: Vec<[u32; 3]>,
    /// The largest difference of opposite sides, as a share of the shorter, that ends in triangles.
    tris: f64,
    /// Set while the patch being filled takes triangles.
    ending: bool,
    /// How many wedges deep the patch being filled is: what is left after one is cut off may have a sharp corner too.
    depth: usize,
    /// For each patch, the range of `quads` it made and the way it was filled (None: not filled).
    pub spans: Vec<(usize, usize, Option<usize>)>,
    /// For each point, the patch whose fill made it; `usize::MAX` for the points on borders.
    pub owner: Vec<usize>,
    /// The points along each arc, ends included.
    pub arcs: Vec<Vec<u32>>,
    /// The line each arc was laid along.
    pub lines: Vec<Vec<V3>>,
    redo: Redo,
    project: &'a (dyn Fn(V3) -> V3 + Sync),
    /// The surface normal, for the filler of whole patches (`tile`); None leaves every patch to the usual fills.
    normal: Option<&'a (dyn Fn(V3) -> V3 + Sync)>,
    /// Set for the next call of `patch`: fill the patch whole with `tile` if it has five sides or more.
    whole: bool,
    /// How each patch `tile` filled came out.
    pub tiled: Vec<tile::Report>,
    /// The searched filler's answer for the patch about to be filled, made ahead on another thread (`fill` does that for the
    /// patches of five sides or more): `Some(None)` is "it refused".
    prefetched: Option<Option<tile::Found>>,
}

/// How a patch can be filled other than the usual way.
#[derive(Clone, Copy, Default, PartialEq)]
struct Variant {
    /// No wedge.
    plain: bool,
    /// One grid with its corners moved along the border.
    moved: bool,
    /// Looks for sharp corners under `WIDE_SHARP`, and takes the wedge at the `corner`th sharpest.
    wide: bool,
    corner: usize,
    /// Wedges that fit and are passed over.
    skip: usize,
}

/// What `Quads::repair` needs to fill a patch again.
#[derive(Default)]
struct Redo {
    /// For each patch, its sides as runs of points.
    borders: Vec<Vec<Vec<u32>>>,
    /// For each patch, the arcs of its border.
    arcs: Vec<Vec<usize>>,
    /// The fill the next call of `patch` takes instead of the usual one.
    variant: Option<Variant>,
}

impl Quads<'_> {
    /// Moves every point that is not `pinned` towards its neighbours and back onto the surface, `rounds` times, so that
    /// lines run straight through patch borders; points on the open outline stay.
    ///
    /// With `fix`, as many rounds again repair bad faces at some cost to straightness: a point whose faces are bad
    /// (`cost`, seen against the surface `normal`) tries small steps to its neighbours and away, and no move may make
    /// faces worse, or take a centre or side middle further `off` the surface than `OFF` or than it already was.
    /// Points inside the arcs `rails` move along their arc's line only, in every round.
    pub fn smooth(&mut self, pinned: &[bool], rails: &[usize], rounds: usize, fix: bool, normal: &dyn Fn(V3) -> V3, off: &dyn Fn(V3) -> f64, entering: &dyn Fn(usize)) {
        let n = self.positions.len();
        let mut near = vec![Vec::new(); n];
        let mut around = vec![Vec::new(); n];
        // Ordered: the order of each point's neighbours reaches the last bits of its mean.
        let mut sides = std::collections::BTreeMap::new();
        let mut across: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
        let faces: Vec<&[u32]> = self.quads.iter().map(|q| &q[..]).chain(self.triangles.iter().map(|t| &t[..])).collect();
        for (i, q) in faces.iter().enumerate() {
            for k in 0..q.len() {
                let (a, b) = (q[k], q[(k + 1) % q.len()]);
                *sides.entry((a.min(b), a.max(b))).or_insert(0) += 1;
                across.entry((a.min(b), a.max(b))).or_default().push(i);
                around[a as usize].push(i);
            }
        }
        let mut held = pinned.to_vec();
        for (&(a, b), &count) in &sides {
            near[a as usize].push(b as usize);
            near[b as usize].push(a as usize);
            if count != 2 {
                held[a as usize] = true;
                held[b as usize] = true;
            }
        }
        // For a point inside a rail: its arc and its place in it; and its share of the way along the line.
        let mut rail = vec![None; n];
        let mut share = vec![0.0; n];
        for &a in rails {
            let arc = &self.arcs[a];
            for k in 1..arc.len() - 1 {
                rail[arc[k] as usize] = Some((a, k));
                share[arc[k] as usize] = k as f64 / (arc.len() - 1) as f64;
            }
        }
        // Only points that moved, or have a neighbour that did, are looked at again.
        let mut stirred = vec![true; n];
        let mut facing: Vec<V3> = vec![[0.0; 3]; faces.len()];
        let edge_length = {
            let (sum, count) = sides.keys().fold((0.0, 0usize), |(s, c), &(a, b)| (s + len(sub(self.positions[a as usize], self.positions[b as usize])), c + 1));
            sum / count.max(1) as f64
        };
        let mut grid = FaceGrid { cell: 1.0, cells: std::collections::HashMap::new() };
        for round in 0..rounds * (1 + fix as usize) {
            if crate::sdf_quads::stop() {
                break;
            }
            let free = round < rounds;
            if round == rounds {
                stirred.fill(true);
            }
            let was = std::mem::replace(&mut stirred, vec![false; n]);
            // Only the guarded rounds judge faces, and their normals hardly change from round to round.
            if !free && (round - rounds) % 10 == 0 {
                facing = faces.iter().map(|q| normal(mul(q.iter().fold([0.0; 3], |s, &i| add(s, self.positions[i as usize])), 1.0 / q.len() as f64))).collect();
                grid = FaceGrid::new(&self.positions, &faces, 4.0 * edge_length);
            }
            for i in 0..n {
                let (p, near) = (self.positions[i], &near[i]);
                if near.is_empty() || (held[i] && rail[i].is_none()) || !(was[i] || stirred[i]) {
                    continue;
                }
                // Projection looks only at the triangles of the point's own patch, so that it stays on its own side of a
                // thin wall.
                entering(if rail[i].is_some() { usize::MAX } else { self.owner.get(i).copied().unwrap_or(usize::MAX) });
                let positions = &self.positions;
                // A face's corners with the point at `to`, and how many of the four slots it uses.
                let moved = |f: usize, to: V3| {
                    let mut p = [[0.0; 3]; 4];
                    for (slot, &j) in p.iter_mut().zip(faces[f]) {
                        *slot = if j as usize == i { to } else { positions[j as usize] };
                    }
                    (p, faces[f].len())
                };
                let judge = |to: V3| around[i].iter().map(|&f| {
                    let (p, n) = moved(f, to);
                    cost(&p[..n], facing[f])
                }).sum::<f64>();
                // How far each quad about the point is from the surface when the point is at `to`.
                let height = |f: usize, to: V3| {
                    let (q, n) = moved(f, to);
                    let k = faces[f].iter().position(|&j| j as usize == i).unwrap();
                    let centre = off(mul(q[..n].iter().fold([0.0; 3], |s, &x| add(s, x)), 1.0 / n as f64));
                    [1, n - 1].iter().fold(centre, |w, &d| w.max(off(mul(add(q[k], q[(k + d) % n]), 0.5))))
                };
                // Neighbouring faces whose normals are more than 150 degrees apart, among the edges of the faces about the point.
                let folds = |to: V3| {
                    let normal = |f: usize| {
                        let (q, n) = if around[i].contains(&f) { moved(f, to) } else {
                            let mut q = [[0.0; 3]; 4];
                            for (slot, &j) in q.iter_mut().zip(faces[f]) {
                                *slot = positions[j as usize];
                            }
                            (q, faces[f].len())
                        };
                        unit((0..n).fold([0.0; 3], |s, k| add(s, cross(q[k], q[(k + 1) % n]))))
                    };
                    let mut count = 0;
                    for &f in &around[i] {
                        let face = faces[f];
                        let mine = normal(f);
                        for k in 0..face.len() {
                            let (a, b) = (face[k], face[(k + 1) % face.len()]);
                            if let Some(&g) = across[&(a.min(b), a.max(b))].iter().find(|&&g| g != f) {
                                count += (dot(mine, normal(g)) < FOLD_COS) as usize;
                            }
                        }
                    }
                    count
                };
                // Faces passing through other faces count as much as a badly turned corner.
                let score = |to: V3| if free {
                    judge(to)
                } else {
                    let moved = |f: usize| moved(f, to);
                    judge(to) + CROSSING * crossings(positions, &faces, &grid, &around[i], &moved, 2.0 * edge_length) as f64 + FOLDING * folds(to) as f64
                };
                let near_enough = |to: V3| around[i].iter().all(|&f| {
                    let high = height(f, to);
                    high <= OFF || high <= height(f, p)
                });
                let now = score(p);
                let poor = !free && now > POOR * around[i].len() as f64;
                let reach = near.iter().map(|&j| len(sub(positions[j], p))).sum::<f64>() / near.len() as f64;
                let mut best = (now + SLACK, p);
                if let Some((a, k)) = rail[i] {
                    let (arc, line) = (&self.arcs[a], &self.lines[a]);
                    let at = |k: usize| if k == 0 { 0.0 } else if k + 1 == arc.len() { 1.0 } else { share[arc[k] as usize] };
                    let (low, was, high) = (at(k - 1), share[i], at(k + 1));
                    let gap = high - low;
                    let mut to_share = was;
                    let shares = [was + 0.5 * ((low + high) / 2.0 - was), was - 0.1 * gap, was + 0.1 * gap, was - 0.25 * gap, was + 0.25 * gap, was - 0.4 * gap, was + 0.4 * gap];
                    for (step, t) in shares.into_iter().enumerate() {
                        if step > 0 && !poor {
                            break;
                        }
                        // Never past, or onto, the points either side.
                        let t = t.max(low + 0.2 * gap).min(high - 0.2 * gap);
                        let to = (self.project)(along(line, t));
                        let c = score(to);
                        if len(sub(to, p)) < reach && (free && step == 0 || c < best.0 && near_enough(to)) {
                            (best, to_share) = ((c, to), t);
                        }
                    }
                    share[i] = to_share;
                    if len(sub(best.1, p)) > STILL * reach {
                        stirred[i] = true;
                        near.iter().for_each(|&j| stirred[j] = true);
                    }
                    self.positions[i] = best.1;
                    continue;
                }
                let mean = near.iter().fold([0.0; 3], |s, &j| add(s, mul(positions[j], 1.0 / near.len() as f64)));
                // A projection that ran off to another surface is not taken.
                let attempt = |aim: V3, best: &mut (f64, V3)| {
                    let to = (self.project)(aim);
                    if len(sub(to, p)) < reach {
                        let c = score(to);
                        if free || c < best.0 && near_enough(to) {
                            *best = (c, to);
                        }
                    }
                };
                attempt(add(p, mul(sub(mean, p), 0.5)), &mut best);
                if poor {
                    for &j in near {
                        for step in [0.2, -0.2, 0.5, -0.5, 0.8] {
                            attempt(add(p, mul(sub(positions[j], p), step)), &mut best);
                        }
                    }
                    // Sideways steps in the surface, for a point stuck between faces it passes through.
                    if let Some(&f) = around[i].first() {
                        let n = facing[f];
                        let helper = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                        let u = unit(cross(n, helper));
                        let w = cross(n, u);
                        for angle in 0..8 {
                            let a = angle as f64 * std::f64::consts::FRAC_PI_4;
                            for size in [0.15, 0.4] {
                                attempt(add(p, mul(add(mul(u, a.cos()), mul(w, a.sin())), size * reach)), &mut best);
                            }
                        }
                    }
                    // Where the point would be for a square on its neighbours, on either side of it.
                    for &f in &around[i] {
                        let face = faces[f];
                        let Some(k) = face.iter().position(|&j| j as usize == i).filter(|_| face.len() == 4) else { continue };
                        let [v0, v2, v3] = [3, 1, 2].map(|d| positions[face[(k + d) % 4] as usize]);
                        let n = facing[f];
                        attempt(add(v2, cross(n, sub(v3, v2))), &mut best);
                        attempt(add(v0, cross(n, sub(v0, v3))), &mut best);
                        attempt(add(v0, sub(v2, v3)), &mut best);
                    }
                }
                if len(sub(best.1, p)) > STILL * reach {
                    stirred[i] = true;
                    near.iter().for_each(|&j| stirred[j] = true);
                }
                self.positions[i] = best.1;
            }
        }
    }

    fn point(&mut self, p: V3) -> u32 {
        self.positions.push(p);
        self.positions.len() as u32 - 1
    }

    /// A Coons grid between four runs of points: `bottom` and `top` run the same way, `left` and `right` from bottom to top.
    fn grid(&mut self, bottom: &[u32], right: &[u32], top: &[u32], left: &[u32]) {
        let (n, m) = (bottom.len() - 1, left.len() - 1);
        let mut ids = vec![vec![0; m + 1]; n + 1];
        for i in 0..=n {
            for j in 0..=m {
                ids[i][j] = if j == 0 {
                    bottom[i]
                } else if j == m {
                    top[i]
                } else if i == 0 {
                    left[j]
                } else if i == n {
                    right[j]
                } else {
                    let (u, w) = (i as f64 / n as f64, j as f64 / m as f64);
                    let at = |id: u32| self.positions[id as usize];
                    let edges = [(bottom[i], 1.0 - w), (top[i], w), (left[j], 1.0 - u), (right[j], u)];
                    let corners = [(bottom[0], (1.0 - u) * (1.0 - w)), (bottom[n], u * (1.0 - w)), (top[0], (1.0 - u) * w), (top[n], u * w)];
                    let p = edges.iter().fold([0.0; 3], |s, &(id, k)| add(s, mul(at(id), k)));
                    let p = corners.iter().fold(p, |s, &(id, k)| sub(s, mul(at(id), k)));
                    self.point((self.project)(p))
                };
            }
        }
        for i in 0..n {
            for j in 0..m {
                self.quads.push([ids[i][j], ids[i + 1][j], ids[i + 1][j + 1], ids[i][j + 1]]);
            }
        }
    }

    fn mean(&mut self, points: &[(u32, f64)]) -> u32 {
        let p = points.iter().fold([0.0; 3], |s, &(id, k)| add(s, mul(self.positions[id as usize], k)));
        self.point((self.project)(p))
    }

    /// One row of quads between `lower` and the shorter `upper`; where `upper` has too few segments, three of `lower`
    /// meet one of it around two points in between.
    fn row(&mut self, lower: &[u32], upper: &[u32]) {
        let m = upper.len() - 1;
        if self.ending {
            // Quads, and where `upper` has a segment less, a triangle, spread evenly.
            let a = lower.len() - 1;
            let surplus = a - m;
            let mut j = 0;
            for i in 0..a {
                if ((i + 1) * surplus + a / 2) / a > (i * surplus + a / 2) / a {
                    self.triangles.push([lower[i], lower[i + 1], upper[j]]);
                } else {
                    self.quads.push([lower[i], lower[i + 1], upper[j + 1], upper[j]]);
                    j += 1;
                }
            }
            return;
        }
        let units = (lower.len() - 1 - m) / 2;
        let mut i = 0;
        for j in 0..m {
            let (u0, u1) = (upper[j], upper[j + 1]);
            if ((j + 1) * units + m / 2) / m > (j * units + m / 2) / m {
                let l = &lower[i..i + 4];
                let a = self.mean(&[(l[1], 0.5), (u0, 1.0 / 3.0), (u1, 1.0 / 6.0)]);
                let b = self.mean(&[(l[2], 0.5), (u0, 1.0 / 6.0), (u1, 1.0 / 3.0)]);
                self.quads.extend([[l[0], l[1], a, u0], [l[1], l[2], b, a], [l[2], l[3], u1, b], [a, b, u1, u0]]);
                i += 3;
            } else {
                self.quads.push([lower[i], lower[i + 1], u1, u0]);
                i += 1;
            }
        }
    }

    /// Four sides as `grid` takes them, filled as `transitions` says (`plan` with `Rows::Stacked`).
    fn four(&mut self, sides: [Vec<u32>; 4], turns: usize, rows: &[usize]) {
        self.four_as(sides, turns, rows, Rows::Stacked);
    }

    /// Four sides as `grid` takes them, the first rows as given, what they leave as `plan` lays it with `style`.
    fn four_as(&mut self, mut sides: [Vec<u32>; 4], turns: usize, rows: &[usize], style: Rows) {
        for _ in 0..turns {
            let [bottom, right, top, left] = sides;
            sides = [right, reversed(&top), left, reversed(&bottom)];
        }
        let [bottom, right, top, left] = sides;
        if rows.is_empty() {
            return self.grid(&bottom, &right, &top, &left);
        }
        let height = right.len().min(left.len()) - 1;
        let mut lower = bottom;
        for (k, &n) in rows.iter().enumerate() {
            if k + 1 == height && right.len() == left.len() {
                self.row(&lower, &top);
                return;
            }
            // A row of points between the one below and the top, shifted to end on the two sides.
            let w = 1.0 / (height - k) as f64;
            let at = |ids: &[u32]| ids.iter().map(|&i| self.positions[i as usize]).collect::<Vec<V3>>();
            let (below, above) = (at(&lower), at(&top));
            let ends = at(&[left[k + 1], right[k + 1]]);
            let mix = |u: f64| add(mul(along(&below, u), 1.0 - w), mul(along(&above, u), w));
            let (start, end) = (sub(ends[0], mix(0.0)), sub(ends[1], mix(1.0)));
            let mut upper = vec![left[k + 1]];
            for i in 1..n {
                let u = i as f64 / n as f64;
                let p = (self.project)(add(mix(u), add(mul(start, 1.0 - u), mul(end, u))));
                upper.push(self.point(p));
            }
            upper.push(right[k + 1]);
            self.row(&lower, &upper);
            lower = upper;
        }
        let k = rows.len();
        let rest = [lower.len() - 1, right.len() - 1 - k, top.len() - 1, left.len() - 1 - k];
        let (turns, rows) = if self.ending { transitions(rest, true) } else { plan(rest, style, None) }.expect("checked by transitions");
        self.four_as([lower, right[k..].to_vec(), top, left[k..].to_vec()], turns, &rows, style);
    }

    /// Four sides whose opposite counts differ (`transitions` fits them), filled every way `plan` has (each first
    /// pair, rows stacked or spread) and with moved corners, keeping the one whose quads come out squarest, a folded
    /// quad counting heavily against it. Returns whether transition rows won (else the corners were moved).
    fn four_best(&mut self, sides: &[Vec<u32>], curved: bool) -> bool {
        let s = [0, 1, 2, 3].map(|k| sides[k].len() - 1);
        let ordered = || [sides[0].clone(), sides[1].clone(), reversed(&sides[2]), reversed(&sides[3])];
        let mut options: Vec<Option<(usize, Vec<usize>, Rows)>> = Vec::new();
        for style in [Rows::Stacked, Rows::Spread] {
            for turn in 0..4 {
                // Rows spread along a strip only a few rows high fold where the strip bends.
                let height = s[(turn + 1) % 4].min(s[(turn + 3) % 4]);
                // A long thin strip: one pair of sides under `THIN_STRIP` segments, the other at least `LONG_STRIP`.
                let (narrow, long) = { let (x, y) = (s[0].min(s[2]), s[1].min(s[3])); (x.min(y), x.max(y)) };
                let strip = narrow < THIN_STRIP && long >= LONG_STRIP;
                let skip = match thin_rule() {
                    0 => false,
                    1 => height < THIN_STRIP,
                    3 => true,
                    _ => strip,
                };
                if style == Rows::Spread && curved && skip {
                    continue;
                }
                if let Some((turns, rows)) = plan(s, style, Some(turn)) {
                    let option = Some((turns, rows, style));
                    if !options.contains(&option) {
                        options.push(option);
                    }
                }
            }
        }
        options.push(None);
        // The surface's way up, or the border's where there is no surface to ask.
        let ring: Vec<u32> = sides.iter().flat_map(|s| s[..s.len() - 1].iter().copied()).collect();
        let at = |i: u32| self.positions[i as usize];
        let middle = mul(ring.iter().fold([0.0; 3], |m, &i| add(m, at(i))), 1.0 / ring.len() as f64);
        let border_up = unit((0..ring.len()).fold([0.0; 3], |m, k| add(m, cross(sub(at(ring[k]), middle), sub(at(ring[(k + 1) % ring.len()]), middle)))));
        let (points, quads) = (self.positions.len(), self.quads.len());
        let corners: Vec<usize> = s.iter().scan(0, |at, &c| { let k = *at; *at += c; Some(k) }).collect();
        let ring_points: Vec<V3> = ring.iter().map(|&i| at(i)).collect();
        let usual = tile::obj::usual_of(&ring_points, &corners, border_up, true);
        let budget = tile::obj::budget(&s);
        let mut best: Option<(f64, usize)> = None;
        for (index, option) in options.iter().enumerate() {
            match option {
                Some((turns, rows, style)) => self.four_as(ordered(), *turns, rows, *style),
                None => self.moved_corners(sides),
            }
            let score = self.settled_score(&ring, points, quads, border_up, &usual, budget) - if option.is_none() { moved_penalty() } else { 0.0 };
            if best.is_none_or(|b| score > b.0 + 1e-9) {
                best = Some((score, index));
            }
            self.positions.truncate(points);
            self.quads.truncate(quads);
        }
        let (_, index) = best.expect("moved corners at least");
        match &options[index] {
            Some((turns, rows, style)) => {
                self.four_as(ordered(), *turns, rows, *style);
                true
            }
            None => {
                self.moved_corners(sides);
                false
            }
        }
    }

    /// Mean squareness of the quads made since `quads` (a folded one counts -1), the points made since `points`
    /// settled first a few rounds on the surface, against its normal, when there is one (`SETTLE_ROUNDS`): the template
    /// as smoothing will leave it, not as built. Nothing in `self` changes.
    fn settled_score(&self, ring: &[u32], points: usize, quads: usize, border_up: V3, usual: &[u8], budget: f64) -> f64 {
        let made = &self.quads[quads..];
        if made.is_empty() {
            return -1.0;
        }
        let mut local: std::collections::HashMap<u32, u32> = ring.iter().enumerate().map(|(k, &i)| (i, k as u32)).collect();
        let mut at: Vec<V3> = ring.iter().map(|&i| self.positions[i as usize]).collect();
        for i in points..self.positions.len() {
            local.insert(i as u32, at.len() as u32);
            at.push(self.positions[i]);
        }
        let Some(mapped) = made.iter().map(|q| {
            let mut out = [0u32; 4];
            for k in 0..4 {
                out[k] = *local.get(&q[k])?;
            }
            Some(out)
        }).collect::<Option<Vec<[u32; 4]>>>() else { return -1.0 };
        // Normals looked up once per point; settling asks the nearest.
        let normals: Vec<V3> = match self.normal {
            Some(normal) => at.iter().map(|&p| normal(p)).collect(),
            None => vec![border_up; at.len()],
        };
        let sites = at.clone();
        let nearest = |p: V3| {
            let k = (0..sites.len()).min_by(|&a, &b| len(sub(sites[a], p)).total_cmp(&len(sub(sites[b], p)))).unwrap_or(0);
            normals[k]
        };
        if self.normal.is_some() && settle_rounds() > 0 {
            let spacing = (0..ring.len()).map(|k| len(sub(at[(k + 1) % ring.len()], at[k]))).sum::<f64>() / ring.len() as f64;
            tile::judge::relax(&mut at, &mapped, ring.len(), spacing, settle_rounds(), self.project, &nearest);
        }
        let (sum, folded) = mapped.iter().fold((0.0, 0usize), |(sum, folded), q| {
            let ps = q.map(|i| at[i as usize]);
            let middle = mul(ps.iter().fold([0.0; 3], |m, &p| add(m, p)), 0.25);
            if tile::judge::bad(ps, nearest(middle)) { (sum - 1.0, folded + 1) } else { (sum + tile::judge::squareness(ps), folded) }
        });
        // Folded quads count by number too, against the border's length: where every way folds, the one with fewest.
        let objective = if tile::obj::on() { tile::obj::penalty(&at, &mapped, ring.len(), usual, budget) / 100.0 } else { 0.0 };
        sum / mapped.len() as f64 - folded_weight() * folded as f64 / ring.len() as f64 - objective
    }

    /// `patch_inner` on the canonical reading of the border (`canon`): the same patch rotated in its labels or mirrored is
    /// filled as the same mesh (reflected back), whichever corner the loop starts at.
    fn patch(&mut self, sides: &[Vec<u32>]) -> Option<usize> {
        let moved = self.recornered(sides);
        let sides = moved.as_deref().unwrap_or(sides);
        let (first, first_point, triangles, variant) = (self.quads.len(), self.positions.len(), self.triangles.len(), self.redo.variant.is_some());
        let mut way = self.patch_canon(sides);
        if way.is_some() && !variant && triangles == self.triangles.len() && tile::clean::on() {
            let t = std::time::Instant::now();
            self.cleaned(sides, first, first_point);
            tile::phase(7, t);
        }
        // A fill that crosses itself is refused: the patch is cut in two and each piece filled the usual way.
        if way.is_some() && sides.len() >= 4 && untangle_on() && self.depth < MOST_WEDGES && self.tangled(first) {
            self.quads.truncate(first);
            self.positions.truncate(first_point);
            self.triangles.truncate(triangles);
            self.depth += 1;
            self.cut(sides);
            self.depth -= 1;
            way = Some(2);
        }
        way
    }

    /// The topological cleanup (`tile::clean`) of the patch just filled: its quads from `first`, its points from `first_point`.
    /// The border points stay; the rest is settled again on the surface when anything changed.
    fn cleaned(&mut self, sides: &[Vec<u32>], first: usize, first_point: usize) {
        let ring: Vec<u32> = sides.iter().flat_map(|s| s[..s.len() - 1].iter().copied()).collect();
        let n = ring.len();
        if self.quads.len() - first < 2 || ring.iter().any(|&i| i as usize >= first_point) {
            return;
        }
        let local: std::collections::HashMap<u32, u32> = ring.iter().enumerate().map(|(k, &i)| (i, k as u32)).collect();
        let into = |i: u32| if (i as usize) >= first_point { Some(n as u32 + i - first_point as u32) } else { local.get(&i).copied() };
        let Some(mut quads) = self.quads[first..].iter().map(|q| { let mut out = [0u32; 4]; for k in 0..4 { out[k] = into(q[k])?; } Some(out) }).collect::<Option<Vec<[u32; 4]>>>() else { return };
        let mut points: Vec<V3> = ring.iter().map(|&i| self.positions[i as usize]).collect();
        points.extend_from_slice(&self.positions[first_point..]);
        let at = |k: usize| points[k % n];
        let middle = mul((0..n).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / n as f64);
        let up = unit((0..n).fold([0.0; 3], |s, k| add(s, cross(sub(at(k), middle), sub(at(k + 1), middle)))));
        let spacing = (0..n).map(|k| len(sub(at(k + 1), at(k)))).sum::<f64>() / n as f64;
        let corners: Vec<usize> = sides.iter().scan(0, |at, s| { let k = *at; *at += s.len() - 1; Some(k) }).collect();
        let usual = tile::obj::usual_of(&points[..n], &corners, up, sides.len() <= 4);
        let (before_points, before_quads) = (points.clone(), quads.clone());
        if !tile::clean::run(&mut points, &mut quads, n, &usual, spacing, tile::clean::LOOKED) {
            return;
        }
        // The points still used, in order, renumbered; then settled on the surface against the border's plane.
        let mut used = vec![false; points.len()];
        quads.iter().flatten().for_each(|&i| used[i as usize] = true);
        let mut renumber = vec![0u32; points.len()];
        let mut kept: Vec<V3> = points[..n].to_vec();
        for k in 0..n {
            renumber[k] = k as u32;
        }
        for k in n..points.len() {
            if used[k] {
                renumber[k] = kept.len() as u32;
                kept.push(self.project_point(points[k]));
            }
        }
        let quads: Vec<[u32; 4]> = quads.iter().map(|q| q.map(|i| renumber[i as usize])).collect();
        tile::judge::relax(&mut kept, &quads, n, spacing, 20, self.project, &|_| up);
        // Nothing may come out folded that was not before, as the surface sees it.
        let folded = |points: &[V3], quads: &[[u32; 4]]| quads.iter().filter(|q| {
            let ps = q.map(|i| points[i as usize]);
            let middle = mul(ps.iter().fold([0.0; 3], |m, &p| add(m, p)), 0.25);
            tile::judge::bad(ps, self.normal.map_or(up, |f| f(middle)))
        }).count();
        let mut original = before_points;
        original.truncate(n.max(0));
        original.extend(self.positions[first_point..].iter().copied());
        if folded(&kept, &quads) > 0 {
            tile::judge::relax(&mut original, &before_quads, n, spacing, 20, self.project, &|_| up);
            if folded(&kept, &quads) > folded(&original, &before_quads) {
                return;
            }
        }
        // Nor may it squint more, or leave a quad flatter than the worst one was (or than 0.1): a thin patch squeezed this way
        // puts a point across its border.
        let minsq = |pts: &[V3], qs: &[[u32; 4]]| qs.iter().map(|q| tile::judge::squareness(q.map(|i| pts[i as usize]))).fold(1.0f64, f64::min);
        if tile::obj::squint_count(&kept, &quads) > tile::obj::squint_count(&original, &before_quads) || minsq(&kept, &quads) < minsq(&original, &before_quads).min(0.1) - 1e-9 {
            return;
        }
        self.positions.truncate(first_point);
        self.positions.extend_from_slice(&kept[n..]);
        self.quads.truncate(first);
        self.quads.extend(quads.iter().map(|q| q.map(|i| if (i as usize) < n { ring[i as usize] } else { first_point as u32 + i - n as u32 })));
    }

    fn project_point(&self, p: V3) -> V3 {
        (self.project)(p)
    }

    fn patch_canon(&mut self, sides: &[Vec<u32>]) -> Option<usize> {
        if self.prefetched.is_some() || sides.len() < 2 || !canon::on() {
            return self.patch_inner(sides);
        }
        let (r, mirror) = canon::reading(&|i| self.positions[i as usize], sides);
        let sides = canon::arranged(sides, r);
        if !r.mirrored {
            return self.patch_inner(&sides);
        }
        // Mirrored: filled on its own in the reflected world (only the border's points, numbered from 0), then brought back.
        let (whole, variant) = (std::mem::take(&mut self.whole), self.redo.variant.take());
        let mut local: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let mut border: Vec<u32> = Vec::new();
        for &i in sides.iter().flatten() {
            local.entry(i).or_insert_with(|| {
                border.push(i);
                border.len() as u32 - 1
            });
        }
        let inner: Vec<Vec<u32>> = sides.iter().map(|s| s.iter().map(|i| local[i]).collect()).collect();
        let proj = self.project;
        let project = move |p: V3| mirror.point(proj(mirror.point(p)));
        let normal = self.normal.map(|f| move |p: V3| mirror.vector(f(mirror.point(p))));
        let mut other = Quads { positions: border.iter().map(|&i| mirror.point(self.positions[i as usize])).collect(), quads: Vec::new(), triangles: Vec::new(), tris: self.tris, ending: false, depth: self.depth, spans: Vec::new(), owner: Vec::new(), arcs: Vec::new(), lines: Vec::new(), redo: Redo { variant, ..Default::default() }, project: &project, normal: normal.as_ref().map(|f| f as &(dyn Fn(V3) -> V3 + Sync)), whole, tiled: Vec::new(), prefetched: None };
        let way = other.patch_inner(&inner);
        let first = self.positions.len() as u32;
        let back = |i: u32| if (i as usize) < border.len() { border[i as usize] } else { first + i - border.len() as u32 };
        self.positions.extend(other.positions[border.len()..].iter().map(|&p| mirror.point(p)));
        self.quads.extend(other.quads.iter().map(|q| canon::turned(q.map(back))));
        self.triangles.extend(other.triangles.iter().map(|t| [back(t[0]), back(t[2]), back(t[1])]));
        self.tiled.extend(other.tiled);
        way
    }

    /// Fills the disk whose sides, in order round it, are these runs of points, and says how: 0 as one grid or split
    /// from the middle, 1 with transition rows, 2 some other way (moved corners, or cut in two), 3 with a wedge. None (and nothing added) only for a border of
    /// fewer than four segments or an odd number of them.
    /// A three-sided patch whose corner lies where its border runs straight (over `FLAT_CORNER` degrees inside) while a side
    /// point turns sharply (under `SHARP_SIDE`): the corner moves there (border points stay; only which one is a corner
    /// changes). Crescents on curved walls come this way: rows from a flat corner pair points that do not face each other.
    fn recornered(&self, sides: &[Vec<u32>]) -> Option<Vec<Vec<u32>>> {
        if sides.len() != 3 || !recorner_on() {
            return None;
        }
        let ring: Vec<u32> = sides.iter().flat_map(|s| s[..s.len() - 1].iter().copied()).collect();
        let n = ring.len();
        if n < 8 {
            return None;
        }
        let at = |i: usize| self.positions[ring[i % n] as usize];
        let inside = |i: usize| {
            let (u, v) = (sub(at(i + 2), at(i)), sub(at(i + n - 2), at(i)));
            (dot(u, v) / (len(u) * len(v)).max(1e-300)).clamp(-1.0, 1.0).acos().to_degrees()
        };
        let (mut corners, mut c) = (Vec::new(), 0);
        for s in sides {
            corners.push(c);
            c += s.len() - 1;
        }
        let (flat, &worst) = corners.iter().enumerate().max_by(|a, b| inside(*a.1).total_cmp(&inside(*b.1)))?;
        if inside(worst) < FLAT_CORNER {
            return None;
        }
        let near = |i: usize| corners.iter().any(|&c| (i + n - c) % n < 2 || (c + n - i) % n < 2);
        let sharp = (0..n).filter(|&i| !near(i)).min_by(|&a, &b| inside(a).total_cmp(&inside(b)).then(a.cmp(&b)))?;
        if inside(sharp) > SHARP_SIDE {
            return None;
        }
        corners[flat] = sharp;
        corners.sort_unstable();
        Some((0..3).map(|k| {
            let (a, b) = (corners[k], corners[(k + 1) % 3]);
            let run = (b + n - a) % n;
            (0..=run).map(|j| ring[(a + j) % n]).collect()
        }).collect())
    }

    /// Whether a curved patch goes to the searched filler too: its border leaves its mean plane by at most `curved_bent()`
    /// mean border segments (strongly bent strips flip there).
    fn gently_curved(&self, sides: &[Vec<u32>]) -> bool {
        if !tile_curved() {
            return false;
        }
        let ring: Vec<V3> = sides.iter().flat_map(|s| s[..s.len() - 1].iter().map(|&i| self.positions[i as usize])).collect();
        let n = ring.len();
        let middle = mul(ring.iter().fold([0.0; 3], |m, &p| add(m, p)), 1.0 / n as f64);
        let up = unit((0..n).fold([0.0; 3], |s, k| add(s, cross(sub(ring[k], middle), sub(ring[(k + 1) % n], middle)))));
        let spacing = (0..n).map(|k| len(sub(ring[(k + 1) % n], ring[k]))).sum::<f64>() / n as f64;
        // No corner sharper than 60 degrees (inside, reach one segment): such near-triangles fold in the later relax.
        let mut k = 0;
        let sharp = sides.iter().any(|s| {
            let c = ring[k];
            k += s.len() - 1;
            let (a, b) = (sub(ring[(k + n - s.len() + 2) % n], c), sub(ring[(k + n - s.len()) % n], c));
            (dot(a, b) / (len(a) * len(b)).max(1e-300)).clamp(-1.0, 1.0).acos().to_degrees() < 60.0
        });
        let facing = self.normal.map_or(1.0, |normal| ring.iter().map(|&p| dot(normal(p), up)).fold(1.0, f64::min));
        // A large border far out of its plane is settled on the surface candidate by candidate: seconds for one patch.
        let bent = ring.iter().map(|&p| dot(sub(p, middle), up).abs()).fold(0.0, f64::max) / spacing;
        !sharp && facing >= curved_facing() && bent <= curved_bent() && (n <= BIG_BENT.0 || bent <= BIG_BENT.1)
    }

    /// Whether the quads made since `first` cross each other or turn over on the surface: a quad facing against the surface's
    /// normal at its corners, or two edges without a shared point that cross in the tangent plane where they meet.
    fn tangled(&self, first: usize) -> bool {
        let Some(normal) = self.normal else { return false };
        let quads = &self.quads[first..];
        let mut used: Vec<u32> = quads.iter().flatten().copied().collect();
        used.sort_unstable();
        used.dedup();
        let up: std::collections::HashMap<u32, V3> = used.iter().map(|&i| (i, normal(self.positions[i as usize]))).collect();
        let at = |i: u32| self.positions[i as usize];
        let turned = quads.iter().any(|q| {
            let n = cross(sub(at(q[2]), at(q[0])), sub(at(q[3]), at(q[1])));
            dot(n, q.iter().fold([0.0; 3], |m, i| add(m, up[i]))) <= 0.0
        });
        if turned {
            return true;
        }
        // Folded: across an edge two quads share, both lie on the same side of it.
        let mut by_edge: std::collections::HashMap<(u32, u32), Vec<u32>> = std::collections::HashMap::new();
        for q in quads {
            for k in 0..4 {
                let (a, b) = (q[k], q[(k + 1) % 4]);
                by_edge.entry((a.min(b), a.max(b))).or_default().push(q[(k + 2) % 4]);
            }
        }
        let folded = by_edge.iter().any(|(&(a, b), far)| {
            far.len() == 2 && {
                let n = add(up[&a], up[&b]);
                let side = |p: u32| dot(cross(sub(at(b), at(a)), sub(at(p), at(a))), n);
                side(far[0]) * side(far[1]) > 0.0
            }
        });
        if folded {
            return true;
        }
        let mut edges: Vec<(u32, u32)> = quads.iter().flat_map(|q| (0..4).map(move |k| (q[k].min(q[(k + 1) % 4]), q[k].max(q[(k + 1) % 4])))).collect();
        edges.sort_unstable();
        edges.dedup();
        let reach = edges.iter().map(|&(a, b)| len(sub(at(a), at(b)))).fold(0.0, f64::max);
        let mid: Vec<V3> = edges.iter().map(|&(a, b)| mul(add(at(a), at(b)), 0.5)).collect();
        (0..edges.len()).any(|e| (e + 1..edges.len()).any(|f| {
            let ((a, b), (c, d)) = (edges[e], edges[f]);
            if a == c || a == d || b == c || b == d || len(sub(mid[e], mid[f])) > reach {
                return false;
            }
            let n = unit([a, b, c, d].iter().fold([0.0; 3], |m, i| add(m, up[i])));
            let (u, v) = tile::judge::basis(n);
            let flat = |i: u32| (dot(sub(at(i), mid[e]), u), dot(sub(at(i), mid[e]), v));
            let o = |o: (f64, f64), x: (f64, f64), y: (f64, f64)| (x.0 - o.0) * (y.1 - o.1) - (x.1 - o.1) * (y.0 - o.0);
            let (pa, pb, pc, pd) = (flat(a), flat(b), flat(c), flat(d));
            o(pa, pb, pc) * o(pa, pb, pd) < 0.0 && o(pc, pd, pa) * o(pc, pd, pb) < 0.0
        }))
    }

    fn patch_inner(&mut self, sides: &[Vec<u32>]) -> Option<usize> {
        let whole = std::mem::take(&mut self.whole);
        let variant = self.redo.variant.take();
        let s: Vec<i64> = sides.iter().map(|s| s.len() as i64 - 1).collect();
        let total = s.iter().sum::<i64>() as usize;
        if total < 4 || total % 2 != 0 {
            return None;
        }
        let n = s.len();
        // Filled whole by the searched filler (`tile`); a refill of `repair` goes the usual way.
        let ahead = self.prefetched.take();
        if whole && n >= 5 && variant.is_none() {
            if let Some(normal) = self.normal {
                let found = match ahead {
                    Some(made) => made.map(|f| f.relocate(self.positions.len() as u32)),
                    None => tile::fill(&self.positions, sides, self.project, normal),
                };
                if let Some(found) = found {
                    self.tiled.push(found.report);
                    self.positions.extend(found.points);
                    self.quads.extend(found.quads);
                    return Some(4);
                }
            }
        }
        let variant = variant.unwrap_or_default();
        if n > 6 {
            self.cut(sides);
            return Some(2);
        }
        if variant.moved {
            self.moved_corners(sides);
            return Some(2);
        }
        // Three sides of a flat patch: the searched filler, which also weighs the split from the middle.
        if n == 3 && (whole || self.gently_curved(sides)) && variant == Variant::default() && tile_three() {
            if let Some(normal) = self.normal {
                if let Some(found) = tile::fill(&self.positions, sides, self.project, normal) {
                    self.tiled.push(found.report);
                    self.positions.extend(found.points);
                    self.quads.extend(found.quads);
                    return Some(4);
                }
            }
        }
        if (n == 3 || n == 4) && self.depth < MOST_WEDGES && !variant.plain {
            if let Some(corner) = self.sharp_corner(sides, variant) {
                self.depth += 1;
                let done = self.wedged(sides, corner, variant.skip);
                self.depth -= 1;
                if let Some(way) = done {
                    return Some(way);
                }
            }
        }
        if n == 4 {
            let four = [0, 1, 2, 3].map(|k| s[k] as usize);
            self.ending = takes_triangles(four, self.tris);
            // Unequal opposite sides of a flat patch: the searched filler, which also weighs the transition rows.
            let unequal = four[0] != four[2] || four[1] != four[3];
            if (whole || self.gently_curved(sides)) && unequal && !self.ending && variant == Variant::default() && tile_four() {
                if let Some(normal) = self.normal {
                    if let Some(found) = tile::fill(&self.positions, sides, self.project, normal) {
                        self.tiled.push(found.report);
                        self.positions.extend(found.points);
                        self.quads.extend(found.quads);
                        return Some(4);
                    }
                }
            }
            if let Some((turns, rows)) = transitions(four, self.ending) {
                if !self.ending && !rows.is_empty() && !old_templates() {
                    return Some(if self.four_best(sides, self.normal.is_none() || !whole) { 1 } else { 2 });
                }
                self.four([sides[0].clone(), sides[1].clone(), reversed(&sides[2]), reversed(&sides[3])], turns, &rows);
                return Some(!rows.is_empty() as usize);
            }
        } else if (3..=6).contains(&n) && penalty(&s) == 0.0 && s.iter().all(|s| s % 2 == 0) {
            self.from_middle(sides);
            return Some(0);
        }
        self.moved_corners(sides);
        Some(2)
    }

    /// Three, five or six sides split from one middle point into a grid per corner; the counts must split exactly
    /// (`spokes`, every spoke at least one segment).
    fn from_middle(&mut self, sides: &[Vec<u32>]) {
        let n = sides.len();
        let s: Vec<i64> = sides.iter().map(|s| s.len() as i64 - 1).collect();
        let x = spokes(&s);
        // Side `i` is split after `x[i - 1]` segments.
        let at: Vec<usize> = (0..n).map(|i| x[(i + n - 1) % n] as usize).collect();
        let middle = (0..n).fold([0.0; 3], |m, i| add(m, mul(self.positions[sides[i][at[i]] as usize], 1.0 / n as f64)));
        let middle = self.point((self.project)(middle));
        let spoke: Vec<Vec<u32>> = (0..n).map(|i| self.line(sides[i][at[i]], middle, x[i] as usize)).collect();
        for i in 0..n {
            let before = (i + n - 1) % n;
            self.grid(&sides[i][..=at[i]], &spoke[i], &spoke[before], &reversed(&sides[before][at[before]..]));
        }
    }

    /// The sharpest corner of three or four sides if it is under `SHARP`: the index of the side that starts there.
    fn sharp_corner(&self, sides: &[Vec<u32>], variant: Variant) -> Option<usize> {
        let n = sides.len();
        let angle = |i: usize| {
            let (after, before) = (&sides[i], &sides[(i + n - 1) % n]);
            if after.len() < 3 || before.len() < 3 {
                return f64::MAX;
            }
            let tip = self.positions[after[0] as usize];
            let a = unit(sub(self.positions[after[2] as usize], tip));
            let b = unit(sub(self.positions[before[before.len() - 3] as usize], tip));
            dot(a, b).clamp(-1.0, 1.0).acos()
        };
        let limit = if variant.wide { WIDE_SHARP } else { SHARP };
        let mut corners: Vec<(f64, usize)> = (0..n).map(|i| (angle(i), i)).filter(|&(a, _)| a < limit).collect();
        corners.sort_by(|a, b| a.0.total_cmp(&b.0));
        corners.get(variant.corner).map(|c| c.1)
    }

    /// A thin wedge at the sharp corner where side `i` starts: a strip of quads that narrows towards the tip, ending in one
    /// quad, between the two sides and a line across (or the third side of a triangle). What is left is filled as a patch of
    /// its own, and a wedge that leaves a patch the templates fill is preferred. None, and nothing added, when there is none.
    fn wedged(&mut self, sides: &[Vec<u32>], i: usize, skip: usize) -> Option<usize> {
        let n = sides.len();
        let last = &sides[(i + n - 1) % n];
        let (x, y) = (&sides[i], reversed(last));
        let (p, q) = (x.len() - 1, y.len() - 1);
        let border: f64 = sides.iter().flat_map(|s| s.windows(2)).map(|v| len(sub(self.positions[v[1] as usize], self.positions[v[0] as usize]))).sum();
        let segments = sides.iter().map(|s| s.len() - 1).sum::<usize>();
        let others: Vec<usize> = (1..n - 1).map(|k| sides[(i + k) % n].len() - 1).collect();
        let mut seen: Vec<(usize, usize)> = Vec::new();
        for (strict, w) in [true, false].into_iter().flat_map(|strict| (2..=p.min(q)).rev().map(move |w| (strict, w))) {
            if n == 3 && p == q && w == p {
                let base = &sides[(i + 1) % n];
                if ladder_widths(base.len() - 1, w).is_some() {
                    if !seen.contains(&(w, 0)) {
                        seen.push((w, 0));
                    }
                    if seen.iter().position(|&k| k == (w, 0)).unwrap() < skip {
                        continue;
                    }
                    self.wedge(&x[..=w], &y[..=w], base);
                    return Some(3);
                }
                continue;
            }
            let across = len(sub(self.positions[y[w] as usize], self.positions[x[w] as usize])) * segments as f64 / border;
            let nearest = 2 * ((across / 2.0).round() as usize).max(1);
            // The count of the line across that is nearest the length it has, and fits.
            let fits = |c: usize| {
                let mut counts: Vec<usize> = Vec::new();
                counts.extend((p > w).then_some(p - w));
                counts.extend(&others);
                counts.extend((q > w).then_some(q - w));
                counts.push(c);
                ladder_widths(c, w).is_some() && counts.iter().sum::<usize>() >= 4 && (!strict || fillable(&counts))
            };
            let Some(c) = (0..=nearest / 2 + 2).flat_map(|d| [nearest + 2 * d, nearest.wrapping_sub(2 * d)]).find(|&c| c >= 2 && c < usize::MAX / 2 && fits(c)) else { continue };
            if !seen.contains(&(w, c)) {
                seen.push((w, c));
            }
            if seen.iter().position(|&k| k == (w, c)).unwrap() < skip {
                continue;
            }
            let cut = self.line(y[w], x[w], c);
            self.wedge(&x[..=w], &y[..=w], &reversed(&cut));
            let mut rest: Vec<Vec<u32>> = Vec::new();
            if p > w {
                rest.push(x[w..].to_vec());
            }
            rest.extend((1..n - 1).map(|k| sides[(i + k) % n].clone()));
            if q > w {
                rest.push(last[..=last.len() - 1 - w].to_vec());
            }
            rest.push(cut);
            self.patch_inner(&rest);
            return Some(3);
        }
        None
    }

    /// The strip of a wedge: `left` and `right` run from the tip to the ends of `base`, as many segments each; rungs from
    /// the base to the tip have the counts of `ladder_widths`.
    fn wedge(&mut self, left: &[u32], right: &[u32], base: &[u32]) {
        let w = left.len() - 1;
        let widths = ladder_widths(base.len() - 1, w).expect("checked by ladder_widths");
        let tip = left[0];
        self.ending = false;
        let mut lower = base.to_vec();
        for r in 1..w {
            let (a, b) = (left[w - r], right[w - r]);
            let (from, to) = (self.positions[a as usize], self.positions[b as usize]);
            let mut upper = vec![a];
            for k in 1..widths[r] {
                let mut p = add(from, mul(sub(to, from), k as f64 / widths[r] as f64));
                if r + 1 == w {
                    // The last rung's middle point bulges away from the tip, so that the quad at the tip stays convex.
                    p = add(p, mul(unit(sub(p, self.positions[tip as usize])), 0.25 * len(sub(to, from))));
                }
                upper.push(self.point((self.project)(p)));
            }
            upper.push(b);
            self.row(&lower, &upper);
            lower = upper;
        }
        self.quads.push([tip, lower[0], lower[1], lower[2]]);
    }

    /// More than six sides: two disks, cut along the shortest line from a corner to the third one on.
    fn cut(&mut self, sides: &[Vec<u32>]) {
        let n = sides.len();
        let at = |i: usize| self.positions[sides[i % n][0] as usize];
        let i = (0..n).min_by(|&i, &j| len(sub(at(i + 3), at(i))).total_cmp(&len(sub(at(j + 3), at(j))))).unwrap();
        let mut sides = sides.to_vec();
        sides.rotate_left(i);
        let (from, to) = (sides[0][0], sides[3][0]);
        let border: f64 = sides.iter().flat_map(|s| s.windows(2)).map(|w| len(sub(self.positions[w[1] as usize], self.positions[w[0] as usize]))).sum();
        let segments = sides.iter().map(|s| s.len() - 1).sum::<usize>();
        // An even number of segments keeps both borders even, as every side is.
        let wanted = len(sub(self.positions[to as usize], self.positions[from as usize])) * segments as f64 / border;
        let odd = sides[..3].iter().map(|s| s.len() - 1).sum::<usize>() % 2;
        let across = self.line(from, to, (2 * ((wanted / 2.0).round() as usize).max(1)) + odd);
        let mut first = sides[..3].to_vec();
        first.push(reversed(&across));
        let mut second = sides[3..].to_vec();
        second.push(across);
        // Both borders are even and at least four segments, so neither can be refused.
        let filled = [self.patch_inner(&first), self.patch_inner(&second)];
        debug_assert!(filled.iter().all(Option::is_some));
    }

    /// One grid over the whole disk, its four corners wherever on the border opposite sides come out equal: on as many
    /// of the real corners as possible, then as square as possible.
    fn moved_corners(&mut self, sides: &[Vec<u32>]) {
        let mut round = Vec::new();
        let mut corners = Vec::new();
        for side in sides {
            corners.push(round.len());
            round.extend_from_slice(&side[..side.len() - 1]);
        }
        let (total, half) = (round.len(), round.len() / 2);
        let (from, wide) = (0..half).flat_map(|from| (1..half).map(move |wide| (from, wide))).max_by_key(|&(from, wide)| {
            let hit = [from, from + wide, from + half, from + half + wide].iter().filter(|&&c| corners.contains(&(c % total))).count();
            (hit, wide.min(half - wide), std::cmp::Reverse((from, wide)))
        }).unwrap();
        let run = |a: usize, b: usize| (a..=b).map(|i| round[(from + i) % total]).collect::<Vec<u32>>();
        let (bottom, right) = (run(0, wide), run(wide, half));
        let (top, left) = (reversed(&run(half, half + wide)), reversed(&run(half + wide, total)));
        self.grid(&bottom, &right, &top, &left);
    }

    fn line(&mut self, from: u32, to: u32, segments: usize) -> Vec<u32> {
        let (a, b) = (self.positions[from as usize], self.positions[to as usize]);
        let mut out = vec![from];
        for k in 1..segments {
            let t = k as f64 / segments as f64;
            let p = (self.project)(add(a, mul(sub(b, a), t)));
            out.push(self.point(p));
        }
        out.push(to);
        out
    }
}

/// Quads for every patch; `arcs` are polylines of indices into `v`, `target` the wanted
/// segment length. Also returns which patches were filled.
/// `whole` marks the patches of five sides or more that the searched filler (`tile`) fills whole, with `normal`; their
/// counts need not split from the middle.
#[allow(clippy::too_many_arguments)]
/// The points of every arc as `fill` places them (counts from the same solve, spread along the arc, projected), ends included:
/// for trial fills of merged patches (`patches::merge`), which need a border before the real fill exists.
pub fn border_points(v: &[V3], arcs: &[Vec<u32>], patches: &[Patch], target: f64, tris: f64, project: &(dyn Fn(V3) -> V3 + Sync), whole: &[bool]) -> Vec<Vec<V3>> {
    let lines: Vec<Vec<V3>> = arcs.iter().map(|a| a.iter().map(|&i| v[i as usize]).collect()).collect();
    let wanted: Vec<f64> = lines.iter().map(|l| l.windows(2).map(|w| len(sub(w[1], w[0]))).sum::<f64>() / target).collect();
    let m = solve(&wanted, patches, tris, whole);
    lines.iter().enumerate().map(|(a, line)| {
        let n = m[a] as usize;
        let mut points = vec![line[0]];
        points.extend((1..n).map(|k| project(along(line, k as f64 / n as f64))));
        points.push(line[line.len() - 1]);
        points
    }).collect()
}

pub fn fill<'a>(v: &[V3], arcs: &[Vec<u32>], patches: &[Patch], target: f64, tris: f64, project: &'a (dyn Fn(V3) -> V3 + Sync), normal: Option<&'a (dyn Fn(V3) -> V3 + Sync)>, whole: &[bool], entering: &(dyn Fn(usize) + Sync), note: &dyn Fn(&str)) -> (Quads<'a>, Vec<bool>) {
    let lines: Vec<Vec<V3>> = arcs.iter().map(|a| a.iter().map(|&i| v[i as usize]).collect()).collect();
    let wanted: Vec<f64> = lines.iter().map(|l| l.windows(2).map(|w| len(sub(w[1], w[0]))).sum::<f64>() / target).collect();
    let solve_started = std::time::Instant::now();
    let m = solve(&wanted, patches, tris, whole);
    note(&format!("  took: {:.2} s to solve the segment counts", solve_started.elapsed().as_secs_f32()));
    if std::env::var_os("GEODE_DBG_PATCH").is_some() {
        for (p, patch) in patches.iter().enumerate() {
            let counts: Vec<i64> = patch.iter().map(|side| side.iter().map(|&(a, _)| m[a]).sum()).collect();
            let lengths: Vec<String> = patch.iter().map(|side| format!("{:.2}", side.iter().map(|&(a, _)| wanted[a]).sum::<f64>())).collect();
            let broken = counts.iter().any(|c| c % 2 != 0) || match counts[..] {
                [a, b, c, d] => !fills_four([a, b, c, d].map(|x| x.max(0) as usize), tris),
                _ => penalty(&counts) > 0.0,
            };
            note(&format!("COUNTS patch_index={p} counts={counts:?} lengths={lengths:?} broken={broken}"));
        }
    }
    let mut out = Quads { positions: Vec::new(), quads: Vec::new(), triangles: Vec::new(), tris, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), arcs: Vec::new(), lines: Vec::new(), redo: Default::default(), project, normal, whole: false, tiled: Vec::new(), prefetched: None };
    let mut ends = std::collections::HashMap::new();
    let points: Vec<Vec<u32>> = arcs.iter().enumerate().map(|(a, arc)| {
        let n = m[a] as usize;
        let mut end = |out: &mut Quads, id: u32| *ends.entry(id).or_insert_with(|| out.point(v[id as usize]));
        let mut ids = vec![end(&mut out, arc[0])];
        for k in 1..n {
            let p = (project)(along(&lines[a], k as f64 / n as f64));
            ids.push(out.point(p));
        }
        ids.push(end(&mut out, arc[arc.len() - 1]));
        ids
    }).collect();
    // The searched filler's work on patches of five sides or more does not depend on the others (it reads only the points of
    // the borders, which all exist by now), so it is done side by side first and handed over when each patch's turn comes.
    let sides_of = |patch: &Patch| -> Vec<Vec<u32>> {
        patch.iter().map(|side| {
            let mut ids: Vec<u32> = Vec::new();
            for &(a, back) in side {
                let mut run = points[a].clone();
                if back {
                    run.reverse();
                }
                ids.pop();
                ids.extend(run);
            }
            ids
        }).collect()
    };
    // Every patch is filled on its own, side by side, in a `Quads` that holds only its border (as a mirrored reading is in
    // `patch_canon`), and the results are joined in patch order below. `GEODE_FILL_SERIAL=1` fills them one after the other
    // in place instead (for comparing).
    let started = std::time::Instant::now();
    let serial = serial_fill();
    let mut alone: Vec<Option<Alone>> = if serial {
        Vec::new()
    } else {
        let (border_points, project, normal) = (&out.positions, out.project, out.normal);
        patches.par_iter().enumerate().map(|(p, patch)| {
            if crate::sdf_quads::stop() {
                return None;
            }
            entering(p);
            let started = std::time::Instant::now();
            let sides = sides_of(patch);
            let mut border: Vec<u32> = Vec::new();
            let mut local: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
            for &i in sides.iter().flatten() {
                local.entry(i).or_insert_with(|| {
                    border.push(i);
                    border.len() as u32 - 1
                });
            }
            let inner: Vec<Vec<u32>> = sides.iter().map(|s| s.iter().map(|i| local[i]).collect()).collect();
            // The thread's patch (`patch_now`) is set again at every projection: a thread that waits inside this patch's own
            // parallel work may be given another patch meanwhile.
            let here = move |x: V3| {
                super::set_patch(p);
                project(x)
            };
            let mut one = Quads { positions: border.iter().map(|&i| border_points[i as usize]).collect(), quads: Vec::new(), triangles: Vec::new(), tris, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), arcs: Vec::new(), lines: Vec::new(), redo: Default::default(), project: &here, normal, whole: whole.get(p).copied().unwrap_or(false), tiled: Vec::new(), prefetched: None };
            let way = one.patch(&inner);
            Some(Alone { border, positions: one.positions, quads: one.quads, triangles: one.triangles, tiled: one.tiled, way, took: started.elapsed().as_secs_f64() })
        }).collect()
    };
    let mut ahead: Vec<Option<Option<tile::Found>>> = match out.normal.filter(|_| serial) {
        Some(normal) => {
            let border_points = &out.positions;
            let project = out.project;
            patches.par_iter().enumerate().map(|(p, patch)| {
                if patch.len() < 5 || !whole.get(p).copied().unwrap_or(false) || crate::sdf_quads::stop() {
                    return None;
                }
                entering(p);
                Some(tile::fill_numbered(border_points, &sides_of(patch), project, normal, tile::AHEAD))
            }).collect()
        }
        None => Vec::new(),
    };
    let mut ways = [0; 5];
    let mut way_time = [0.0f64; 5];
    let mut way_slowest = (0.0f64, 0usize, 0usize);
    let mut tile_time = 0.0;
    let filled = patches.iter().enumerate().map(|(p, patch)| {
        if crate::sdf_quads::stop() {
            return false;
        }
        let done = alone.get_mut(p).and_then(Option::take);
        if !serial && done.is_none() {
            return false;
        }
        if serial {
            entering(p);
        }
        let sides = sides_of(patch);
        out.prefetched = ahead.get_mut(p).and_then(Option::take);
        out.redo.borders.push(sides.clone());
        out.redo.arcs.push(patch.iter().flatten().map(|&(a, _)| a).collect());
        let first = out.quads.len();
        let first_point = out.positions.len();
        out.whole = whole.get(p).copied().unwrap_or(false);
        let patch_started = std::time::Instant::now();
        let (way, took) = match done {
            Some(one) => {
                let back = |i: u32| if (i as usize) < one.border.len() { one.border[i as usize] } else { first_point as u32 + i - one.border.len() as u32 };
                out.positions.extend_from_slice(&one.positions[one.border.len()..]);
                out.quads.extend(one.quads.iter().map(|q| q.map(back)));
                out.triangles.extend(one.triangles.iter().map(|t| t.map(back)));
                out.tiled.extend(one.tiled);
                (one.way, one.took)
            }
            None => {
                let way = out.patch(&sides);
                (way, patch_started.elapsed().as_secs_f64())
            }
        };
        if let Some(w) = way {
            way_time[w] += took;
            if took > way_slowest.0 {
                way_slowest = (took, p, sides.len());
            }
        }
        out.owner.resize(first_point, usize::MAX);
        out.owner.resize(out.positions.len(), p);
        if way == Some(4) {
            tile_time += out.tiled.last().map_or(0.0, |r| r.seconds);
        }
        way.inspect(|&w| ways[w] += 1);
        out.spans.push((first, out.quads.len(), way));
        way.is_some()
    }).collect();
    entering(usize::MAX);
    note(&format!("  took: {:.2} s filling the patches one by one: grids {:.2}, transition rows {:.2}, moved corners or cut {:.2}, wedges {:.2}, searched filler {:.2}; the slowest patch {:.2} s ({} sides)", started.elapsed().as_secs_f32(), way_time[0], way_time[1], way_time[2], way_time[3], way_time[4], way_slowest.0, way_slowest.2));
    if tile::phases_on() {
        let p: Vec<String> = tile::PHASE_US.iter().map(|a| format!("{:.2}", a.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6)).collect();
        note(&format!("PHASES thread-seconds: search {} settle {} pick {} clean_run {} post_clean_settle {} price {} templates {} Quads_cleaned {} fill_core_total {} final_settle {} [settle: project {} relax {} price {} any_bad {}]", p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9], p[10], p[11], p[12], p[13]));
    }
    note(&format!("  patches as grids or split from the middle {}, with transition rows {}, by moving corners or cutting in two {}, with a wedge {}, whole by the searched filler {}", ways[0], ways[1], ways[2], ways[3], ways[4]));
    if whole.iter().any(|&w| w) {
        // Four-sided patches (flat, unequal opposite counts) are reported apart, below.
        let four: Vec<tile::Report> = out.tiled.iter().filter(|r| r.sides <= 4).cloned().collect();
        let flat_unequal = patches.iter().zip(whole).filter(|&(patch, &w)| w && patch.len() == 4 && {
            let c: Vec<i64> = patch.iter().map(|side| side.iter().map(|&(a, _)| m[a]).sum()).collect();
            c[0] != c[2] || c[1] != c[3]
        }).count();
        let threes = four.iter().filter(|r| r.sides == 3).count();
        note(&format!("TILEFILL4 flat_unequal={flat_unequal} taken={} three_sided_taken={threes} template_won={} seconds={:.2}", four.len() - threes, four.iter().filter(|r| r.winner.is_none()).count(), four.iter().map(|r| r.seconds).sum::<f64>()));
        out.tiled.retain(|r| r.sides > 4);
        let asked = patches.iter().zip(whole).filter(|&(patch, &w)| w && patch.len() >= 5).count();
        ways[4] -= four.len();
        tile_time -= four.iter().map(|r| r.seconds).sum::<f64>();
        let slowest = out.tiled.iter().map(|r| r.seconds).fold(0.0, f64::max);
        let grid_won = out.tiled.iter().filter(|r| r.winner.is_none()).count();
        let score = out.tiled.iter().map(|r| r.score).sum::<f64>() / out.tiled.len().max(1) as f64;
        let (made, par) = out.tiled.iter().fold((0, 0.0), |s, r| (s.0 + r.quads, s.1 + r.par));
        let found = out.tiled.iter().map(|r| r.found).sum::<usize>();
        note(&format!("TILEFILL asked={asked} taken={} refused={} grid_won={grid_won} candidates={found} mean_score={score:.1} quads={made} par={par:.0} seconds={tile_time:.2} slowest={slowest:.2} fill_seconds={:.2}", ways[4], asked - ways[4], started.elapsed().as_secs_f64()));
    }
    out.owner.resize(out.positions.len(), usize::MAX);
    out.arcs = points;
    out.lines = lines;
    (out, filled)
}

/// A patch's fill as `Quads::repair` tries it: its quads, its new points, and where its loose border points were put.
struct Candidate {
    quads: Vec<[u32; 4]>,
    points: Vec<V3>,
    border: Vec<V3>,
    way: Option<usize>,
}

type Across = std::collections::HashMap<(u32, u32), Vec<usize>>;

fn faces_across(faces: &[&[u32]]) -> Across {
    let mut across = Across::new();
    for (f, q) in faces.iter().enumerate() {
        for k in 0..q.len() {
            let (a, b) = (q[k], q[(k + 1) % q.len()]);
            across.entry((a.min(b), a.max(b))).or_default().push(f);
        }
    }
    across
}

impl Quads<'_> {
    /// Faces turned against the surface, folded back over a neighbour, or passing through another face, among `ring`.
    fn defects(&self, faces: &[&[u32]], grid: &FaceGrid, across: &Across, ring: &[usize], normal: &dyn Fn(V3) -> V3, edge_length: f64) -> [usize; 3] {
        let positions = &self.positions;
        let area = |f: usize| {
            let q = faces[f];
            (0..q.len()).fold([0.0; 3], |s, k| add(s, cross(positions[q[k] as usize], positions[q[(k + 1) % q.len()] as usize])))
        };
        let (mut flips, mut folds) = (0, 0);
        for &f in ring {
            let q = faces[f];
            let middle = mul(q.iter().fold([0.0; 3], |s, &j| add(s, positions[j as usize])), 1.0 / q.len() as f64);
            flips += (dot(area(f), normal(middle)) < 0.0) as usize;
            let mine = unit(area(f));
            for k in 0..q.len() {
                let (a, b) = (q[k], q[(k + 1) % q.len()]);
                if let Some(&g) = across[&(a.min(b), a.max(b))].iter().find(|&&g| g != f) {
                    folds += (dot(mine, unit(area(g))) < FOLD_COS) as usize;
                }
            }
        }
        let moved = |f: usize| {
            let mut p = [[0.0; 3]; 4];
            for (slot, &j) in p.iter_mut().zip(faces[f]) {
                *slot = positions[j as usize];
            }
            (p, faces[f].len())
        };
        let mut crossing = 0;
        for &f in ring {
            let (corners, n) = moved(f);
            let mine: Vec<[u32; 3]> = (1..n - 1).map(|k| [faces[f][0], faces[f][k], faces[f][k + 1]]).collect();
            let mut others = grid.near(&corners[..n], 2.0 * edge_length);
            others.sort_unstable();
            others.dedup();
            for g in others {
                let g = g as usize;
                if g == f {
                    continue;
                }
                let theirs: Vec<[u32; 3]> = (1..faces[g].len() - 1).map(|k| [faces[g][0], faces[g][k], faces[g][k + 1]]).collect();
                let hit = mine.iter().any(|a| theirs.iter().any(|b| !a.iter().any(|j| b.contains(j)) && triangles_cross(a.map(|j| positions[j as usize]), b.map(|j| positions[j as usize]))));
                crossing += hit as usize;
            }
        }
        [flips, folds, crossing]
    }

    /// How bad the fill of patch `p` and the faces about it are: defects count far more than squinting corners.
    fn judge(&self, p: usize, normal: &dyn Fn(V3) -> V3, edge_length: f64) -> f64 {
        let faces: Vec<&[u32]> = self.quads.iter().map(|q| &q[..]).collect();
        let (first, end, _) = self.spans[p];
        let touching: std::collections::HashSet<u32> = faces[first..end].iter().flat_map(|q| q.iter().copied()).collect();
        let ring: Vec<usize> = (0..faces.len()).filter(|&f| (first..end).contains(&f) || faces[f].iter().any(|j| touching.contains(j))).collect();
        let across = faces_across(&faces);
        let grid = FaceGrid::new(&self.positions, &faces, 4.0 * edge_length);
        let defects = self.defects(&faces, &grid, &across, &ring, normal, edge_length).iter().sum::<usize>();
        let squinting = self.quads[first..end].iter().filter(|q| (0..4).any(|k| {
            let [at, next, last] = [k, k + 1, k + 3].map(|j| self.positions[q[j % 4] as usize]);
            !(30.0..=150.0).contains(&dot(unit(sub(next, at)), unit(sub(last, at))).clamp(-1.0, 1.0).acos().to_degrees())
        })).count();
        100.0 * defects as f64 + squinting as f64
    }

    /// The patches that own a face turned over, folded or passing through another, with how many such faces, worst first.
    fn defective_patches(&self, normal: &dyn Fn(V3) -> V3, edge_length: f64) -> Vec<(usize, usize)> {
        let faces: Vec<&[u32]> = self.quads.iter().map(|q| &q[..]).collect();
        let across = faces_across(&faces);
        let grid = FaceGrid::new(&self.positions, &faces, 4.0 * edge_length);
        let mut count = vec![0usize; self.spans.len()];
        for f in 0..faces.len() {
            if self.defects(&faces, &grid, &across, &[f], normal, edge_length).iter().sum::<usize>() > 0 {
                let patch = self.spans.partition_point(|s| s.1 <= f);
                if let Some(c) = count.get_mut(patch) {
                    *c += 1;
                }
            }
        }
        let mut out: Vec<(usize, usize)> = count.into_iter().enumerate().filter(|&(_, c)| c > 0).collect();
        out.sort_by(|a, b| b.1.cmp(&a.1));
        out
    }

    /// Puts `candidate` in place of the fill of patch `p`: the points from `points` on, its quads, and its border points.
    fn install(&mut self, p: usize, owner: usize, points: usize, border: &[u32], candidate: &Candidate) {
        let (first, end, _) = self.spans[p];
        self.positions.truncate(points);
        self.positions.extend_from_slice(&candidate.points);
        self.owner.truncate(points);
        self.owner.resize(self.positions.len(), owner);
        self.quads.splice(first..end, candidate.quads.iter().copied());
        self.spans[p] = (first, first + candidate.quads.len(), candidate.way);
        for (&i, &at) in border.iter().zip(&candidate.border) {
            self.positions[i as usize] = at;
        }
    }

    /// Fills patches that ended up with turned, folded or crossing faces again, in the other ways there are (no wedge, a
    /// wedge elsewhere or of another width, moved corners), keeping what leaves the faces about them in best order after
    /// smoothing that patch alone. The border points stay, so patches still meet. `rails` are the real arcs. Returns
    /// how many patches were filled again.
    pub fn repair(&mut self, rails: &[usize], rounds: usize, normal: &dyn Fn(V3) -> V3, off: &dyn Fn(V3) -> f64, entering: &dyn Fn(usize)) -> usize {
        if self.tris > 0.0 || self.redo.borders.len() != self.spans.len() || self.owner.len() != self.positions.len() {
            return 0;
        }
        let edge_length = {
            let (sum, count) = self.quads.iter().flat_map(|q| (0..4).map(move |k| (q[k], q[(k + 1) % 4]))).fold((0.0, 0usize), |(s, c), (a, b)| (s + len(sub(self.positions[a as usize], self.positions[b as usize])), c + 1));
            sum / count.max(1) as f64
        };
        // The ends of every arc keep their place while a patch is smoothed; the points between slide along real arcs.
        let mut fixed = vec![false; self.positions.len()];
        for arc in &self.arcs {
            fixed[arc[0] as usize] = true;
            fixed[arc[arc.len() - 1] as usize] = true;
        }
        let diag = std::env::var_os("GEODE_REPAIR_DIAG").is_some();
        if diag {
            eprintln!("REPAIR totals before (flips, folds, crossing) {:?}", self.totals(normal, edge_length));
        }
        let mut redone = 0;
        for _ in 0..3 {
            let bad = self.defective_patches(normal, edge_length);
            if std::env::var_os("GEODE_REPAIR_DIAG").is_some() {
                eprintln!("REPAIR defective patches {}: {:?}", bad.len(), &bad[..bad.len().min(12)]);
            }
            let before = redone;
            for (p, _) in bad {
                redone += self.redo_patch(p, rails, &fixed, rounds, normal, off, entering, edge_length) as usize;
            }
            if redone == before {
                break;
            }
        }
        if diag {
            eprintln!("REPAIR totals after {:?}", self.totals(normal, edge_length));
        }
        self.compact();
        redone
    }

    fn redo_patch(&mut self, p: usize, rails: &[usize], fixed: &[bool], rounds: usize, normal: &dyn Fn(V3) -> V3, off: &dyn Fn(V3) -> f64, entering: &dyn Fn(usize), edge_length: f64) -> bool {
        let (first, end, way) = self.spans[p];
        let sides = self.redo.borders[p].clone();
        let n = sides.len();
        let mut around: Vec<Vec<u32>> = vec![Vec::new(); self.positions.len()];
        for (f, q) in self.quads.iter().enumerate() {
            q.iter().for_each(|&j| around[j as usize].push(f as u32));
        }
        // The faces of the patch, then two rings of faces about them: trying a fill smooths and judges only these.
        let mut region: Vec<usize> = (first..end).collect();
        let mut taken: std::collections::HashSet<usize> = region.iter().copied().collect();
        let mut frontier = region.clone();
        for _ in 0..2 {
            let mut next = Vec::new();
            for &f in &frontier {
                for &j in &self.quads[f] {
                    for &g in &around[j as usize] {
                        if taken.insert(g as usize) {
                            next.push(g as usize);
                        }
                    }
                }
            }
            region.extend(&next);
            frontier = next;
        }
        // Faces of other patches that pass close by, though they share no point, can be crossed too.
        let reach = 3.0 * edge_length;
        let faces_at = |q: &[u32; 4]| q.map(|j| self.positions[j as usize]);
        let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
        for &f in &region {
            for c in faces_at(&self.quads[f]) {
                for k in 0..3 {
                    low[k] = low[k].min(c[k] - reach);
                    high[k] = high[k].max(c[k] + reach);
                }
            }
        }
        for f in 0..self.quads.len() {
            if !taken.contains(&f) {
                let middle = mul(faces_at(&self.quads[f]).iter().fold([0.0; 3], |s, &c| add(s, c)), 0.25);
                if (0..3).all(|k| low[k] <= middle[k] && middle[k] <= high[k]) {
                    region.push(f);
                }
            }
        }
        let mut back: Vec<u32> = Vec::new();
        let mut local: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let mut quads = Vec::new();
        for &f in &region {
            let mut q = self.quads[f];
            for j in q.iter_mut() {
                let old = *j;
                *j = *local.entry(old).or_insert_with(|| {
                    back.push(old);
                    back.len() as u32 - 1
                });
            }
            quads.push(q);
        }
        let mut arcs = Vec::new();
        let mut lines = Vec::new();
        for &a in &self.redo.arcs[p] {
            if rails.contains(&a) && self.arcs[a].iter().all(|j| local.contains_key(j)) {
                arcs.push(self.arcs[a].iter().map(|j| local[j]).collect());
                lines.push(self.lines[a].clone());
            }
        }
        let patch_rails: Vec<usize> = (0..arcs.len()).collect();
        let side_ids: Vec<Vec<u32>> = sides.iter().map(|s| s.iter().map(|j| local[j]).collect()).collect();
        // Border points that are not fixed move when the patch is smoothed.
        let mut border_main: Vec<u32> = sides.iter().flat_map(|s| s.iter().copied()).filter(|&i| !fixed[i as usize]).collect();
        border_main.sort_unstable();
        border_main.dedup();
        let border: Vec<u32> = border_main.iter().map(|j| local[j]).collect();
        let sub_points = back.len();
        let mut sub = Quads {
            positions: back.iter().map(|&j| self.positions[j as usize]).collect(),
            quads,
            triangles: Vec::new(),
            tris: 0.0,
            ending: false,
            depth: 0,
            spans: vec![(0, end - first, way)],
            owner: back.iter().map(|&j| self.owner[j as usize]).collect(),
            arcs,
            lines,
            redo: Redo { borders: vec![side_ids.clone()], arcs: Vec::new(), variant: None },
            project: self.project,
            normal: None,
            whole: false,
            tiled: Vec::new(), prefetched: None,
        };
        let now = sub.judge(0, normal, edge_length);
        if now < 100.0 {
            return false;
        }
        let border_at = |q: &Self| border.iter().map(|&i| q.positions[i as usize]).collect::<Vec<V3>>();
        let original = Candidate { quads: sub.quads[..end - first].to_vec(), points: Vec::new(), border: border_at(&sub), way };
        let mut variants = vec![Variant { plain: true, ..Default::default() }, Variant { moved: true, ..Default::default() }];
        if n == 3 || n == 4 {
            for corner in 0..2 {
                for skip in 0..4 {
                    variants.push(Variant { wide: true, corner, skip, ..Default::default() });
                }
            }
        }
        let mut best = (now, None::<Candidate>);
        for variant in variants {
            sub.install(0, p, sub_points, &border, &original);
            let mark = sub.quads.len();
            sub.redo.variant = Some(variant);
            sub.depth = 0;
            sub.ending = false;
            let made = sub.patch(&side_ids);
            sub.redo.variant = None;
            let quads = sub.quads.split_off(mark);
            let fresh = Candidate { quads, points: sub.positions[sub_points..].to_vec(), border: border_at(&sub), way: made };
            sub.install(0, p, sub_points, &border, &fresh);
            let mut pinned = vec![true; sub.positions.len()];
            pinned[sub_points..].fill(false);
            border.iter().for_each(|&i| pinned[i as usize] = false);
            sub.smooth(&pinned, &patch_rails, rounds, true, normal, off, entering);
            let judged = sub.judge(0, normal, edge_length);
            if std::env::var_os("GEODE_REPAIR_DIAG").is_some() {
                eprintln!("REPAIR patch {p} sides {n} now {now} variant corner {} skip {} plain {} moved {} -> {judged} ({} quads)", variant.corner, variant.skip, variant.plain, variant.moved, sub.spans[0].1);
            }
            if judged < best.0 {
                let (_, end, way) = sub.spans[0];
                best = (judged, Some(Candidate { quads: sub.quads[..end].to_vec(), points: sub.positions[sub_points..].to_vec(), border: border_at(&sub), way }));
            }
            if best.0 < 1.0 {
                break;
            }
        }
        let Some(chosen) = best.1 else { return false };
        let points = self.positions.len();
        let to_main = |l: u32| if (l as usize) < back.len() { back[l as usize] } else { points as u32 + l - back.len() as u32 };
        let chosen = Candidate { quads: chosen.quads.iter().map(|q| q.map(to_main)).collect(), points: chosen.points, border: chosen.border, way: chosen.way };
        self.install(p, p, points, &border_main, &chosen);
        let after = self.spans[p].1;
        for later in p + 1..self.spans.len() {
            self.spans[later].0 = self.spans[later].0 + after - end;
            self.spans[later].1 = self.spans[later].1 + after - end;
        }
        true
    }

    /// Turned faces, folded edges (each from both sides) and crossing faces (each from both sides), for the diagnostics.
    fn totals(&self, normal: &dyn Fn(V3) -> V3, edge_length: f64) -> [usize; 3] {
        let faces: Vec<&[u32]> = self.quads.iter().map(|q| &q[..]).collect();
        let across = faces_across(&faces);
        let grid = FaceGrid::new(&self.positions, &faces, 4.0 * edge_length);
        let all: Vec<usize> = (0..faces.len()).collect();
        self.defects(&faces, &grid, &across, &all, normal, edge_length)
    }

    /// Drops the points no face or arc uses any more.
    fn compact(&mut self) {
        let mut used = vec![false; self.positions.len()];
        let faces = self.quads.iter().flat_map(|q| q.iter()).chain(self.triangles.iter().flat_map(|t| t.iter())).chain(self.arcs.iter().flatten());
        faces.for_each(|&i| used[i as usize] = true);
        let mut new = vec![0u32; used.len()];
        let mut count = 0;
        for (i, &u) in used.iter().enumerate() {
            new[i] = count;
            count += u as u32;
        }
        let keep = |v: &mut Vec<V3>| {
            let mut i = 0;
            v.retain(|_| (used[i], i += 1).0);
        };
        keep(&mut self.positions);
        let mut i = 0;
        self.owner.retain(|_| (used[i], i += 1).0);
        self.quads.iter_mut().for_each(|q| q.iter_mut().for_each(|j| *j = new[*j as usize]));
        self.triangles.iter_mut().for_each(|t| t.iter_mut().for_each(|j| *j = new[*j as usize]));
        self.arcs.iter_mut().for_each(|a| a.iter_mut().for_each(|j| *j = new[*j as usize]));
        self.redo.borders.iter_mut().flatten().for_each(|side| side.iter_mut().for_each(|j| *j = new[*j as usize]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn smoothing_leaves_pinned_points_and_straightens_the_rest() {
        // Two by two quads with the middle point pushed aside.
        let flat = |p: V3| [p[0], p[1], 0.0];
        let positions = (0..9).map(|i| if i == 4 { [1.7, 1.2, 0.0] } else { [(i % 3) as f64, (i / 3) as f64, 0.0] }).collect();
        let quads = [0, 1, 3, 4].map(|a| [a, a + 1, a + 4, a + 3]).to_vec();
        let mut out = Quads { positions, quads, triangles: Vec::new(), tris: 0.0, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), arcs: Vec::new(), lines: Vec::new(), redo: Default::default(), project: &flat, normal: None, whole: false, tiled: Vec::new(), prefetched: None };
        let before = out.positions.clone();
        let mut pinned = [false; 9];
        pinned[4] = true;
        let up = |_| [0.0, 0.0, 1.0];
        let level = |p: V3| p[2].abs();
        out.smooth(&pinned, &[], 40, false, &up, &level, &|_| {});
        assert_eq!(out.positions, before);
        out.smooth(&[false; 9], &[], 40, false, &up, &level, &|_| {});
        // Settling stops at STILL of the spacing.
        assert!(len(sub(out.positions[4], [1.0, 1.0, 0.0])) < 0.02);
        assert!((0..9).all(|i| i == 4 || out.positions[i] == before[i]));
    }

    #[test]
    fn fixing_untangles_and_slides_along_rails() {
        let flat = |p: V3| [p[0], p[1], 0.0];
        let up = |_| [0.0, 0.0, 1.0];
        // The middle point of two by two quads far outside them, and an uneven point on the straight bottom side.
        let positions = (0..9).map(|i| match i {
            4 => [2.6, 2.4, 0.0],
            1 => [1.7, 0.0, 0.0],
            _ => [(i % 3) as f64, (i / 3) as f64, 0.0],
        }).collect();
        let quads = [0, 1, 3, 4].map(|a| [a, a + 1, a + 4, a + 3]).to_vec();
        let mut out = Quads { positions, quads, triangles: Vec::new(), tris: 0.0, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), arcs: vec![vec![0, 1, 2]], lines: vec![vec![[0.0; 3], [2.0, 0.0, 0.0]]], redo: Default::default(), project: &flat, normal: None, whole: false, tiled: Vec::new(), prefetched: None };
        let mut pinned = [false; 9];
        pinned[..3].fill(true);
        out.smooth(&pinned, &[0], 60, true, &up, &|p| p[2].abs(), &|_| {});
        assert!(out.positions[1][1] == 0.0 && (out.positions[1][0] - 1.0).abs() < 0.05, "{:?}", out.positions[1]);
        assert!(len(sub(out.positions[4], [1.0, 1.0, 0.0])) < 0.05, "{:?}", out.positions[4]);
    }

    #[test]
    fn spokes_split_every_side() {
        for s in [vec![4, 6, 8], vec![6, 4, 8, 6, 4], vec![4, 6, 8, 4, 6, 8]] {
            let (x, n) = (spokes(&s), s.len());
            for i in 0..n {
                assert_eq!(x[(i + n - 1) % n] + x[(i + 1) % n], s[i], "{s:?} {x:?}");
            }
        }
    }

    /// A flat patch with sides of these segment counts, filled: manifold, no quad with a point twice, and open exactly
    /// along the border segments, each once.
    fn check_patch(counts: &[usize], tris: f64) -> usize {
        let n = counts.len();
        let corners: Vec<V3> = (0..n).map(|k| {
            let a = k as f64 / n as f64 * std::f64::consts::TAU;
            [a.cos(), a.sin(), 0.0]
        }).collect();
        check_corners(&corners, counts, tris).0
    }

    fn check_corners(corners: &[V3], counts: &[usize], tris: f64) -> (usize, usize) {
        let flat = |p: V3| p;
        let mut out = Quads { positions: Vec::new(), quads: Vec::new(), triangles: Vec::new(), tris, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), arcs: Vec::new(), lines: Vec::new(), redo: Default::default(), project: &flat, normal: None, whole: false, tiled: Vec::new(), prefetched: None };
        let (n, total) = (counts.len(), counts.iter().sum::<usize>());
        let corner = |k: usize| corners[k % n];
        for k in 0..n {
            for i in 0..counts[k] {
                out.point(along(&[corner(k), corner(k + 1)], i as f64 / counts[k] as f64));
            }
        }
        let mut from = 0;
        let sides: Vec<Vec<u32>> = counts.iter().map(|&c| {
            let side = (from..=from + c).map(|i| (i % total) as u32).collect();
            from += c;
            side
        }).collect();
        let way = out.patch(&sides).expect("an even border");
        // On a flat convex shape, grids and transitions turn no quad over.
        if way < 2 && counts.iter().all(|&c| c <= 12) && n == 4 {
            for q in &out.quads {
                let [a, b, c, d] = q.map(|i| out.positions[i as usize]);
                let (u, w) = (sub(c, a), sub(d, b));
                assert!(u[0] * w[1] - u[1] * w[0] > 0.0, "{counts:?}: {q:?}");
            }
        }
        let mut walked: HashMap<(u32, u32), i32> = HashMap::new();
        for q in out.quads.iter().map(|q| &q[..]).chain(out.triangles.iter().map(|t| &t[..])) {
            for k in 0..q.len() {
                assert!(!q[k + 1..].contains(&q[k]), "{counts:?}: {q:?}");
                *walked.entry((q[k], q[(k + 1) % q.len()])).or_default() += 1;
            }
        }
        assert!(walked.values().all(|&n| n == 1), "{counts:?}");
        let mut open: Vec<(u32, u32)> = walked.keys().copied().filter(|&(a, b)| !walked.contains_key(&(b, a))).collect();
        open.sort();
        let border: Vec<(u32, u32)> = (0..total as u32).map(|i| (i, (i + 1) % total as u32)).collect();
        assert_eq!(open, border, "{counts:?}");
        // Wedges and what they leave turn no quad over on a flat convex shape either: the corners are walked in the
        // direction the quads run.
        let walk = (0..n).map(|k| {
            let (a, b) = (corners[k], corners[(k + 1) % n]);
            a[0] * b[1] - a[1] * b[0]
        }).sum::<f64>();
        if way == 3 {
            for q in &out.quads {
                let [a, b, c, d] = q.map(|i| out.positions[i as usize]);
                let (u, w) = (sub(c, a), sub(d, b));
                assert!((u[0] * w[1] - u[1] * w[0]) * walk > 0.0, "{counts:?}: {q:?}");
            }
        }
        (out.triangles.len(), way)
    }

    #[test]
    fn every_even_border_fills() {
        // Four sides: all counts up to 12, odd ones too as long as the total is even.
        for a in 1..=12 {
            for b in 1..=12 {
                for c in 1..=12 {
                    for d in 1..=12 {
                        if (a + b + c + d) % 2 == 0 {
                            check_patch(&[a, b, c, d], 0.0);
                        check_patch(&[a, b, c, d], 1.0);
                        }
                    }
                }
            }
        }
        // Transitions, both ways at once, and shapes too flat for them or for the split from the middle.
        assert!(transitions([12, 8, 4, 4], false).is_some() && transitions([40, 2, 2, 2], false).is_none());
        for counts in [vec![4, 4, 46, 6, 28, 14, 36], vec![3, 1, 3, 1, 3, 1, 2], vec![40, 2, 2, 2], vec![2, 2, 20], vec![2, 30, 2, 2, 2], vec![4, 6], vec![8], vec![2, 2, 2, 2, 2, 2, 2], vec![4, 6, 8]] {
            check_patch(&counts, 0.0);
            check_patch(&counts, 1.0);
        }
        // A surplus line each way ends in one triangle each; too large a difference, or none allowed, stays all quads.
        assert_eq!([check_patch(&[8, 6, 6, 6], 0.5), check_patch(&[8, 8, 6, 6], 0.5), check_patch(&[20, 6, 6, 6], 0.5), check_patch(&[8, 6, 6, 6], 0.0)], [2, 4, 0, 0]);
    }

    /// The quads `patch` makes for four flat corners, none folded or turned over (`tile::judge::bad`), and the way.
    fn four_unfolded(corners: [[f64; 2]; 4], counts: [usize; 4]) -> (usize, usize) {
        let corners: Vec<V3> = corners.iter().map(|c| [c[0], c[1], 0.0]).collect();
        let flat = |p: V3| p;
        let mut out = Quads { positions: Vec::new(), quads: Vec::new(), triangles: Vec::new(), tris: 0.0, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), arcs: Vec::new(), lines: Vec::new(), redo: Default::default(), project: &flat, normal: None, whole: false, tiled: Vec::new(), prefetched: None };
        let total: usize = counts.iter().sum();
        for k in 0..4 {
            for i in 0..counts[k] {
                out.point(along(&[corners[k], corners[(k + 1) % 4]], i as f64 / counts[k] as f64));
            }
        }
        let mut from = 0;
        let sides: Vec<Vec<u32>> = counts.iter().map(|&c| {
            let side = (from..=from + c).map(|i| (i % total) as u32).collect();
            from += c;
            side
        }).collect();
        let way = out.patch(&sides).expect("an even border");
        for q in &out.quads {
            let ps = q.map(|i| out.positions[i as usize]);
            assert!(!tile::judge::bad(ps, [0.0, 0.0, 1.0]), "{counts:?}: {ps:?}");
        }
        (out.quads.len(), way)
    }

    #[test]
    fn a_kite_fills_without_folds_and_a_two_row_strip_spreads_its_rows() {
        // A kite: the two long sides meet at a corner, both pairs of opposite sides differ.
        let (_, way) = four_unfolded([[0.0, 0.0], [8.0, 0.0], [8.0, 2.0], [2.0, 8.0]], [8, 2, 4, 8]);
        assert!(way <= 2, "{way}");
        let (_, way) = four_unfolded([[0.0, 0.0], [6.0, 0.0], [6.0, 4.0], [4.0, 6.0]], [6, 4, 2, 6]);
        assert!(way <= 2, "{way}");
        // A strip two rows high, 14 segments on one long side and 10 on the other: one unit of three-to-one per row.
        assert_eq!(plan([14, 2, 10, 2], Rows::Spread, None), Some((0, vec![12, 10])));
        assert_eq!(plan([14, 2, 10, 2], Rows::Stacked, None), Some((0, vec![10])));
        let (quads, way) = four_unfolded([[0.0, 0.0], [14.0, 0.0], [12.0, 2.0], [2.0, 2.0]], [14, 2, 10, 2]);
        assert_eq!(way, 1);
        // Stacked: a row of 10 quads with two units of four in place of one each, then 10 quads; spread: rows of 12
        // and 10 quads with one such unit each. Whichever comes out squarer is taken.
        assert!(quads == 10 + 6 + 10 || quads == 12 + 3 + 10 + 3, "{quads}");
        // A trapezoid narrowing 16 to 2 over 10 rows narrows row by row, not all at once.
        let rows = spread_rows(16, 2, 10).expect("fits");
        assert!(rows.len() >= 6 && rows.windows(2).all(|w| w[0] - w[1] <= 4), "{rows:?}");
        four_unfolded([[0.0, 0.0], [16.0, 0.0], [9.0, 10.0], [7.0, 10.0]], [16, 10, 2, 10]);
        // The counts these plans take are the ones `transitions` takes: `solve` sees no difference.
        for a in 1..=10 {
            for b in 1..=10 {
                for c in 1..=10 {
                    for d in 1..=10 {
                        let s = [a, b, c, d];
                        assert_eq!(plan(s, Rows::Spread, None).is_some(), transitions(s, false).is_some(), "{s:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn sharp_corners_get_wedges() {
        // Thin triangles (equal legs, unequal legs, a flat obtuse one) and quadrilaterals with a sharp corner.
        let shapes: Vec<(Vec<V3>, Vec<usize>)> = vec![
            (vec![[0.0, 0.0, 0.0], [10.0, 1.5, 0.0], [10.0, -1.5, 0.0]], vec![10, 4, 10]),
            (vec![[0.0, 0.0, 0.0], [10.0, 1.5, 0.0], [6.0, -0.9, 0.0]], vec![10, 6, 6]),
            (vec![[0.0, 0.0, 0.0], [26.0, 2.0, 0.0], [12.0, 5.0, 0.0]], vec![26, 12, 16]),
            (vec![[0.0, 0.0, 0.0], [12.0, 1.0, 0.0], [12.0, 4.0, 0.0], [3.0, 2.0, 0.0]], vec![12, 4, 10, 4]),
            (vec![[0.0, 0.0, 0.0], [12.0, 1.0, 0.0], [14.0, 6.0, 0.0], [6.0, 5.0, 0.0]], vec![12, 6, 8, 8]),
            (vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0], [20.0, 2.0, 0.0], [4.0, 1.0, 0.0]], vec![20, 2, 16, 4]),
        ];
        for (corners, counts) in &shapes {
            let (_, way) = check_corners(corners, counts, 0.0);
            assert_eq!(way, 3, "{counts:?}");
        }
        let widths = ladder_widths(10, 8).expect("fits");
        assert!(widths[0] == 10 && widths[7] == 2 && widths.windows(2).all(|w| w[1] <= w[0] && 3 * w[1] >= w[0]), "{widths:?}");
        assert!(ladder_widths(4, 2).is_some() && ladder_widths(8, 2).is_none() && ladder_widths(3, 4).is_none());
    }

    #[test]
    fn a_flat_triangle_and_square_fill_without_cracks() {
        for corners in [3, 4, 5] {
            let v: Vec<V3> = (0..corners).map(|k| {
                let a = k as f64 / corners as f64 * std::f64::consts::TAU;
                [a.cos(), a.sin(), 0.0]
            }).collect();
            let arcs: Vec<Vec<u32>> = (0..corners as u32).map(|k| vec![k, (k + 1) % corners as u32]).collect();
            let patch: Patch = (0..corners).map(|k| vec![(k, false)]).collect();
            let same = |p| p;
            let (out, filled) = fill(&v, &arcs, &[patch], 0.2, 0.0, &same, None, &[], &|_| {}, &|_| {});
            assert_eq!(filled, [true], "{corners}");
            let mut sides: HashMap<(u32, u32), i32> = HashMap::new();
            for q in &out.quads {
                for k in 0..4 {
                    let (a, b) = (q[k], q[(k + 1) % 4]);
                    *sides.entry((a, b)).or_default() += 1;
                }
            }
            // Every inner side is walked once each way; only the outline is one-way.
            assert!(sides.values().all(|&n| n == 1), "{corners}");
            let outline = sides.keys().filter(|&&(a, b)| !sides.contains_key(&(b, a))).count();
            assert!(outline % 2 == 0 && outline >= 2 * corners, "{corners}: {outline}");
        }
    }
}
