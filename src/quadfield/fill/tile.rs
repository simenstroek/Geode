//! Fills a patch of five corners or more whole, without cutting it first (the filler of `C:\Dev\TileGarden\fill`,
//! learned from Tile Garden player layouts; FILL_PLAN.md there). The patch is cut along straight lines between its border
//! points into pieces that `Quads`' own fills take (four corners: a grid or transition rows; three, five or six: split
//! from one middle point, or `polar` where the counts do not split exactly), as deep as its corners need. Candidates are
//! ranked by their squareness before settling; the best few are settled as Tile Garden settles a layout (border points
//! never move), and the squarest with no folded quad wins, the one nearest the wanted quad count among near ties.
//! The angle and crossing tests work in one plane fitted to the border: patches that wrap round a surface are refused.

use super::*;
use rayon::prelude::*;
use std::collections::HashMap;
use std::rc::Rc;

pub(super) mod judge;
pub(super) mod obj;
pub(super) mod clean;

/// Thread-time per phase (microseconds), for `GEODE_PHASES=1` (read once): 0 search, 1 settle, 2 pick+dedupe, 3 clean::run, 4 settle after the cleanup,
/// 5 price, 6 template building, 7 `Quads::cleaned`, 8 fill_core total.
pub(in crate::quadfield) static PHASE_US: [std::sync::atomic::AtomicU64; 14] = [const { std::sync::atomic::AtomicU64::new(0) }; 14];
/// `GEODE_TILE_DEBUG` (read once): prints why a fill was refused and each fill's size and time.
fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GEODE_TILE_DEBUG").is_some())
}
pub(in crate::quadfield) fn phases_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GEODE_PHASES").is_some())
}
pub(in crate::quadfield) fn phase(k: usize, since: std::time::Instant) {
    if phases_on() {
        PHASE_US[k].fetch_add(since.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// What a point is to the piece it is on: a corner takes one quad, a side point two, an inward corner three.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Corner,
    Side,
    Inward,
}

/// Inside angles (degrees) under this make a cut's end a corner of the piece.
const CORNER_ANGLE: f64 = 150.0;
/// Inside angles over this make it an inward corner, which needs a cut of its own.
const INWARD_ANGLE: f64 = 210.0;
/// Inside angles (degrees) at a cut's end that may be read as a corner or as a side point.
const EITHER: (f64, f64) = (110.0, 170.0);
/// The narrowest angle (degrees) a cut may make with the border at either end.
const LEAST_SPLIT: f64 = 40.0;
/// Candidates kept per piece.
const KEEP: usize = 6;
/// Cuts followed per piece, by how many cuts deep may still follow (index 0 unused).
const BRANCH: [usize; 6] = [0, 12, 8, 5, 4, 3];
/// Patches of at most this many border points get the old settle on the surface for a candidate that folds after the flat
/// one (the small, tight patches it was for; on large curved ones it costs seconds per candidate).
const RETRY_BORDER: usize = 16;
fn flat_bent() -> f64 {
    static ON: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_FLAT_BENT").map_or(2.0, |v| v.parse().unwrap()))
}
fn retry_border() -> usize {
    static ON: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_RETRY_BORDER").map_or(RETRY_BORDER, |v| v.parse().unwrap()))
}
/// Candidates settled at the end.
const SETTLED: usize = 10;
/// Distinct layouts (best by score as built) the cleanup goes to, besides the best template.
const CLEANED: usize = 10;
/// Settle rounds for ranking.
const ROUNDS: usize = 200;
/// Pieces looked at per patch at most.
const BUDGET: usize = 60_000;
/// Scores (0 to 100) this close to the best are a tie, broken by the quad count nearest the wanted one.
const TIE: f64 = 1.0;
/// Score (0 to 100) by which a search fill of four sides must beat the templates' best to be taken instead.
const TEMPLATE_MARGIN: f64 = 3.0;

/// How a fill came about.
#[derive(Debug, Default, Clone)]
pub struct Report {
    /// Candidates the search found.
    pub found: usize,
    /// Which of them won, by rank before settling; None when the whole-patch grid (`moved_corners`) won.
    pub winner: Option<usize>,
    /// The winner's score as the port of the game's judgement gives it.
    pub score: f64,
    pub quads: usize,
    /// The quad count the patch's area asks for.
    pub par: f64,
    pub seconds: f64,
    /// The patch's sides.
    pub sides: usize,
}

/// A fill: the new points (numbered on from the positions given) and the quads.
pub(super) struct Found {
    pub points: Vec<V3>,
    pub quads: Vec<[u32; 4]>,
    pub report: Report,
}

impl Found {
    /// A fill made with its new points numbered from `AHEAD`, renumbered from `first`.
    pub fn relocate(mut self, first: u32) -> Found {
        for q in &mut self.quads {
            *q = q.map(|i| if i >= AHEAD { i - AHEAD + first } else { i });
        }
        self
    }
}

#[derive(Clone)]
struct Piece {
    points: Vec<u32>,
    kind: Vec<Kind>,
}

#[derive(Clone)]
struct Candidate {
    quads: Vec<[u32; 4]>,
    /// Squareness summed over the quads, before settling.
    sum: f64,
}

impl Candidate {
    fn mean(&self) -> f64 {
        self.sum / self.quads.len().max(1) as f64
    }

    /// The game's score of the fill (in 0..1) for a piece that asks for `par` quads: many small square quads lose to fewer.
    fn value(&self, par: f64) -> f64 {
        if !par_on() {
            return self.mean();
        }
        self.mean() * (par / self.quads.len().max(1) as f64).min(1.0).powf(0.3)
    }
}

/// Whether sides of counts `s` split exactly from one middle point, every spoke at least one segment (odd sides too).
fn splits_from_middle(s: &[i64]) -> bool {
    let n = s.len();
    if !(3..=6).contains(&n) || n == 4 {
        return false;
    }
    let x = spokes(s);
    x.iter().all(|&x| x >= 1) && (0..n).all(|i| s[i] == x[(i + n - 1) % n] + x[(i + 1) % n])
}

/// Sides in order round a piece (each from its corner to the next), four of them: transition rows or a grid.
fn four_sided(q: &mut Quads, sides: &[Vec<u32>]) -> bool {
    let s = [0, 1, 2, 3].map(|k| sides[k].len() - 1);
    let Some((turns, rows)) = transitions(s, false) else { return false };
    q.four([sides[0].clone(), sides[1].clone(), reversed(&sides[2]), reversed(&sides[3])], turns, &rows);
    true
}

/// Three, five or six sides split from one middle point when the counts do not split exactly: each side is split near
/// its middle, each corner gets four sides of its own, and unequal opposite sides there get transition rows. The split
/// with the fewest transition segments, then spokes nearest their length over `spacing`.
fn polar(q: &mut Quads, sides: &[Vec<u32>], spacing: f64) -> bool {
    let n = sides.len();
    if !(3..=6).contains(&n) || n == 4 {
        return false;
    }
    let s: Vec<usize> = sides.iter().map(|s| s.len() - 1).collect();
    if s.iter().any(|&c| c < 2) {
        return false;
    }
    // Where each side may be split: every inner point of a short side, the middle five of a long one.
    let choices: Vec<Vec<usize>> = s.iter().map(|&c| {
        let (low, high) = if c <= 6 { (1, c - 1) } else { (c / 2 - 2, c / 2 + 2) };
        (low..=high).collect()
    }).collect();
    let mut best: Option<(f64, Vec<usize>, Vec<usize>, V3)> = None;
    let mut a = vec![0usize; n];
    let mut index = vec![0usize; n];
    loop {
        for i in 0..n {
            a[i] = choices[i][index[i]];
        }
        // Spoke `i` faces `b[i - 1]` in corner `i` and `a[i + 1]` in corner `i + 1`: their parities must agree.
        let b = |i: usize| s[i] - a[i];
        if (0..n).all(|i| (b((i + n - 1) % n) + a[(i + 1) % n]) % 2 == 0) {
            let split: Vec<V3> = (0..n).map(|i| q.positions[sides[i][a[i]] as usize]).collect();
            let middle = mul(split.iter().fold([0.0; 3], |m, &p| add(m, p)), 1.0 / n as f64);
            let x: Vec<usize> = (0..n).map(|i| {
                let (p, r) = (b((i + n - 1) % n), a[(i + 1) % n]);
                let (low, high) = (p.min(r), p.max(r));
                let wanted = len(sub(middle, split[i])) / spacing;
                (low..=high).step_by(2).min_by(|&u, &v| (u as f64 - wanted).abs().total_cmp(&(v as f64 - wanted).abs())).unwrap().max(1)
            }).collect();
            let fits = (0..n).all(|i| {
                let before = (i + n - 1) % n;
                x[i] >= 1 && x[before] >= 1 && transitions([a[i], x[i], x[before], b(before)], false).is_some()
            });
            if fits {
                let rows: usize = (0..n).map(|i| a[i].abs_diff(x[(i + n - 1) % n]) + b((i + n - 1) % n).abs_diff(x[i])).sum();
                let stray: f64 = (0..n).map(|i| (x[i] as f64 - len(sub(middle, split[i])) / spacing).powi(2)).sum();
                let cost = rows as f64 + 0.25 * stray;
                if best.as_ref().is_none_or(|b| cost < b.0) {
                    best = Some((cost, a.clone(), x, middle));
                }
            }
        }
        let mut k = 0;
        while k < n {
            index[k] += 1;
            if index[k] < choices[k].len() {
                break;
            }
            index[k] = 0;
            k += 1;
        }
        if k == n {
            break;
        }
    }
    let Some((_, a, x, middle)) = best else { return false };
    let middle = q.point((q.project)(middle));
    let spoke: Vec<Vec<u32>> = (0..n).map(|i| q.line(sides[i][a[i]], middle, x[i])).collect();
    for i in 0..n {
        let before = (i + n - 1) % n;
        let corner = [sides[i][..=a[i]].to_vec(), spoke[i].clone(), reversed(&spoke[before]), sides[before][a[before]..].to_vec()];
        let done = four_sided(q, &corner);
        debug_assert!(done, "checked by transitions");
    }
    true
}

struct Search<'a> {
    /// Scratch quads: the border points first, then every point any candidate made.
    build: Quads<'a>,
    /// The normal of the plane below: candidates are ranked against it, unprojected, and only the few settled at the end
    /// are put on the surface (`project` and the surface normal cost a field lookup each).
    up: V3,
    /// The plane the patch is drawn in for the tests of angles and crossings: origin, across, up.
    plane: (V3, V3, V3),
    spacing: f64,
    chords: HashMap<(u32, u32, usize), Vec<u32>>,
    leaves: HashMap<(Vec<u32>, Vec<Kind>), Option<Rc<Candidate>>>,
    solved: HashMap<(Vec<u32>, Vec<Kind>, usize), Rc<Vec<Candidate>>>,
    looked: usize,
    /// The patch's border length (the root piece is points 0..root).
    root: usize,
    /// Chord counts tried go up to this many segments over the chord's length.
    more: usize,
    /// The search as it was before the par ranking, the dedupe, the narrow chord window and the role shifts.
    legacy: bool,
}

impl Search<'_> {
    fn flat(&self, id: u32) -> (f64, f64) {
        let d = sub(self.build.positions[id as usize], self.plane.0);
        (dot(d, self.plane.1), dot(d, self.plane.2))
    }

    /// The inside angle (degrees, 0 to 360) at `b` between `a` before it and `c` after it, the piece on the left.
    fn angle(&self, a: u32, b: u32, c: u32) -> f64 {
        let (pa, pb, pc) = (self.flat(a), self.flat(b), self.flat(c));
        let (e, f) = ((pc.0 - pb.0, pc.1 - pb.1), (pa.0 - pb.0, pa.1 - pb.1));
        let a = (e.0 * f.1 - e.1 * f.0).atan2(e.0 * f.0 + e.1 * f.1).to_degrees();
        if a < 0.0 { a + 360.0 } else { a }
    }

    fn kind_at(angle: f64) -> Kind {
        if angle < CORNER_ANGLE {
            Kind::Corner
        } else if angle < INWARD_ANGLE {
            Kind::Side
        } else {
            Kind::Inward
        }
    }

    /// The quad count the piece's area asks for.
    fn par(&self, piece: &Piece) -> f64 {
        if self.legacy {
            return f64::INFINITY;
        }
        (self.area(piece).abs() / (self.spacing * self.spacing)).max(1.0)
    }

    fn area(&self, piece: &Piece) -> f64 {
        let p: Vec<(f64, f64)> = piece.points.iter().map(|&i| self.flat(i)).collect();
        (0..p.len()).map(|i| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            a.0 * b.1 - a.1 * b.0
        }).sum::<f64>() / 2.0
    }

    /// Takes the quads made since `from` out of the build, as a candidate. A quad that is folded before settling counts
    /// as squareness 0: settling may yet unfold it, and the final check after settling rules on it.
    fn take(&mut self, from: usize) -> Candidate {
        let quads: Vec<[u32; 4]> = self.build.quads.drain(from..).collect();
        let positions = &self.build.positions;
        let sum = quads.iter().map(|q| {
            let ps = q.map(|i| positions[i as usize]);
            if judge::bad(ps, self.up) { 0.0 } else { judge::squareness(ps) }
        }).sum();
        Candidate { quads, sum }
    }

    /// The piece filled whole, when its corners and counts allow.
    fn leaf(&mut self, piece: &Piece) -> Option<Rc<Candidate>> {
        let key = (piece.points.clone(), piece.kind.clone());
        if let Some(found) = self.leaves.get(&key) {
            return found.clone();
        }
        let made = self.make_leaf(piece).map(Rc::new);
        self.leaves.insert(key, made.clone());
        made
    }

    fn make_leaf(&mut self, piece: &Piece) -> Option<Candidate> {
        if piece.kind.contains(&Kind::Inward) {
            return None;
        }
        let at: Vec<usize> = (0..piece.points.len()).filter(|&i| piece.kind[i] == Kind::Corner).collect();
        if !(3..=6).contains(&at.len()) {
            return None;
        }
        let m = piece.points.len();
        let sides: Vec<Vec<u32>> = (0..at.len()).map(|k| {
            let run = (at[(k + 1) % at.len()] + m - at[k]) % m;
            (0..=run).map(|j| piece.points[(at[k] + j) % m]).collect()
        }).collect();
        let from = self.build.quads.len();
        let done = if sides.len() == 4 {
            four_sided(&mut self.build, &sides)
        } else if splits_from_middle(&sides.iter().map(|s| s.len() as i64 - 1).collect::<Vec<_>>()) {
            self.build.from_middle(&sides);
            true
        } else {
            polar(&mut self.build, &sides, self.spacing)
        };
        done.then(|| self.take(from))
    }

    /// The points of a straight cut from `a` to `b` in `count` segments, ends included, shared by every piece that
    /// cuts there.
    fn chord(&mut self, a: u32, b: u32, count: usize) -> Vec<u32> {
        let key = (a.min(b), a.max(b), count);
        let line = match self.chords.get(&key) {
            Some(line) => line.clone(),
            None => {
                let line = self.build.line(key.0, key.1, count);
                self.chords.insert(key, line.clone());
                line
            }
        };
        if a < b { line } else { reversed(&line) }
    }

    /// Whether the straight line between points `i` and `j` of the piece stays inside it.
    fn inside(&self, piece: &Piece, i: usize, j: usize) -> bool {
        let m = piece.points.len();
        let p: Vec<(f64, f64)> = piece.points.iter().map(|&k| self.flat(k)).collect();
        let (a, b) = (p[i], p[j]);
        let side = |o: (f64, f64), x: (f64, f64), y: (f64, f64)| (x.0 - o.0) * (y.1 - o.1) - (x.1 - o.1) * (y.0 - o.0);
        for k in 0..m {
            let l = (k + 1) % m;
            if k == i || k == j || l == i || l == j {
                continue;
            }
            let (c, d) = (p[k], p[l]);
            let (s, t) = (side(a, b, c), side(a, b, d));
            let (u, v) = (side(c, d, a), side(c, d, b));
            if s * t < 0.0 && u * v < 0.0 {
                return false;
            }
        }
        // No other border point on the line.
        let length = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
        for (k, &c) in p.iter().enumerate() {
            if k == i || k == j {
                continue;
            }
            let t = ((c.0 - a.0) * (b.0 - a.0) + (c.1 - a.1) * (b.1 - a.1)) / (length * length);
            if (0.0..=1.0).contains(&t) && side(a, b, c).abs() / length < 1e-3 * self.spacing {
                return false;
            }
        }
        // The middle inside the polygon.
        let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let mut odd = false;
        for k in 0..m {
            let (c, d) = (p[k], p[(k + 1) % m]);
            if (c.1 > mid.1) != (d.1 > mid.1) && mid.0 < c.0 + (mid.1 - c.1) / (d.1 - c.1) * (d.0 - c.0) {
                odd = !odd;
            }
        }
        odd
    }

    /// The two pieces of a cut between points `i < j` of the piece along `chord` (from point `i` to point `j`). An end
    /// whose angle in a piece could go either way (`EITHER`) gives both readings.
    fn split(&self, piece: &Piece, i: usize, j: usize, chord: &[u32]) -> Vec<(Piece, Piece)> {
        let m = piece.points.len();
        let inner = &chord[1..chord.len() - 1];
        let mut first = Piece { points: piece.points[i..=j].to_vec(), kind: piece.kind[i..=j].to_vec() };
        first.points.extend(inner.iter().rev());
        first.kind.extend(inner.iter().map(|_| Kind::Side));
        let mut second = Piece { points: piece.points[j..].to_vec(), kind: piece.kind[j..].to_vec() };
        second.points.extend(&piece.points[..=i]);
        second.kind.extend(&piece.kind[..=i]);
        second.points.extend(inner);
        second.kind.extend(inner.iter().map(|_| Kind::Side));
        // The ends: their angle in each piece says what they are there.
        let mut readings: Vec<(Piece, usize, Vec<Kind>)> = Vec::new();
        for (p, ends) in [(first, [0, j - i]), (second, [0, m - j + i])] {
            let n = p.points.len();
            let mut options: Vec<Vec<Kind>> = vec![Vec::new()];
            for e in ends {
                let angle = self.angle(p.points[(e + n - 1) % n], p.points[e], p.points[(e + 1) % n]);
                if angle < LEAST_SPLIT {
                    return Vec::new();
                }
                let kinds = if (EITHER.0..EITHER.1).contains(&angle) { vec![Kind::Corner, Kind::Side] } else { vec![Self::kind_at(angle)] };
                options = options.iter().flat_map(|o| kinds.iter().map(move |&k| [o.clone(), vec![k]].concat())).collect();
            }
            for o in options {
                readings.push((p.clone(), ends[1], o));
            }
        }
        let piece_with = |(p, last, o): &(Piece, usize, Vec<Kind>)| {
            let mut p = p.clone();
            p.kind[0] = o[0];
            p.kind[*last] = o[1];
            p
        };
        let first_count = readings.iter().filter(|r| r.0.points[0] == piece.points[i]).count();
        let mut out = Vec::new();
        for a in &readings[..first_count] {
            for b in &readings[first_count..] {
                out.push((piece_with(a), piece_with(b)));
            }
        }
        out
    }

    /// The cuts worth trying in a piece, as the two pieces each leaves.
    fn cuts(&mut self, piece: &Piece) -> Vec<(Piece, Piece)> {
        let m = piece.points.len();
        let inward = piece.kind.contains(&Kind::Inward);
        let mut out = Vec::new();
        for i in 0..m {
            for j in i + 2..m {
                if i == 0 && j == m - 1 {
                    continue;
                }
                // A corner takes a cut only where it is wide enough to be read as two.
                let wide = |k: usize| piece.kind[k] != Kind::Corner || self.angle(piece.points[(k + m - 1) % m], piece.points[k], piece.points[(k + 1) % m]) >= EITHER.0;
                if !wide(i) || !wide(j) {
                    continue;
                }
                if inward && piece.kind[i] != Kind::Inward && piece.kind[j] != Kind::Inward {
                    continue;
                }
                let (a, b) = (piece.points[i], piece.points[j]);
                let d = len(sub(self.build.positions[a as usize], self.build.positions[b as usize]));
                if !self.inside(piece, i, j) {
                    continue;
                }
                let base = (d / self.spacing).round().max(1.0) as usize;
                for count in base.saturating_sub(chord_window().0).max(1)..=base + self.more {
                    if (j - i + count) % 2 != 0 || j - i + count < 4 || m - (j - i) + count < 4 {
                        continue;
                    }
                    let chord = self.chord(a, b, count);
                    out.extend(self.split(piece, i, j, &chord));
                }
            }
        }
        out
    }

    /// A guess of how square a piece will come out, before it is filled.
    fn guess(&mut self, piece: &Piece) -> f64 {
        if let Some(leaf) = self.leaf(piece) {
            return leaf.value(self.par(piece));
        }
        let corners = piece.kind.iter().filter(|&&k| k == Kind::Corner).count() as f64;
        let inward = piece.kind.iter().filter(|&&k| k == Kind::Inward).count() as f64;
        0.55 - 0.03 * (corners - 4.0).abs() - 0.05 * inward
    }

    /// The best few fills of a piece with at most `depth` cuts in a row.
    fn solve(&mut self, piece: &Piece, depth: usize) -> Rc<Vec<Candidate>> {
        let key = (piece.points.clone(), piece.kind.clone(), depth);
        if let Some(found) = self.solved.get(&key) {
            return found.clone();
        }
        self.looked += 1;
        let mut out: Vec<Candidate> = Vec::new();
        if let Some(leaf) = self.leaf(piece) {
            out.push((*leaf).clone());
        }
        if depth > 0 && self.looked < BUDGET && !crate::sdf_quads::stop() {
            let mut ranked: Vec<(f64, Piece, Piece)> = Vec::new();
            for (a, b) in self.cuts(piece) {
                // Two pieces that fill whole are a candidate at once, whatever the ranking.
                if let (Some(x), Some(y)) = (self.leaf(&a), self.leaf(&b)) {
                    let mut quads = x.quads.clone();
                    quads.extend(&y.quads);
                    out.push(Candidate { quads, sum: x.sum + y.sum });
                }
                let (wa, wb) = (self.area(&a).abs(), self.area(&b).abs());
                let value = (self.guess(&a) * wa + self.guess(&b) * wb) / (wa + wb).max(1e-300);
                ranked.push((value, a, b));
            }
            ranked.sort_by(|x, y| y.0.total_cmp(&x.0));
            for (_, a, b) in ranked.into_iter().take(BRANCH[depth.min(BRANCH.len() - 1)]) {
                let (fa, fb) = (self.solve(&a, depth - 1), self.solve(&b, depth - 1));
                for x in fa.iter().take(3) {
                    for y in fb.iter().take(3) {
                        let mut quads = x.quads.clone();
                        quads.extend(&y.quads);
                        out.push(Candidate { quads, sum: x.sum + y.sum });
                    }
                }
            }
        }
        let par = self.par(piece);
        out.sort_by(|x, y| y.value(par).total_cmp(&x.value(par)));
        // One layout is often found by several cut orders: keep each once, so the few kept differ.
        let keep = KEEP;
        if dedupe() && !self.legacy {
            let mut seen: std::collections::HashSet<Vec<[u32; 4]>> = std::collections::HashSet::new();
            let mut kept = Vec::with_capacity(keep);
            for c in out {
                if kept.len() == keep {
                    break;
                }
                let mut q: Vec<[u32; 4]> = c.quads.iter().map(|q| {
                    let k = (0..4).min_by_key(|&k| q[k]).unwrap();
                    [q[k], q[(k + 1) % 4], q[(k + 2) % 4], q[(k + 3) % 4]]
                }).collect();
                q.sort_unstable();
                if seen.insert(q) {
                    kept.push(c);
                }
            }
            out = kept;
        }
        if debug() && piece.points.iter().enumerate().all(|(k, &p)| p == k as u32) && piece.points.len() == self.root {
            let mut c: Vec<(usize, f64)> = out.iter().map(|c| (c.quads.len(), c.value(par))).collect();
            c.truncate(40);
            eprintln!("TILE root candidates {} (quads, mean sq): {:?}", out.len(), c.iter().map(|(q, m)| format!("{q}:{m:.2}")).collect::<Vec<_>>());
        }
        out.truncate(keep);
        let out = Rc::new(out);
        self.solved.insert(key, out.clone());
        out
    }
}

