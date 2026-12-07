//! The canonical reading of a patch's border, so that a fill does not depend on which corner the loop is written from or
//! on a mirror image of the patch: the same patch, rotated in its labels or reflected, is filled as the same quad mesh (up to
//! the reflection). A patch is read from one of its `k` corners, as it is or as its mirror image (reflected in the plane of
//! the border, the loop run the other way round, so it stays counter-clockwise about its normal); of those `2k` readings the
//! one with the smallest key of side counts, lengths and corner turns wins, and the filler works in that reading only.
//! Every tie-break by index inside the fillers then falls the same way for congruent patches.

use super::*;

/// `GEODE_CANON=0` turns the canonical reading off (to measure what it changes).
pub(super) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GEODE_CANON").is_none_or(|v| v != "0"))
}

/// Which reading of the border the filler works in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Reading {
    /// The side the reading starts at (counted in the reading's own side order).
    pub rotate: usize,
    /// The mirror image: reflected in the border's plane, the sides in reverse order, each run backwards.
    pub mirrored: bool,
}

/// The plane the border is reflected in: through the border's middle, with the border's normal.
#[derive(Clone, Copy)]
pub(super) struct Mirror {
    pub middle: V3,
    pub up: V3,
}

impl Mirror {
    pub fn point(&self, p: V3) -> V3 {
        sub(p, mul(self.up, 2.0 * dot(sub(p, self.middle), self.up)))
    }
    pub fn vector(&self, v: V3) -> V3 {
        sub(v, mul(self.up, 2.0 * dot(v, self.up)))
    }
}

/// The reading of `sides` (runs of point ids, `at` their positions) with the smallest key, and the mirror to work it in.
/// Ties: the unmirrored one, then the earliest start.
pub(super) fn reading(at: &dyn Fn(u32) -> V3, sides: &[Vec<u32>]) -> (Reading, Mirror) {
    let k = sides.len();
    let ring: Vec<V3> = sides.iter().flat_map(|s| s[..s.len() - 1].iter().map(|&i| at(i))).collect();
    let middle = mul(ring.iter().fold([0.0; 3], |m, &p| add(m, p)), 1.0 / ring.len().max(1) as f64);
    let mut up = [0.0; 3];
    for j in 0..ring.len() {
        up = add(up, cross(sub(ring[j], middle), sub(ring[(j + 1) % ring.len()], middle)));
    }
    up = if len(up) > 1e-300 { unit(up) } else { [0.0, 0.0, 1.0] };
    let mirror = Mirror { middle, up };
    let straight = Reading { rotate: 0, mirrored: false };
    if k < 2 || ring.len() < 3 {
        return (straight, mirror);
    }
    let spacing = (0..ring.len()).map(|j| len(sub(ring[(j + 1) % ring.len()], ring[j]))).sum::<f64>() / ring.len() as f64;
    let spacing = spacing.max(1e-300);
    // Per side: its segment count, its length in eighths of an edge, and the turn (in 5 degree steps, about `up`, left
    // positive) at its first corner.
    let count: Vec<i64> = sides.iter().map(|s| s.len() as i64 - 1).collect();
    let length: Vec<i64> = sides.iter().map(|s| (s.windows(2).map(|w| len(sub(at(w[1]), at(w[0])))).sum::<f64>() / spacing * 8.0).round() as i64).collect();
    let turn: Vec<i64> = (0..k).map(|i| {
        let before = &sides[(i + k - 1) % k];
        let (a, b, c) = (at(before[before.len() - 2]), at(sides[i][0]), at(sides[i][1]));
        let (u, w) = (sub(b, a), sub(c, b));
        (dot(cross(u, w), up).atan2(dot(u, w)).to_degrees() / 5.0).round() as i64
    }).collect();
    let mut best: Option<(Vec<[i64; 3]>, Reading)> = None;
    for mirrored in [false, true] {
        for rotate in 0..k {
            let key: Vec<[i64; 3]> = (0..k).map(|j| {
                let t = (rotate + j) % k;
                if mirrored {
                    // Side `t` of the mirror image is side `k - 1 - t` run backwards; it starts at the corner that side ends at.
                    [count[k - 1 - t], length[k - 1 - t], turn[(k - t) % k]]
                } else {
                    [count[t], length[t], turn[t]]
                }
            }).collect();
            if best.as_ref().is_none_or(|b| key < b.0) {
                best = Some((key, Reading { rotate, mirrored }));
            }
        }
    }
    (best.expect("a reading").1, mirror)
}

/// The sides in the order of the reading (point ids unchanged; a mirrored reading has its sides run backwards).
pub(super) fn arranged(sides: &[Vec<u32>], r: Reading) -> Vec<Vec<u32>> {
    let k = sides.len();
    (0..k).map(|j| {
        let t = (r.rotate + j) % k;
        if r.mirrored { sides[k - 1 - t].iter().rev().copied().collect() } else { sides[t].clone() }
    }).collect()
}

/// A quad seen from the other side: the same corners, the other way round.
pub(super) fn turned(q: [u32; 4]) -> [u32; 4] {
    [q[0], q[3], q[2], q[1]]
}
