//! Short sides with one segment (`GEODE_SHORT_ODD=1`; 2 also prints every patch judged). The count solver gives every side
//! an even count, so a side about one wanted edge long gets two half-length segments. Here an arc that is a whole side
//! somewhere and shorter than `SHORT` wanted segments may take one segment instead. One segment turns the totals of the
//! patches on both sides odd, so the arcs are taken in sets that leave every patch even (chains and rings of short sides:
//! a strip with both ends short keeps its total); a patch whose fill gets worse vetoes its arcs, and the set is chosen again
//! without them.

use super::*;
use rayon::prelude::*;

/// How `GEODE_SHORT_ODD` is set (read once): 0 off, 1 on, 2 on and every judged patch printed.
pub(super) fn level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| std::env::var("GEODE_SHORT_ODD").ok().and_then(|s| s.parse().ok()).unwrap_or(0))
}

pub(super) fn on() -> bool {
    level() > 0
}

/// A patch's fill, judged after a short settle: quads bad (folded, turned, or a corner outside 30..150 degrees), irregular
/// points (border points against their usual count, inside ones against four), the shortest edge over the wanted one,
/// mean squareness, and the triangles with their smallest angle (degrees).
#[derive(Clone, Copy, Debug)]
pub(super) struct Grade {
    pub bad: usize,
    pub irregular: usize,
    pub short: f64,
    pub score: f64,
    pub triangles: usize,
    pub tri_angle: f64,
}

/// What one irregular point costs in mean squareness, when two fills of a patch are compared.
const IRREGULAR_COST: f64 = 0.02;

impl Grade {
    /// Mean squareness less the irregular points' cost.
    fn value(&self) -> f64 {
        self.score - IRREGULAR_COST * self.irregular as f64
    }

    /// Whether `self` (the fill with one-segment sides) is no worse than `even` (the fill with the even counts): no more
    /// bad quads, no more irregular points (squareness alone prefers rhombs in a zigzag to thin quads in rows), and no
    /// lower `value`.
    fn no_worse(&self, even: &Grade) -> bool {
        self.triangles == 0 && self.bad <= even.bad && self.irregular <= even.irregular && self.value() >= even.value() - 1e-9
    }

    /// Whether `self` (a fill with one triangle) beats `even` clearly: no more bad quads, fewer irregular points (the
    /// user's flow ratings follow the irregular count best), a triangle with no angle under 30 degrees, no lower `value`, and
    /// its shortest edge `TRI_SHORT_GAIN` times as long or `TRI_IRREGULAR_GAIN` irregular points fewer.
    fn clear_win(&self, even: &Grade) -> bool {
        self.triangles == 1 && self.bad <= even.bad && self.irregular < even.irregular && self.tri_angle >= 30.0 && self.value() >= even.value() - 1e-9
            && (self.short >= TRI_SHORT_GAIN * even.short || self.irregular + TRI_IRREGULAR_GAIN <= even.irregular)
    }
}

/// The high bar for a triangle (`Grade::clear_win`).
const TRI_SHORT_GAIN: f64 = 1.5;
const TRI_IRREGULAR_GAIN: usize = 2;