/// Whether two segments in the plane cross (touching ends excluded).
fn segments_cross(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let side = |o: (f64, f64), x: (f64, f64), y: (f64, f64)| (x.0 - o.0) * (y.1 - o.1) - (x.1 - o.1) * (y.0 - o.0);
    side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
}

/// Fills the disk whose sides, in order round it, are these runs of point ids into `positions` (counter-clockwise seen
/// along `normal`), as `Quads::patch` takes them. Nothing in `positions` moves; the new points come back apart, numbered
/// on from `positions.len()`. None when the border is odd or shorter than four segments, uses a point twice, does not lie
/// flat in its plane (crossing itself or turned against the surface there), or when every candidate comes out folded.
pub(super) fn fill(positions: &[V3], sides: &[Vec<u32>], project: &(dyn Fn(V3) -> V3 + Sync), normal: &(dyn Fn(V3) -> V3 + Sync)) -> Option<Found> {
    fill_numbered(positions, sides, project, normal, positions.len() as u32)
}

/// The ids that stand for the first new point of a fill made ahead of its turn (`Found::relocate` puts the real ones in).
pub(super) const AHEAD: u32 = 1 << 31;

/// `fill`, with the new points numbered on from `first` instead of from `positions.len()`.
pub(super) fn fill_numbered(positions: &[V3], sides: &[Vec<u32>], project: &(dyn Fn(V3) -> V3 + Sync), normal: &(dyn Fn(V3) -> V3 + Sync), first: u32) -> Option<Found> {
    if sides.len() < 2 || !canon::on() {
        return fill_core(positions, sides, project, normal, first);
    }
    let (r, mirror) = canon::reading(&|i| positions[i as usize], sides);
    let sides = canon::arranged(sides, r);
    if !r.mirrored {
        return fill_core(positions, &sides, project, normal, first);
    }
    // Mirrored: filled in the reflected world on the border's points alone (numbered from 0), then brought back.
    let mut local: HashMap<u32, u32> = HashMap::new();
    let mut border: Vec<u32> = Vec::new();
    for &i in sides.iter().flatten() {
        local.entry(i).or_insert_with(|| {
            border.push(i);
            border.len() as u32 - 1
        });
    }
    let inner: Vec<Vec<u32>> = sides.iter().map(|s| s.iter().map(|i| local[i]).collect()).collect();
    let reflected: Vec<V3> = border.iter().map(|&i| mirror.point(positions[i as usize])).collect();
    let (project_m, normal_m) = (|p: V3| mirror.point(project(mirror.point(p))), |p: V3| mirror.vector(normal(mirror.point(p))));
    let mut found = fill_core(&reflected, &inner, &project_m, &normal_m, first)?;
    found.points.iter_mut().for_each(|p| *p = mirror.point(*p));
    found.quads.iter_mut().for_each(|q| *q = canon::turned(q.map(|i| if i < border.len() as u32 { border[i as usize] } else { i })));
    Some(found)
}

