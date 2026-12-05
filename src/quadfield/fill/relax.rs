//! A last pass over finished, smoothed quads that makes the grid lines straighter and the mesh more regular, never at
//! the price of a flipped, crossing or folded quad or a bad corner.

use super::*;
use std::collections::HashMap;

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

    fn quads_of<'a>(positions: Vec<V3>, quads: Vec<[u32; 4]>, project: &'a dyn Fn(V3) -> V3) -> Quads<'a> {
        Quads { positions, quads, triangles: Vec::new(), tris: 0.0, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), redo: Default::default(), arcs: Vec::new(), lines: Vec::new(), project }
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
