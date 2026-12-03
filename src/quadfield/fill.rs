//! Spike: fills a patch layout with quads. Neighbouring patches share their border points, so the result is conforming.
//! Four sides become one grid; three, five and six sides are split from the middle into one grid per corner.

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
        _ => spokes(s).iter().map(|&x| (1 - x).max(0)).sum::<i64>() as f64,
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

/// Quads for every patch whose side counts work out; `arcs` are polylines of indices into `v`, `target` the wanted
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
        let s: Vec<i64> = sides.iter().map(|s| s.len() as i64 - 1).collect();
        if !(3..=6).contains(&s.len()) || penalty(&s) > 0.0 {
            return false;
        }
        let back = |ids: &[u32]| ids.iter().rev().copied().collect::<Vec<u32>>();
        if s.len() == 4 {
            out.grid(&sides[0], &sides[1], &back(&sides[2]), &back(&sides[3]));
            return true;
        }
        let n = s.len();
        let x = spokes(&s);
        // Side `i` is split after `x[i - 1]` segments.
        let at: Vec<usize> = (0..n).map(|i| x[(i + n - 1) % n] as usize).collect();
        let middle = (0..n).fold([0.0; 3], |m, i| add(m, mul(out.positions[sides[i][at[i]] as usize], 1.0 / n as f64)));
        let middle = out.point((project)(middle));
        let spoke: Vec<Vec<u32>> = (0..n).map(|i| out.line(sides[i][at[i]], middle, x[i] as usize)).collect();
        for i in 0..n {
            let before = (i + n - 1) % n;
            out.grid(&sides[i][..=at[i]], &spoke[i], &spoke[before], &back(&sides[before][at[before]..]));
        }
        true
    }).collect();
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