/// How the candidates are ranked: on a settle of `rounds` (flat: not projected onto the surface, which is most of the settle's
/// cost), with the full settle on the surface only for the best `keep` and the best template. `GEODE_PRERANK` (read once):
/// `flat|proj,<rounds>,<keep>`, or `0` for the full settle of every candidate (the old way; 2.8x the thread time, same bank).
fn prerank() -> Option<(bool, usize, usize)> {
    static ON: std::sync::OnceLock<Option<(bool, usize, usize)>> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let v = std::env::var("GEODE_PRERANK").unwrap_or_else(|_| "flat,200,3".into());
        let w: Vec<&str> = v.split(',').collect();
        (w.len() == 3).then(|| (w[0] == "flat", w[1].parse().unwrap(), w[2].parse().unwrap()))
    })
}

type Priced = Option<(f64, Vec<[u32; 4]>, Vec<V3>, usize)>;

/// The full settle (`settle`) for the best `keep` of the cheaply ranked fills and the best template (`template(k)`); the rest
/// are dropped, unless none of those survives the full settle, when the rest get it too.
fn finished(done: Vec<Priced>, keep: usize, template: impl Fn(usize) -> bool, settle: impl Fn(usize, (f64, Vec<[u32; 4]>, Vec<V3>, usize)) -> Priced + Sync) -> Vec<Priced> {
    let mut order: Vec<usize> = (0..done.len()).filter(|&k| done[k].is_some()).collect();
    order.sort_by(|&a, &b| done[b].as_ref().unwrap().0.total_cmp(&done[a].as_ref().unwrap().0).then(a.cmp(&b)));
    let best_template = order.iter().copied().find(|&k| template(k));
    let first: Vec<bool> = (0..done.len()).map(|k| order.iter().take(keep).any(|&o| o == k) || Some(k) == best_template).collect();
    let mut done: Vec<(Priced, bool)> = done.into_iter().zip(first.iter().map(|&f| !f)).collect();
    for pass in [false, true] {
        let out: Vec<(Priced, bool)> = done.into_par_iter().enumerate().map(|(k, (d, later))| {
            if later != pass { return (d, later) }
            (d.and_then(|d| settle(k, d)), false)
        }).collect();
        done = out;
        if !pass && done.iter().any(|(d, later)| !later && d.is_some()) {
            return done.into_iter().map(|(d, later)| if later { None } else { d }).collect();
        }
    }
    done.into_iter().map(|(d, _)| d).collect()
}