/// `one` (patch `p` filled alone; `sides` its sides in the ids `one.border` maps from) judged as `Grade` says.
pub(super) fn grade(one: &Alone, sides: &[Vec<u32>], target: f64, project: &(dyn Fn(V3) -> V3 + Sync), normal: Option<&(dyn Fn(V3) -> V3 + Sync)>, p: usize) -> Grade {
    let n = one.border.len();
    let local: std::collections::HashMap<u32, u32> = one.border.iter().enumerate().map(|(k, &i)| (i, k as u32)).collect();
    let sides: Vec<Vec<u32>> = sides.iter().map(|s| s.iter().map(|i| local[i]).collect()).collect();
    let corners: Vec<usize> = sides.iter().scan(0, |at, s| { let k = *at; *at += s.len() - 1; Some(k) }).collect();
    let mut points = one.positions.clone();
    let at = |k: usize| points[k % n];
    let middle = mul((0..n).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / n as f64);
    let up = unit((0..n).fold([0.0; 3], |s, k| add(s, cross(sub(at(k), middle), sub(at(k + 1), middle)))));
    let spacing = (0..n).map(|k| len(sub(at(k + 1), at(k)))).sum::<f64>() / n as f64;
    let usual = tile::obj::usual_of(&points[..n], &corners, up, sides.len() <= 4);
    // A flat settle: no projection to the surface, one facing for the whole patch (the patches tried are small; projecting
    // each round cost most of the trials).
    let _ = (project, normal, p);
    let facing = |_: V3| up;
    tile::judge::relax(&mut points, &one.quads, n, spacing, 20, &|x: V3| x, &facing);
    let corner_angles = |f: &[u32]| (0..f.len()).map(|k| {
        let [a, b, c] = [k, k + 1, k + f.len() - 1].map(|j| points[f[j % f.len()] as usize]);
        dot(unit(sub(b, a)), unit(sub(c, a))).clamp(-1.0, 1.0).acos().to_degrees()
    }).collect::<Vec<f64>>();
    let bad = one.quads.iter().filter(|q| {
        let ps = q.map(|i| points[i as usize]);
        let centre = mul(ps.iter().fold([0.0; 3], |s, &x| add(s, x)), 0.25);
        tile::judge::bad(ps, facing(centre)) || corner_angles(&q[..]).iter().any(|a| !(30.0..=150.0).contains(a))
    }).count();
    let mut faces = vec![0usize; points.len()];
    let mut shortest = f64::MAX;
    for f in one.quads.iter().map(|q| &q[..]).chain(one.triangles.iter().map(|t| &t[..])) {
        for k in 0..f.len() {
            faces[f[k] as usize] += 1;
            shortest = shortest.min(len(sub(points[f[k] as usize], points[f[(k + 1) % f.len()] as usize])));
        }
    }
    let irregular = (0..points.len()).filter(|&v| faces[v] > 0 && faces[v] != if v < n { usual[v] as usize } else { 4 }).count();
    let score = one.quads.iter().map(|q| tile::judge::squareness(q.map(|i| points[i as usize]))).sum::<f64>() / one.quads.len().max(1) as f64;
    let tri_angle = one.triangles.iter().flat_map(|t| corner_angles(&t[..])).fold(180.0, f64::min);
    Grade { bad, irregular, short: shortest / target, score, triangles: one.triangles.len(), tri_angle }
}

/// The cost of a chain step (`pick`): toggling a short arc in or out of the set, and changing another arc by one segment
/// (plus what that does to its spacing). Chains dearer than `CHAIN_MOST` are not taken.
const STEP_SHORT: f64 = 1.0;
const STEP_OTHER: f64 = 2.0;
const CHAIN_MOST: f64 = 6.0;
/// The most sides and segments of a patch a change may touch (`pick`).
const SMALL_SIDES: usize = 5;
const SMALL_TOTAL: i64 = 24;
/// The most trial fills per patch of the model (`pick`): past it the arcs left keep their two segments.
const FILLS_PER_PATCH: usize = 3;


/// Whether sides of counts `s` are filled by the usual fills (not by moving the corners): an even total, and four sides
/// by a grid with transition rows, three, five and six from the middle (even sides only), unless the searched filler takes
/// the patch (`takes`).
fn fillable_counts(s: &[i64], takes: bool) -> bool {
    if s.iter().any(|&c| c < 1) || s.iter().sum::<i64>() % 2 != 0 {
        return false;
    }
    match s.len() {
        4 => takes || transitions([0, 1, 2, 3].map(|k| s[k] as usize), false).is_some(),
        3 | 5 | 6 => takes || s.iter().all(|c| c % 2 == 0) && penalty(s) == 0.0,
        _ => true,
    }
}

