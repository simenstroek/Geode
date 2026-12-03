//! Spike: fills a patch layout with quads. Neighbouring patches share their border points, so the result is conforming.
//! Four sides become one grid; three, five and six sides are split from the middle into one grid per corner. Unequal
//! opposite sides get rows where three segments become one; whatever is left is one grid with corners moved along the
//! border; more than six sides are cut in two first. So every disk with an even number of border segments is filled.

use super::{V3, add, len, mul, sub};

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

/// Half the segment count of each arc: near `target`, and fillable in as many patches as it finds (annealing). Counts
/// are even, so every patch's total is.
fn solve(target: &[f64], patches: &[Patch]) -> Vec<i64> {
    let mut m: Vec<i64> = target.iter().map(|t| (t.round() as i64).max(1)).collect();
    let mut of = vec![Vec::new(); target.len()];
    for (p, patch) in patches.iter().enumerate() {
        for &(a, _) in patch.iter().flatten() {
            if !of[a].contains(&p) {
                of[a].push(p);
            }
        }
    }
    let sides = |m: &[i64], p: usize| patches[p].iter().map(|side| side.iter().map(|&(a, _)| 2 * m[a]).sum()).collect::<Vec<i64>>();
    let energy = |m: &[i64], a: usize, w: f64| w * of[a].iter().map(|&p| penalty(&sides(m, p))).sum::<f64>() + (m[a] as f64 - target[a]).powi(2) / target[a].max(1.0);
    let mut seed = 0x9e3779b97f4a7c15u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let steps = 4000 * m.len();
    for step in 0..steps {
        let through = step as f64 / steps as f64;
        let (heat, w) = (4.0 * (0.005f64).powf(through), 4.0 + 40.0 * through);
        let a = (random() % m.len() as u64) as usize;
        let was = m[a];
        let before = energy(&m, a, w);
        m[a] = (was + if random() & 1 == 0 { 1 } else { -1 }).max(1);
        let worse = energy(&m, a, w) - before;
        if worse > 0.0 && (random() % 1_000_000) as f64 / 1e6 > (-worse / heat).exp() {
            m[a] = was;
        }
    }
    m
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

/// How to fill four sides of `s` segments (opposite sides differing by even numbers) with transition rows: the quarter
/// turns that bring the longer of an unequal pair to the bottom, and the rows there. None when there is too little
/// height for them.
fn transitions(s: [usize; 4]) -> Option<(usize, Vec<usize>)> {
    if s[0] == s[2] && s[1] == s[3] {
        return Some((0, Vec::new()));
    }
    (0..4).find_map(|turns| {
        let [a, b, c, d] = [0, 1, 2, 3].map(|k| s[(k + turns) % 4]);
        if a <= c || (a - c) % 2 != 0 {
            return None;
        }
        let rows = narrowing(a, c);
        let k = rows.len();
        let fits = if b == d { k <= b } else { k < b.min(d) && transitions([c, b - k, c, d - k]).is_some() };
        fits.then_some((turns, rows))
    })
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

pub struct Quads<'a> {
    pub positions: Vec<V3>,
    pub quads: Vec<[u32; 4]>,
    /// The points along each arc, ends included.
    pub arcs: Vec<Vec<u32>>,
    project: &'a dyn Fn(V3) -> V3,
}

impl Quads<'_> {
    /// Moves every point that is not `pinned` towards its neighbours and back onto the surface, so that lines run
    /// straight through patch borders. Points on the open outline stay too.
    pub fn smooth(&mut self, pinned: &[bool], rounds: usize) {
        let mut near = vec![Vec::new(); self.positions.len()];
        // Ordered: the order of each point's neighbours reaches the last bits of its mean.
        let mut sides = std::collections::BTreeMap::new();
        for q in &self.quads {
            for k in 0..4 {
                let (a, b) = (q[k], q[(k + 1) % 4]);
                *sides.entry((a.min(b), a.max(b))).or_insert(0) += 1;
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
        for _ in 0..rounds {
            self.positions = (0..self.positions.len()).map(|i| {
                let (p, near) = (self.positions[i], &near[i]);
                if held[i] || near.is_empty() {
                    return p;
                }
                let mean = near.iter().fold([0.0; 3], |s, &j| add(s, mul(self.positions[j], 1.0 / near.len() as f64)));
                let reach = near.iter().map(|&j| len(sub(self.positions[j], p))).sum::<f64>() / near.len() as f64;
                let to = (self.project)(add(p, mul(sub(mean, p), 0.5)));
                // A projection that ran off to another surface is not taken.
                if len(sub(to, p)) < reach { to } else { p }
            }).collect();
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

    /// Four sides as `grid` takes them, filled as `transitions` says.
    fn four(&mut self, mut sides: [Vec<u32>; 4], turns: usize, rows: &[usize]) {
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
        let (turns, rows) = transitions(rest).expect("checked by transitions");
        self.four([lower, right[k..].to_vec(), top, left[k..].to_vec()], turns, &rows);
    }

    /// Fills the disk whose sides, in order round it, are these runs of points, and says how: 0 as one grid or split
    /// from the middle, 1 with transition rows, 2 some other way (moved corners, or cut in two). None (and nothing added) only for a border of
    /// fewer than four segments or an odd number of them.
    fn patch(&mut self, sides: &[Vec<u32>]) -> Option<usize> {
        let s: Vec<i64> = sides.iter().map(|s| s.len() as i64 - 1).collect();
        let total = s.iter().sum::<i64>() as usize;
        if total < 4 || total % 2 != 0 {
            return None;
        }
        let n = s.len();
        if n > 6 {
            self.cut(sides);
            return Some(2);
        }
        if n == 4 {
            if let Some((turns, rows)) = transitions([0, 1, 2, 3].map(|k| s[k] as usize)) {
                self.four([sides[0].clone(), sides[1].clone(), reversed(&sides[2]), reversed(&sides[3])], turns, &rows);
                return Some(!rows.is_empty() as usize);
            }
        } else if (3..=6).contains(&n) && penalty(&s) == 0.0 && s.iter().all(|s| s % 2 == 0) {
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
            return Some(0);
        }
        self.moved_corners(sides);
        Some(2)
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
        let filled = [self.patch(&first), self.patch(&second)];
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
pub fn fill<'a>(v: &[V3], arcs: &[Vec<u32>], patches: &[Patch], target: f64, project: &'a dyn Fn(V3) -> V3) -> (Quads<'a>, Vec<bool>) {
    let lines: Vec<Vec<V3>> = arcs.iter().map(|a| a.iter().map(|&i| v[i as usize]).collect()).collect();
    let wanted: Vec<f64> = lines.iter().map(|l| l.windows(2).map(|w| len(sub(w[1], w[0]))).sum::<f64>() / (2.0 * target)).collect();
    let m = solve(&wanted, patches);
    let mut out = Quads { positions: Vec::new(), quads: Vec::new(), arcs: Vec::new(), project };
    let mut ends = std::collections::HashMap::new();
    let points: Vec<Vec<u32>> = arcs.iter().enumerate().map(|(a, arc)| {
        let n = 2 * m[a] as usize;
        let mut end = |out: &mut Quads, id: u32| *ends.entry(id).or_insert_with(|| out.point(v[id as usize]));
        let mut ids = vec![end(&mut out, arc[0])];
        for k in 1..n {
            let p = (project)(along(&lines[a], k as f64 / n as f64));
            ids.push(out.point(p));
        }
        ids.push(end(&mut out, arc[arc.len() - 1]));
        ids
    }).collect();
    let mut ways = [0; 3];
    let filled = patches.iter().map(|patch| {
        let sides: Vec<Vec<u32>> = patch.iter().map(|side| {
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
        }).collect();
        let way = out.patch(&sides);
        way.inspect(|&w| ways[w] += 1);
        way.is_some()
    }).collect();
    eprintln!("  patches as grids or split from the middle {}, with transition rows {}, by moving corners or cutting in two {}", ways[0], ways[1], ways[2]);
    out.arcs = points;
    (out, filled)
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
        let mut out = Quads { positions, quads, arcs: Vec::new(), project: &flat };
        let before = out.positions.clone();
        let mut pinned = [false; 9];
        pinned[4] = true;
        out.smooth(&pinned, 40);
        assert_eq!(out.positions, before);
        out.smooth(&[false; 9], 40);
        assert!(len(sub(out.positions[4], [1.0, 1.0, 0.0])) < 1e-6);
        assert!((0..9).all(|i| i == 4 || out.positions[i] == before[i]));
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
    fn check_patch(counts: &[usize]) {
        let flat = |p: V3| p;
        let mut out = Quads { positions: Vec::new(), quads: Vec::new(), arcs: Vec::new(), project: &flat };
        let (n, total) = (counts.len(), counts.iter().sum::<usize>());
        let corner = |k: usize| {
            let a = k as f64 / n as f64 * std::f64::consts::TAU;
            [a.cos(), a.sin(), 0.0]
        };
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
        for q in &out.quads {
            for k in 0..4 {
                assert!(!q[k + 1..].contains(&q[k]), "{counts:?}: {q:?}");
                *walked.entry((q[k], q[(k + 1) % 4])).or_default() += 1;
            }
        }
        assert!(walked.values().all(|&n| n == 1), "{counts:?}");
        let mut open: Vec<(u32, u32)> = walked.keys().copied().filter(|&(a, b)| !walked.contains_key(&(b, a))).collect();
        open.sort();
        let border: Vec<(u32, u32)> = (0..total as u32).map(|i| (i, (i + 1) % total as u32)).collect();
        assert_eq!(open, border, "{counts:?}");
    }

    #[test]
    fn every_even_border_fills() {
        // Four sides: all counts up to 12, odd ones too as long as the total is even.
        for a in 1..=12 {
            for b in 1..=12 {
                for c in 1..=12 {
                    for d in 1..=12 {
                        if (a + b + c + d) % 2 == 0 {
                            check_patch(&[a, b, c, d]);
                        }
                    }
                }
            }
        }
        // Transitions, both ways at once, and shapes too flat for them or for the split from the middle.
        assert!(transitions([12, 8, 4, 4]).is_some() && transitions([40, 2, 2, 2]).is_none());
        for counts in [vec![4, 4, 46, 6, 28, 14, 36], vec![3, 1, 3, 1, 3, 1, 2], vec![40, 2, 2, 2], vec![2, 2, 20], vec![2, 30, 2, 2, 2], vec![4, 6], vec![8], vec![2, 2, 2, 2, 2, 2, 2], vec![4, 6, 8]] {
            check_patch(&counts);
        }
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
            let (out, filled) = fill(&v, &arcs, &[patch], 0.2, &same);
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