/// `GEODE_TILE_PAR=0` (read once) ranks the search's fills by mean squareness alone, as before.
fn par_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_TILE_PAR").map_or(true, |v| v != "0"))
}

/// The chord counts tried round the chord's length over the spacing: `less` below, `more` above (`fill_core` tries 2 above
/// when nothing fits). `GEODE_TILE_CHORD=<less>,<more>` (read once; 1,2 is the old window).
fn chord_window() -> (usize, usize) {
    static ON: std::sync::OnceLock<(usize, usize)> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_TILE_CHORD").ok().and_then(|v| v.split_once(',').map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap()))).unwrap_or((1, 1)))
}

/// `GEODE_TILE_DEDUPE=0` (read once): `solve` keeps a layout found by several cut orders several times, as before.
/// Inside angles (degrees) of a corner that may also be read as a side point (`fill_core`).
const SHIFT: (f64, f64) = (120.0, 250.0);

/// `GEODE_TILE_SHIFT=<n>` (read once): how many corners of a patch of five or more are also read as side points.
fn shifts() -> usize {
    static ON: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_TILE_SHIFT").map_or(1, |v| v.parse().unwrap()))
}

fn dedupe() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GEODE_TILE_DEDUPE").map_or(true, |v| v != "0"))
}

/// The search, and when every fill it finds folds, the search as it was before (`legacy`): its wider chord counts find a
/// layout that settles on some tight patches where the narrower one finds only folding ones.
fn fill_core(positions: &[V3], sides: &[Vec<u32>], project: &(dyn Fn(V3) -> V3 + Sync), normal: &(dyn Fn(V3) -> V3 + Sync), first: u32) -> Option<Found> {
    fill_searched(positions, sides, project, normal, first, false).or_else(|| fill_searched(positions, sides, project, normal, first, true))
}