/// The counts `m` (the solver's, every side even) with arcs that are a whole side somewhere and shorter than `SHORT` taken
/// down from 2 segments to 1, one arc at a time, shortest first. One segment turns the totals of the arc's patches odd;
/// each is evened by the cheapest chain to the other or to the open border, of other short arcs taken too or other arcs
/// changed by one segment (a patch the chain passes through gets two odd sides, and must still take the usual fills).
/// The change is kept only when every patch it touches fills no worse than before (`trial` fills the listed patches for
/// given counts and judges them); otherwise the arc keeps its two segments.
#[allow(clippy::too_many_arguments)]
pub(super) fn pick(wanted: &[f64], patches: &[Patch], takes: &[bool], triangles: bool, m: Vec<i64>, trial: &(dyn Fn(&[i64], &[usize]) -> Vec<Option<Grade>> + Sync), note: &dyn Fn(&str)) -> Vec<i64> {
    let count = wanted.len();
    let outside = patches.len();
    let mut single = vec![false; count];
    let mut users: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (p, patch) in patches.iter().enumerate() {
        for side in patch {
            if let [(a, _)] = side.as_slice() {
                single[*a] = true;
            }
            side.iter().for_each(|&(a, _)| users[a].push(p));
        }
    }
    // The patches whose total an arc's count turns odd or even (those using it an odd number of times).
    let ends: Vec<Vec<usize>> = users.iter().map(|list| {
        let set: std::collections::BTreeSet<usize> = list.iter().copied().filter(|&p| list.iter().filter(|&&q| q == p).count() % 2 == 1).collect();
        set.into_iter().collect()
    }).collect();
    // Big patches (many sides or segments) go to the searched filler, slow to try again and again: no change touches them.
    let small: Vec<bool> = patches.iter().map(|patch| patch.len() <= SMALL_SIDES && patch.iter().flatten().map(|&(a, _)| m[a]).sum::<i64>() <= SMALL_TOTAL).collect();
    let candidate: Vec<bool> = (0..count).map(|a| m[a] == 2 && wanted[a] < SHORT && single[a] && ends[a].len() <= 2 && !users[a].is_empty() && users[a].iter().all(|&p| small[p])).collect();
    let mut next: Vec<Vec<(usize, usize)>> = vec![Vec::new(); outside + 1];
    for a in (0..count).filter(|&a| !ends[a].is_empty()) {
        let (x, y) = if let [x, y] = ends[a][..] { (x, y) } else { (ends[a][0], outside) };
        next[x].push((a, y));
        next[y].push((a, x));
    }
    // The way an arc that is not a candidate changes by one: the cheaper for its spacing.
    let other_step = |a: usize| if m[a] > 1 && spacing_cost(m[a] - 1, wanted[a]) <= spacing_cost(m[a] + 1, wanted[a]) { -1 } else { 1 };
    // An arc's count after a chain passes it: a changed arc goes back to the solver's count.
    let toggled = |a: usize, now: &[i64]| if now[a] != m[a] { m[a] } else if candidate[a] { 1 } else { m[a] + other_step(a) };
    let sides_with = |p: usize, now: &[i64], with: &[usize]| -> Vec<i64> {
        patches[p].iter().map(|side| side.iter().map(|&(a, _)| if with.contains(&a) { toggled(a, now) } else { now[a] }).sum()).collect()
    };
    let fills = |p: usize, now: &[i64], with: &[usize]| fillable_counts(&sides_with(p, now, with), takes.get(p).copied().unwrap_or(false));
    // The cheapest chain from odd patch `t` to another odd one or the open border, not through `skip`: its arcs.
    let chain = |t: usize, now: &[i64], skip: usize, avoid: usize| -> Option<Vec<usize>> {
        let odd = |p: usize| now_odd(patches, now, p);
        let mut best: std::collections::HashMap<usize, (f64, Option<(usize, usize)>)> = std::collections::HashMap::from([(t, (0.0, None))]);
        let mut queue = std::collections::BinaryHeap::from([std::cmp::Reverse((0u64, t))]);
        while let Some(std::cmp::Reverse((d, x))) = queue.pop() {
            if f64::from_bits(d) > best[&x].0 {
                continue;
            }
            let came = best[&x].1.map(|b| b.1);
            if x != t && x != avoid && (x == outside || odd(x) && fills(x, now, &[came.unwrap()])) {
                let mut arcs = Vec::new();
                let mut at = x;
                while let Some((y, a)) = best[&at].1 {
                    arcs.push(a);
                    at = y;
                }
                return Some(arcs);
            }
            if x == outside {
                continue;
            }
            for &(a, y) in &next[x] {
                if a == skip || users[a].iter().any(|&p| !small[p]) || !fills(x, now, &came.into_iter().chain([a]).collect::<Vec<usize>>()) {
                    continue;
                }
                let step = if candidate[a] { STEP_SHORT } else if now[a] != m[a] { 0.5 } else {
                    // Never below the short step: a chain must not cycle on an arc the solver left far off its length.
                    (STEP_OTHER + spacing_cost(m[a] + other_step(a), wanted[a]) - spacing_cost(m[a], wanted[a])).max(STEP_SHORT)
                };
                let there = best[&x].0 + step;
                if there <= CHAIN_MOST && best.get(&y).is_none_or(|old| there < old.0) {
                    best.insert(y, (there, Some((x, a))));
                    queue.push(std::cmp::Reverse((there.to_bits(), y)));
                }
            }
        }
        None
    };
    let mut grades: std::collections::HashMap<(usize, Vec<i64>), Option<Grade>> = std::collections::HashMap::new();
    let counts_of = |now: &[i64], p: usize| -> Vec<i64> { patches[p].iter().flatten().map(|&(a, _)| now[a]).collect() };
    let mut now = m.clone();
    let mut order: Vec<usize> = (0..count).filter(|&a| candidate[a]).collect();
    order.sort_by(|&a, &b| wanted[a].total_cmp(&wanted[b]).then(a.cmp(&b)));
    let (mut kept, mut kept_triangle, mut refused, mut no_chain) = (0, 0, 0, 0);
    // The first of `tries` (changes from `now`) whose every touched patch passes (`no_worse`, or `clear_win` where the
    // total is odd), and whether it leaves a triangle. The grades are cached by the patch's counts; the fills a call needs
    // are made in parallel, and none once the budget is spent (`FILLS_PER_PATCH`).
    let (mut trial_seconds, mut trial_fills, mut over_budget) = (0.0f64, 0usize, 0usize);
    let budget = FILLS_PER_PATCH * patches.len();
    let mut judge = |now: &[i64], tries: &[Vec<i64>], a: usize| -> Option<(usize, bool)> {
        // shortcut: a budget in fills, not seconds (the same picks on every machine); odd trials (a triangle) cost far more
        // per fill on Boat01 and the outfit, so the pass stays well over 1.5x the fill there. Upgrade: a real time budget.
        if trial_fills >= budget {
            over_budget += 1;
            return None;
        }
        let touched = |trying: &[i64]| -> Vec<usize> {
            let mut changed: Vec<usize> = (0..count).filter(|&b| trying[b] != now[b]).flat_map(|b| users[b].iter().copied()).collect();
            changed.sort_unstable();
            changed.dedup();
            changed
        };
        let mut jobs: Vec<(&[i64], Vec<usize>)> = Vec::new();
        let mut queued: std::collections::HashSet<(usize, Vec<i64>)> = std::collections::HashSet::new();
        for trying in tries {
            let changed = touched(trying);
            for state in [now, &trying[..]] {
                let need: Vec<usize> = changed.iter().copied().filter(|&p| {
                    let key = (p, counts_of(state, p));
                    !grades.contains_key(&key) && queued.insert(key)
                }).collect();
                if !need.is_empty() {
                    jobs.push((state, need));
                }
            }
        }
        let started = std::time::Instant::now();
        let graded: Vec<Vec<Option<Grade>>> = jobs.par_iter().map(|(state, need)| trial(state, need)).collect();
        trial_seconds += started.elapsed().as_secs_f64();
        for ((state, need), graded) in jobs.iter().zip(graded) {
            trial_fills += need.len();
            for (&p, g) in need.iter().zip(graded) {
                grades.insert((p, counts_of(state, p)), g);
            }
        }
        tries.iter().enumerate().find_map(|(k, trying)| {
            let changed = touched(trying);
            let pass = changed.iter().map(|&p| {
                let (before, after) = (grades[&(p, counts_of(now, p))], grades[&(p, counts_of(trying, p))]);
                let odd = now_odd(patches, trying, p);
                let pass = matches!((after, before), (Some(x), Some(y)) if if odd { x.clear_win(&y) } else { x.no_worse(&y) });
                if level() >= 2 {
                    note(&format!("SHORTODD_PATCH arc={a} length={:.2} patch={p} sides={:?} odd={odd} before={before:?} after={after:?} pass={pass}", wanted[a], sides_with(p, trying, &[])));
                }
                pass
            }).fold(true, |x, y| x && y);
            if !pass {
                return None;
            }
            for &p in &changed {
                let join = |c: Vec<i64>| c.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("-");
                note(&format!("SHORTODD_KEPT arc={a} patch={p} odd={} before={}_{} after={}_{}", now_odd(patches, trying, p), p, join(counts_of(now, p)), p, join(counts_of(trying, p))));
            }
            Some((k, changed.iter().any(|&p| now_odd(patches, trying, p))))
        })
    };
    // First the rings of short sides (a strip whose two ends are short, next to the same along a ring): every short arc
    // taken, the patches left odd paired along chains of short arcs only, which are then put back; what is left falls
    // apart into sets that keep every patch even, each kept when it passes.
    {
        let mut taken: Vec<bool> = candidate.clone();
        let mut short_next: Vec<Vec<(usize, usize)>> = vec![Vec::new(); outside + 1];
        let mut odd = vec![false; outside + 1];
        for a in (0..count).filter(|&a| candidate[a]) {
            let (x, y) = if let [x, y] = ends[a][..] { (x, y) } else if let [x] = ends[a][..] { (x, outside) } else { continue };
            short_next[x].push((a, y));
            short_next[y].push((a, x));
            odd[x] ^= true;
            odd[y] ^= true;
        }
        for t in 0..outside {
            if !odd[t] {
                continue;
            }
            let mut from: std::collections::HashMap<usize, (usize, usize)> = std::collections::HashMap::new();
            let mut queue = std::collections::VecDeque::from([t]);
            let mut goal = None;
            while let Some(x) = queue.pop_front() {
                if x != t && (x == outside || odd[x]) {
                    goal = Some(x);
                    break;
                }
                if x == outside {
                    continue;
                }
                for &(a, y) in &short_next[x] {
                    if y != t && !from.contains_key(&y) {
                        from.insert(y, (x, a));
                        queue.push_back(y);
                    }
                }
            }
            let Some(goal) = goal else { continue };
            odd[t] = false;
            odd[goal] = false;
            let mut at = goal;
            while let Some(&(x, a)) = from.get(&at) {
                taken[a] = !taken[a];
                at = x;
            }
        }
        // The sets: arcs joined through the patches they share.
        let mut set_of: Vec<usize> = (0..count).collect();
        fn root(set_of: &mut [usize], a: usize) -> usize {
            let mut r = a;
            while set_of[r] != r {
                r = set_of[r];
            }
            set_of[a] = r;
            r
        }
        let mut by_patch: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        for a in (0..count).filter(|&a| taken[a]) {
            for &p in &users[a] {
                if let Some(&b) = by_patch.get(&p) {
                    let (ra, rb) = (root(&mut set_of, a), root(&mut set_of, b));
                    set_of[ra.max(rb)] = ra.min(rb);
                } else {
                    by_patch.insert(p, a);
                }
            }
        }
        let mut sets: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
        for a in (0..count).filter(|&a| taken[a]) {
            let r = root(&mut set_of, a);
            sets.entry(r).or_default().push(a);
        }
        for (_, set) in sets {
            let mut trying = now.clone();
            set.iter().for_each(|&a| trying[a] = 1);
            if (0..patches.len()).any(|p| now_odd(patches, &trying, p)) {
                continue;
            }
            if judge(&now, std::slice::from_ref(&trying), set[0]).is_some() {
                now = trying;
                kept += 1;
            } else {
                refused += 1;
            }
        }
    }
    for &a in &order {
        if now[a] != 2 || crate::sdf_quads::stop() {
            continue;
        }
        let mut alone = now.clone();
        alone[a] = 1;
        // First with chains that leave both patches even, then (`triangles`) with a triangle in each patch left odd.
        let mut tries: Vec<Vec<i64>> = Vec::new();
        let mut chained = alone.clone();
        let mut ok = true;
        for &t in &ends[a] {
            if now_odd(patches, &chained, t) {
                match chain(t, &chained, a, usize::MAX) {
                    Some(arcs) => arcs.iter().for_each(|&b| chained[b] = toggled(b, &chained)),
                    None => ok = false,
                }
            }
        }
        if ok && ends[a].iter().all(|&t| !now_odd(patches, &chained, t)) {
            tries.push(chained);
        } else {
            no_chain += 1;
        }
        if triangles {
            // A triangle in one patch and a chain from the other (not to the first), then triangles in both.
            if let [x, y] = ends[a][..] {
                for (keep, even) in [(x, y), (y, x)] {
                    if now_odd(patches, &alone, keep) && now_odd(patches, &alone, even) {
                        if let Some(arcs) = chain(even, &alone, a, keep) {
                            let mut mixed = alone.clone();
                            arcs.iter().for_each(|&b| mixed[b] = toggled(b, &mixed));
                            if now_odd(patches, &mixed, keep) && !now_odd(patches, &mixed, even) {
                                tries.push(mixed);
                            }
                        }
                    }
                }
            }
            if ends[a].iter().any(|&t| now_odd(patches, &alone, t)) {
                tries.push(alone);
            }
        }
        match judge(&now, &tries, a) {
            Some((k, with_triangle)) => {
                now = tries[k].clone();
                kept += 1;
                kept_triangle += with_triangle as usize;
            }
            None => refused += 1,
        }
    }
    let taken = (0..count).filter(|&a| candidate[a] && now[a] == 1).count();
    let others = (0..count).filter(|&a| !candidate[a] && now[a] != m[a]).count();
    note(&format!("SHORTODD candidates={} taken={taken} others_changed={others} kept={kept} with_triangles={kept_triangle} refused={refused} over_budget={over_budget} no_chain={no_chain} odd_patches={} trial_seconds={trial_seconds:.2} trial_fills={trial_fills}", order.len(), (0..patches.len()).filter(|&p| now_odd(patches, &now, p)).count()));
    now
}

fn now_odd(patches: &[Patch], now: &[i64], p: usize) -> bool {
    patches[p].iter().flatten().map(|&(a, _)| now[a]).sum::<i64>() % 2 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two four-sided patches sharing short arc 0, each with a short open side opposite (2 and 5): the three are taken
    /// together when the trials say the patches fill better; a big patch is never tried, and the trials stay in budget.
    #[test]
    fn short_sides_skip_big_patches_and_keep_to_the_budget() {
        let side = |a: usize| vec![(a, true)];
        let small: Vec<Patch> = vec![vec![side(0), side(1), side(2), side(3)], vec![side(0), side(4), side(5), side(6)]];
        let mut big = small.clone();
        big[1].extend([side(7), side(8), side(9)]);
        for patches in [small, big] {
            let count = 10;
            let wanted: Vec<f64> = (0..count).map(|a| if [0, 2, 5].contains(&a) { 0.6 } else { 2.0 }).collect();
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let trial = |now: &[i64], list: &[usize]| -> Vec<Option<Grade>> {
                calls.fetch_add(list.len(), std::sync::atomic::Ordering::Relaxed);
                list.iter().map(|&p| {
                    assert!(patches[p].len() <= SMALL_SIDES, "a big patch tried");
                    let ones = patches[p].iter().flatten().filter(|&&(a, _)| now[a] == 1).count();
                    Some(Grade { bad: 0, irregular: 0, short: 1.0, score: 0.5 + 0.1 * ones as f64, triangles: 0, tri_angle: 180.0 })
                }).collect()
            };
            let got = pick(&wanted, &patches, &[false; 2], true, vec![2; count], &trial, &|_| {});
            assert!(calls.into_inner() <= FILLS_PER_PATCH * patches.len());
            if patches[1].len() == 4 {
                assert_eq!([got[0], got[2], got[5]], [1, 1, 1]);
            } else {
                assert_eq!([got[0], got[5]], [2, 2]);
            }
        }
    }
}