fn fill_searched(positions: &[V3], sides: &[Vec<u32>], project: &(dyn Fn(V3) -> V3 + Sync), normal: &(dyn Fn(V3) -> V3 + Sync), first: u32, legacy: bool) -> Option<Found> {
    let started = std::time::Instant::now();
    let mut border: Vec<u32> = Vec::new();
    let mut corner_at = Vec::new();
    for side in sides {
        corner_at.push(border.len());
        border.extend_from_slice(&side[..side.len() - 1]);
    }
    let n = border.len();
    if n < 4 || n % 2 != 0 {
        if debug() { eprintln!("TILE refused border={} sides={:?}: odd or tiny border", n, sides.iter().map(|s| s.len() - 1).collect::<Vec<_>>()); }
        return None;
    }
    // Local ids: the border first, in order.
    let mut local: HashMap<u32, u32> = HashMap::new();
    for (k, &i) in border.iter().enumerate() {
        if local.insert(i, k as u32).is_some() {
            if debug() { eprintln!("TILE refused border={} sides={:?}: border point twice", n, sides.iter().map(|s| s.len() - 1).collect::<Vec<_>>()); }
            return None;
        }
    }
    let at = |k: usize| positions[border[k % n] as usize];
    let middle = mul((0..n).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / n as f64);
    let up = unit((0..n).fold([0.0; 3], |s, k| add(s, cross(sub(at(k), middle), sub(at(k + 1), middle)))));
    let (across, side) = judge::basis(up);
    let spacing = (0..n).map(|k| len(sub(at(k + 1), at(k)))).sum::<f64>() / n as f64;
    // The plane must see the border as the surface does: turning the same way, and not crossing itself.
    let surface = (0..n).fold([0.0; 3], |s, k| add(s, normal(at(k))));
    if dot(surface, up) <= 0.0 {
        if debug() { eprintln!("TILE refused border={} sides={:?}: turns against the surface", n, sides.iter().map(|s| s.len() - 1).collect::<Vec<_>>()); }
        return None;
    }
    let flat: Vec<(f64, f64)> = (0..n).map(|k| (dot(sub(at(k), middle), across), dot(sub(at(k), middle), side))).collect();
    for k in 0..n {
        for l in k + 2..n {
            if (l + 1) % n != k && segments_cross(flat[k], flat[(k + 1) % n], flat[l], flat[(l + 1) % n]) {
                if debug() { eprintln!("TILE refused border={} sides={:?}: border crosses itself in the plane", n, sides.iter().map(|s| s.len() - 1).collect::<Vec<_>>()); }
                return None;
            }
        }
    }
    let sides_local: Vec<Vec<u32>> = sides.iter().map(|s| s.iter().map(|i| local[i]).collect()).collect();
    let unprojected = |p: V3| p;
    let build = Quads {
        positions: border.iter().map(|&i| positions[i as usize]).collect(),
        quads: Vec::new(),
        triangles: Vec::new(),
        tris: 0.0,
        ending: false,
        depth: 0,
        spans: Vec::new(),
        owner: Vec::new(),
        arcs: Vec::new(),
        lines: Vec::new(),
        redo: Default::default(),
        project: &unprojected,
        normal: None,
        whole: false,
        tiled: Vec::new(),
        prefetched: None,
    };
    let mut search = Search { build, up, plane: (middle, across, side), spacing, chords: HashMap::new(), leaves: HashMap::new(), solved: HashMap::new(), looked: 0, root: n, more: if legacy { 2 } else { chord_window().1 }, legacy };
    let ids: Vec<u32> = (0..n as u32).collect();
    let kind: Vec<Kind> = (0..n).map(|k| {
        if !corner_at.contains(&k) {
            return Kind::Side;
        }
        let angle = search.angle(ids[(k + n - 1) % n], ids[k], ids[(k + 1) % n]);
        if angle < 180.0 { Kind::Corner } else { Kind::Inward }
    }).collect();
    let root = Piece { points: ids.clone(), kind };
    let corners = root.kind.iter().filter(|&&k| k != Kind::Side).count();
    let depth = corners.saturating_sub(2).clamp(2, 5);
    let t = std::time::Instant::now();
    let mut candidates: Vec<Candidate> = search.solve(&root, depth).iter().cloned().collect();
    // Chords near their length first (fewer pieces, so the budget reaches further); longer counts when nothing fits that way.
    if candidates.is_empty() && search.more < 2 {
        (search.more, search.looked) = (2, 0);
        search.solved.clear();
        candidates = search.solve(&root, depth).iter().cloned().collect();
    }
    // Border role shifts, as people make them on patches of five corners or more: the corners nearest a straight angle are
    // also read as side points (each alone, with a budget of its own); all readings' fills compete.
    if corners >= 5 && shifts() > 0 && !legacy {
        let mut soft: Vec<(f64, usize)> = corner_at.iter().map(|&k| (search.angle(ids[(k + n - 1) % n], ids[k], ids[(k + 1) % n]), k)).filter(|(a, _)| (SHIFT.0..=SHIFT.1).contains(a)).map(|(a, k)| ((a - 180.0).abs(), k)).collect();
        soft.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for &(_, k) in soft.iter().take(shifts()) {
            let mut kind = root.kind.clone();
            kind[k] = Kind::Side;
            search.looked = 0;
            let found = search.solve(&Piece { points: ids.clone(), kind }, depth.saturating_sub(1).max(2));
            candidates.extend(found.iter().cloned());
        }
        let par = search.par(&root);
        candidates.sort_by(|x, y| y.value(par).total_cmp(&x.value(par)));
    }
    phase(0, t);
    let t = std::time::Instant::now();
    // One grid over the whole patch, as a floor.
    let from = search.build.quads.len();
    search.build.moved_corners(&sides_local);
    let floor = search.build.quads.drain(from..).collect::<Vec<_>>();
    candidates.truncate(SETTLED);
    let found = candidates.len();
    // Three or four sides: the templates' own fills too (split from the middle; each first pair, rows stacked or
    // spread), which a search fill has to beat by `TEMPLATE_MARGIN`.
    let mut templates: Vec<Vec<[u32; 4]>> = vec![floor];
    if sides.len() == 3 {
        let from = search.build.quads.len();
        let s: Vec<i64> = sides.iter().map(|s| s.len() as i64 - 1).collect();
        let made = if splits_from_middle(&s) {
            search.build.from_middle(&sides_local);
            true
        } else {
            polar(&mut search.build, &sides_local, spacing)
        };
        let quads: Vec<[u32; 4]> = search.build.quads.drain(from..).collect();
        if made {
            templates.push(quads);
        }
    }
    if sides.len() == 4 {
        let s = [0, 1, 2, 3].map(|k| sides[k].len() - 1);
        let mut seen = Vec::new();
        for style in [Rows::Stacked, Rows::Spread] {
            for turn in 0..4 {
                let Some((turns, rows)) = plan(s, style, Some(turn)) else { continue };
                if seen.contains(&(turns, rows.clone(), style)) {
                    continue;
                }
                seen.push((turns, rows.clone(), style));
                let from = search.build.quads.len();
                let l = &sides_local;
                search.build.four_as([l[0].clone(), l[1].clone(), reversed(&l[2]), reversed(&l[3])], turns, &rows, style);
                templates.push(search.build.quads.drain(from..).collect());
            }
        }
    }
    phase(6, t);
    let searched = started.elapsed().as_secs_f64();
    let par = (search.area(&root).abs() / (spacing * spacing)).round().max(1.0);
    // (score, quads, settled points, the candidate's points in local ids, rank; None for a template). The candidates are
    // settled side by side: each reads the border and settles its own points.
    let built = &search.build.positions;
    let scope = crate::quadfield::patch_now();
    let ring: Vec<V3> = (0..n).map(at).collect();
    let usual = obj::usual_of(&ring, &corner_at, up, sides.len() <= 4);
    let budget = obj::budget(&sides.iter().map(|s| s.len() - 1).collect::<Vec<_>>());
    let layouts: Vec<(usize, Vec<[u32; 4]>)> = candidates.into_iter().map(|c| c.quads).chain(templates).enumerate().collect();
    let price = |points: &[V3], mapped: &[[u32; 4]]| judge::score(points, mapped, par) - if obj::on() { obj::penalty(points, mapped, n, &usual, budget) } else { 0.0 };
    // Ranked on a cheap settle (`prerank`); only the best few get the full settle on the surface at the end.
    // A border far out of its plane is settled on the surface throughout (the old way): the flat settle folds most of its
    // candidates, and settling each again costs more than doing it once.
    let bent = ring.iter().map(|&p| dot(sub(p, middle), up).abs()).fold(0.0, f64::max) / spacing;
    let pre = prerank().filter(|_| bent <= flat_bent());
    let flat_settle = |p: V3| p;
    let quick: &(dyn Fn(V3) -> V3 + Sync) = match pre { Some((true, _, _)) => &flat_settle, _ => project };
    let quick_rounds = pre.map_or(ROUNDS, |p| p.1);
    let flat_pre = matches!(pre, Some((true, _, _)));
    // Settled first, as built; the cleanup then goes only to the best few distinct ones (and the best template).
    let settled: Vec<(Vec<[u32; 4]>, Vec<V3>, Vec<u32>, Option<usize>, f64)> = layouts
        .into_par_iter()
        .map(|(rank, quads)| {
            crate::quadfield::set_patch(scope);
            let t = std::time::Instant::now();
            let rank = (rank < found).then_some(rank);
            // The candidate's own points, the border first.
            let mut mine: HashMap<u32, u32> = (0..n as u32).map(|k| (k, k)).collect();
            let mut order: Vec<u32> = ids.clone();
            for q in &quads {
                for &i in q {
                    mine.entry(i).or_insert_with(|| {
                        order.push(i);
                        order.len() as u32 - 1
                    });
                }
            }
            let mut points: Vec<V3> = order.iter().map(|&i| built[i as usize]).collect();
            points[n..].iter_mut().for_each(|p| *p = quick(*p));
            phase(10, t);
            let mapped: Vec<[u32; 4]> = quads.iter().map(|q| q.map(|i| mine[&i])).collect();
            // Settled against the plane's normal (a field lookup per quad corner and round is slow); judged on the surface's.
            let t1 = std::time::Instant::now();
            judge::relax(&mut points, &mapped, n, spacing, quick_rounds, quick, &|_| up);
            phase(11, t1);
            let t1 = std::time::Instant::now();
            let p0 = price(&points, &mapped);
            phase(12, t1);
            let t1 = std::time::Instant::now();
            let pre = p0 - if judge::any_bad(&points, &mapped, normal) { 1e3 } else { 0.0 };
            phase(13, t1);
            phase(1, t);
            (mapped, points, order, rank, pre)
        })
        .collect();
    // Which to clean: not the duplicates (the search often finds one layout several ways: each is cleaned once and the
    // result copied), the best `CLEANED` distinct ones by score as built, and the best template (it has the margin).
    let t = std::time::Instant::now();
    let key = |k: usize| (settled[k].0.len(), (settled[k].4 * 1e3).round() as i64);
    let mut by_score: Vec<usize> = (0..settled.len()).collect();
    by_score.sort_by(|&a, &b| settled[b].4.total_cmp(&settled[a].4).then(a.cmp(&b)));
    let mut distinct: Vec<usize> = Vec::new();
    let mut rep: Vec<usize> = (0..settled.len()).collect();
    for &k in &by_score {
        match distinct.iter().find(|&&d| key(d) == key(k)) {
            Some(&d) => rep[k] = d,
            None => distinct.push(k),
        }
    }
    let first_template = distinct.iter().position(|&k| settled[k].3.is_none());
    let wanted: Vec<bool> = (0..distinct.len()).map(|r| r < CLEANED || Some(r) == first_template).collect();
    phase(2, t);
    let done: Vec<Option<(f64, Vec<[u32; 4]>, Vec<V3>, usize)>> = distinct
        .par_iter()
        .zip(wanted)
        .map(|(&k, wanted)| {
            crate::quadfield::set_patch(scope);
            let cleaned = |mut points: Vec<V3>, mut mapped: Vec<[u32; 4]>, settle: &(dyn Fn(V3) -> V3 + Sync), rounds: usize| {
                // The topological cleanup, so that the choice below is of what it can finish.
                if wanted && clean::on() && clean::in_candidates() {
                    let (p0, q0) = (points.clone(), mapped.clone());
                    let t = std::time::Instant::now();
                    let changed = clean::run(&mut points, &mut mapped, n, &usual, spacing, clean::LOOKED);
                    phase(3, t);
                    if changed {
                        let t = std::time::Instant::now();
                        clean::compact(&mut points, &mut mapped, n);
                        judge::relax(&mut points, &mapped, n, spacing, rounds, settle, &|_| up);
                        if judge::any_bad(&points, &mapped, &|_| up) && !judge::any_bad(&p0, &q0, &|_| up) {
                            (points, mapped) = (p0, q0);
                        }
                        phase(4, t);
                    }
                }
                if judge::any_bad(&points, &mapped, normal) {
                    return None;
                }
                // The game's score less what the people's habits take off (`obj`): smooth sizes, few irregular points, no knots.
                let t = std::time::Instant::now();
                let score = price(&points, &mapped);
                phase(5, t);
                let squint = obj::squint_count(&points, &mapped);
                Some((score, mapped, points, squint))
            };
            cleaned(settled[k].1.clone(), settled[k].0.clone(), quick, quick_rounds).or_else(|| {
                // Folded after the flat settle: the old way, settled on the surface from the points as built (a small, tight
                // patch can fold flat where it does not on the surface).
                if !flat_pre || n > retry_border() {
                    return None;
                }
                let mut points: Vec<V3> = settled[k].2.iter().map(|&i| built[i as usize]).collect();
                points[n..].iter_mut().for_each(|p| *p = project(*p));
                judge::relax(&mut points, &settled[k].0, n, spacing, ROUNDS, project, &|_| up);
                cleaned(points, settled[k].0.clone(), project, ROUNDS)
            })
        })
        .collect();
    let done = match pre {
        Some((flat, _, keep)) => finished(done, keep, |k| settled[distinct[k]].3.is_none(), |k, (_, mapped, mut points, _)| {
            crate::quadfield::set_patch(scope);
            let t = std::time::Instant::now();
            if flat {
                points[n..].iter_mut().for_each(|p| *p = project(*p));
            }
            judge::relax(&mut points, &mapped, n, spacing, ROUNDS, project, &|_| up);
            // From the flat settle a small, tight patch can fold where the settle from the points as built does not: an
            // uncleaned candidate gets that second try (the old way).
            let first = &settled[distinct[k]];
            if flat && n <= retry_border() && judge::any_bad(&points, &mapped, normal) && mapped == first.0 {
                points = first.2.iter().map(|&i| built[i as usize]).collect();
                points[n..].iter_mut().for_each(|p| *p = project(*p));
                judge::relax(&mut points, &mapped, n, spacing, ROUNDS, project, &|_| up);
            }
            phase(9, t);
            if judge::any_bad(&points, &mapped, normal) {
                return None;
            }
            let squint = obj::squint_count(&points, &mapped);
            Some((price(&points, &mapped), mapped, points, squint))
        }),
        None => done,
    };
    let evaluated: Vec<Option<(f64, Vec<[u32; 4]>, Vec<V3>, Vec<u32>, Option<usize>, usize)>> = (0..settled.len())
        .map(|k| {
            let at = distinct.iter().position(|&d| d == rep[k]).unwrap();
            done[at].as_ref().map(|(score, mapped, points, squint)| (*score, mapped.clone(), points.clone(), Vec::new(), settled[k].3, *squint))
        })
        .collect();
    let mut clean: Vec<_> = evaluated.into_iter().flatten().collect();
    if debug() {
        for c in &clean {
            eprintln!("TILE candidate rank={:?} quads={} score={:.2} game={:.2} squint={}", c.4, c.1.len(), c.0, judge::score(&c.2, &c.1, par), c.5);
        }
    }
    // The squarest, and among near ties the one whose quad count is nearest the wanted one. Four sides keep the best
    // template unless a search fill beats it by `TEMPLATE_MARGIN`.
    let top = clean.iter().map(|c| c.0).fold(f64::MIN, f64::max);
    let best_template = clean.iter().filter(|c| c.4.is_none()).map(|c| c.0).fold(f64::MIN, f64::max);
    // (A template that squints more than the best fill does not get the margin.)
    let squint_of = |score: f64| clean.iter().filter(|c| c.0 == score).map(|c| c.5).min().unwrap_or(0);
    if sides.len() <= 4 && best_template >= top - TEMPLATE_MARGIN && squint_of(best_template) <= squint_of(top) {
        clean.retain(|c| c.4.is_none() && c.0 >= best_template);
    }
    let top = clean.iter().map(|c| c.0).fold(f64::MIN, f64::max);
    let off_par = |count: usize| (count as f64 / par).ln().abs();
    if clean.is_empty() && debug() {
        eprintln!("TILE refused border={n} sides={:?}: every candidate folds", sides.iter().map(|s| s.len() - 1).collect::<Vec<_>>());
    }
    let (score, quads, points, _, rank, _) = clean.into_iter().filter(|c| c.0 >= top - TIE).min_by(|x, y| off_par(x.1.len()).total_cmp(&off_par(y.1.len())).then(y.0.total_cmp(&x.0)))?;
    let base = first;
    let to_global = |i: u32| if (i as usize) < n { border[i as usize] } else { base + i - n as u32 };
    if debug() {
        eprintln!("TILE patch={} border={n} corners={corners} looked={} leaves={} found={found} search={searched:.2}s total={:.2}s quads={} par={par} score={score:.2}", crate::quadfield::patch_now(), search.looked, search.leaves.len(), started.elapsed().as_secs_f64(), quads.len());
    }
    phase(8, started);
    let report = Report { found, winner: rank, score, quads: quads.len(), par, seconds: started.elapsed().as_secs_f64(), sides: sides.len() };
    Some(Found { points: points[n..].to_vec(), quads: quads.iter().map(|q| q.map(to_global)).collect(), report })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A polygon's outline with `per` segments on each side, as positions and runs of ids round it.
    fn outline(corners: &[[f64; 2]], per: &[usize]) -> (Vec<V3>, Vec<Vec<u32>>) {
        let mut positions = Vec::new();
        for (k, c) in corners.iter().enumerate() {
            let d = corners[(k + 1) % corners.len()];
            for s in 0..per[k] {
                let t = s as f64 / per[k] as f64;
                positions.push([c[0] + (d[0] - c[0]) * t, c[1] + (d[1] - c[1]) * t, 0.0]);
            }
        }
        let n = positions.len() as u32;
        let mut sides = Vec::new();
        let mut start = 0u32;
        for &p in per {
            sides.push((0..=p as u32).map(|j| (start + j) % n).collect());
            start += p as u32;
        }
        (positions, sides)
    }

    fn flat(p: V3) -> V3 {
        [p[0], p[1], 0.0]
    }
    fn up(_: V3) -> V3 {
        [0.0, 0.0, 1.0]
    }

    /// Fills the outline, checks that the border stays and the quads close it with none folded, and returns the quad
    /// centres in thousandths, sorted.
    fn centres(corners: &[[f64; 2]], per: &[usize]) -> Vec<[i64; 2]> {
        let (positions, sides) = outline(corners, per);
        let border = positions.len();
        let found = fill(&positions, &sides, &flat, &up).expect("filled");
        let mut all = positions.clone();
        all.extend(&found.points);
        let mut used = HashMap::new();
        for q in &found.quads {
            for k in 0..4 {
                *used.entry((q[k], q[(k + 1) % 4])).or_insert(0) += 1;
            }
        }
        for (&(a, b), &count) in &used {
            assert_eq!(count, 1, "edge {a}-{b} used twice the same way");
            let on_border = (a as usize) < border && b as usize == (a as usize + 1) % border;
            assert!(on_border || used.contains_key(&(b, a)), "edge {a}-{b} has a quad on one side only");
        }
        for i in 0..border as u32 {
            assert!(used.contains_key(&(i, (i + 1) % border as u32)), "border segment {i} left open");
        }
        assert!(!judge::any_bad(&all, &found.quads, &up), "a quad is folded");
        let mut out: Vec<[i64; 2]> = found.quads.iter().map(|q| {
            let m = q.iter().fold([0.0; 2], |s, &i| [s[0] + all[i as usize][0] / 4.0, s[1] + all[i as usize][1] / 4.0]);
            [(m[0] * 1e3).round() as i64, (m[1] * 1e3).round() as i64]
        }).collect();
        out.sort_unstable();
        out
    }

    /// Every quad centre within 3/1000 of one of the reference's, one to one.
    fn assert_near(got: &[[i64; 2]], want: &[[i64; 2]]) {
        assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
        let mut left: Vec<[i64; 2]> = want.to_vec();
        for g in got {
            let at = left.iter().position(|w| (w[0] - g[0]).abs() <= 3 && (w[1] - g[1]).abs() <= 3);
            assert!(at.is_some(), "{g:?} not in {want:?}");
            left.swap_remove(at.unwrap());
        }
    }

    // The references are what `C:\Dev\TileGarden\fill` (the crate this was learned in) gives for the same outlines.

    #[test]
    fn an_ell_is_two_grids_as_the_crate_makes_it() {
        let got = centres(&[[0.0, 0.0], [6.0, 0.0], [6.0, 2.0], [2.0, 2.0], [2.0, 6.0], [0.0, 6.0]], &[6, 2, 4, 4, 2, 6]);
        let crate_made = [[500, 500], [500, 1500], [500, 2500], [500, 3500], [500, 4500], [500, 5500], [1500, 500], [1500, 1500], [1500, 2500], [1500, 3500], [1500, 4500], [1500, 5500], [2500, 500], [2500, 1500], [3500, 500], [3500, 1500], [4500, 500], [4500, 1500], [5500, 500], [5500, 1500]];
        assert_eq!(got, crate_made);
    }

    #[test]
    fn a_hook_is_filled_as_the_crate_fills_it() {
        let got = centres(&[[0.0, 0.0], [6.0, 0.0], [6.0, 4.0], [4.0, 4.0], [4.0, 2.0], [2.0, 2.0], [2.0, 4.0], [0.0, 4.0]], &[6, 4, 2, 2, 2, 2, 2, 4]);
        let crate_made = [[500, 500], [500, 1500], [500, 2500], [500, 3500], [1500, 500], [1500, 1500], [1500, 2500], [1500, 3500], [2500, 500], [2500, 1500], [3500, 500], [3500, 1500], [4500, 500], [4500, 1500], [4500, 2500], [4500, 3500], [5500, 500], [5500, 1500], [5500, 2500], [5500, 3500]];
        assert_eq!(got, crate_made);
    }

    #[test]
    // The slanted ell is read from its canonical corner now (fill/canon.rs): the same layout as the crate's, settled from the other end (and
    // first flat, then on the surface: `prerank`), a few thousandths off: compared within 3/1000.
    fn a_slanted_ell_and_a_house_come_out_as_in_the_crate() {
        let got = centres(&[[0.0, 0.0], [5.0, 0.0], [5.0, 2.0], [2.5, 2.5], [2.0, 5.0], [0.0, 5.0]], &[5, 2, 3, 3, 2, 5]);
        let crate_made = [[519, 4518], [524, 524], [557, 3554], [571, 1569], [585, 2581], [1561, 4560], [1568, 571], [1682, 3679], [1740, 1741], [1793, 2789], [2580, 584], [2788, 1792], [3553, 556], [3678, 1681], [4518, 519], [4560, 1561]];
        assert_near(&got, &crate_made);
        let got = centres(&[[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [2.0, 5.0], [0.0, 3.0]], &[4, 3, 3, 3, 3]);
        let crate_made = [[500, 485], [504, 1447], [527, 2377], [794, 3162], [1355, 3790], [1500, 464], [1504, 1370], [1527, 2203], [1627, 2890], [2000, 3383], [2000, 4377], [2372, 2890], [2473, 2203], [2496, 1370], [2500, 464], [2645, 3790], [3206, 3162], [3473, 2378], [3496, 1446], [3500, 485]];
        assert_near(&got, &crate_made);
    }

    #[test]
    fn a_border_turned_against_the_surface_or_crossing_itself_is_refused() {
        // The L wound the other way round its normal.
        let (positions, mut sides) = outline(&[[0.0, 0.0], [6.0, 0.0], [6.0, 2.0], [2.0, 2.0], [2.0, 6.0], [0.0, 6.0]], &[6, 2, 4, 4, 2, 6]);
        sides.reverse();
        sides.iter_mut().for_each(|s| s.reverse());
        assert!(fill(&positions, &sides, &flat, &up).is_none());
        // A bow tie: seen from above, its border crosses itself.
        let (positions, sides) = outline(&[[0.0, 0.0], [4.0, 4.0], [4.0, 0.0], [0.0, 4.0], [-1.0, 2.0]], &[4, 4, 4, 2, 2]);
        assert!(fill(&positions, &sides, &flat, &up).is_none());
    }
}
