//! Measuring tools for the quad filler: the patch bank (`fill_bank`), Tile Garden levels (`fill_game_levels`) and the
//! mirror-symmetry metric (`symmetry_line`). See docs/quad-filler-plan.md, phase 0, and tools/fill_bank/.

use super::bank::Bank;
use super::fill::alone::{Alone, fill_alone};
use super::tests::{HashSet, overlaps, painted};
use super::*;
use crate::polymesh::PolyMesh;
use crate::sdf_model::{LayerField, layer_fields};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

fn add3(a: V3, b: V3) -> V3 { [a[0] + b[0], a[1] + b[1], a[2] + b[2]] }
fn sub3(a: V3, b: V3) -> V3 { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
fn dot3(a: V3, b: V3) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
fn cross3(a: V3, b: V3) -> V3 { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }
fn norm3(a: V3) -> f64 { dot3(a, a).sqrt() }
fn unit3(a: V3) -> V3 { let l = norm3(a).max(1e-300); [a[0] / l, a[1] / l, a[2] / l] }

/// The game's squareness of a quad (tools/solve_sheet.py `squareness`): shortest over longest side times how little the
/// corners are off a right angle, on the quad's own plane.
pub fn squareness(p: [V3; 4]) -> f64 {
    let sides = [0, 1, 2, 3].map(|i| norm3(sub3(p[(i + 1) % 4], p[i])));
    let normal = cross3(sub3(p[2], p[0]), sub3(p[3], p[1]));
    let mut off = 0.0;
    for i in 0..4 {
        let (u, w) = (unit3(sub3(p[(i + 1) % 4], p[i])), unit3(sub3(p[(i + 3) % 4], p[i])));
        let angle = dot3(u, w).clamp(-1.0, 1.0).acos().to_degrees();
        off += ((if dot3(cross3(u, w), normal) < 0.0 { 360.0 - angle } else { angle }) - 90.0).abs();
    }
    let (lo, hi) = (sides.iter().cloned().fold(f64::MAX, f64::min), sides.iter().cloned().fold(0.0, f64::max));
    lo / hi * (1.0 - off / 4.0 / 90.0).max(0.0)
}

/// Everything the tables report about one filled patch.
#[derive(Default, Clone)]
pub struct Stats {
    pub quads: usize,
    pub triangles: usize,
    pub squareness: f64,
    pub bad: usize,
    pub flipped: usize,
    pub crossing: usize,
    pub folded: usize,
    /// Interior points of valence 3, 5, 6 or more.
    pub interior: [usize; 3],
    /// Interior points with fewer than three faces (doublets).
    pub interior_low: usize,
    pub border_irregular: usize,
    pub euler_ok: bool,
    /// |convex - reflex - 4|: the fewest irregular points any fill of this border can have.
    pub minimum: usize,
    pub knot: usize,
    pub ratio_p90: f64,
    pub convex: usize,
    pub reflex: usize,
}

impl Stats {
    pub fn irregular(&self) -> usize {
        self.interior.iter().sum::<usize>() + self.interior_low + self.border_irregular
    }
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 1.0;
    }
    let at = q * (sorted.len() - 1) as f64;
    let (i, f) = (at.floor() as usize, at - at.floor());
    sorted[i] * (1.0 - f) + sorted[(i + 1).min(sorted.len() - 1)] * f
}

/// `turn[i]` is the signed turn (degrees, convex positive) of border point `i`; the border points are ids `0..turn.len()` in
/// loop order. `normal` is the surface normal, `size` the quad edge wanted (for crossings).
pub fn stats(points: &[V3], quads: &[[u32; 4]], triangles: &[[u32; 3]], turn: &[f64], normal: &dyn Fn(V3) -> V3, size: f64) -> Stats {
    let border = turn.len();
    let mut s = Stats { quads: quads.len(), triangles: triangles.len(), ..Default::default() };
    let at = |i: u32| points[i as usize];
    let mut sq = 0.0;
    for q in quads {
        sq += squareness(q.map(at));
        let corner_bad = (0..4).any(|k| {
            let [p, n, b] = [k, k + 1, k + 3].map(|j| at(q[j % 4]));
            !(30.0..=150.0).contains(&dot3(unit3(sub3(n, p)), unit3(sub3(b, p))).clamp(-1.0, 1.0).acos().to_degrees())
        });
        s.bad += corner_bad as usize;
        let mid = (0..4).fold([0.0; 3], |m, k| add3(m, at(q[k])));
        let mid = mid.map(|x| x / 4.0);
        let face_normal = (0..4).fold([0.0; 3], |a, k| add3(a, cross3(at(q[k]), at(q[(k + 1) % 4]))));
        s.flipped += (dot3(face_normal, normal(mid)) < 0.0) as usize;
    }
    s.squareness = sq / quads.len().max(1) as f64;
    let faces: Vec<Vec<u32>> = quads.iter().map(|q| q.to_vec()).chain(triangles.iter().map(|t| t.to_vec())).collect();
    let (crossing, folded, _) = overlaps(points, &faces, size);
    (s.crossing, s.folded) = (crossing, folded);
    // Valences, border points, the usual valence of each border point.
    let mut valence: BTreeMap<u32, usize> = BTreeMap::new();
    let mut graph: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for f in &faces {
        for k in 0..f.len() {
            *valence.entry(f[k]).or_default() += 1;
            graph.entry(f[k]).or_default().insert(f[(k + 1) % f.len()]);
            graph.entry(f[(k + 1) % f.len()]).or_default().insert(f[k]);
        }
    }
    let usual = |i: usize| if turn[i] > 50.0 { 1 } else if turn[i] < -50.0 { 3 } else { 2 };
    s.convex = turn.iter().filter(|&&t| t > 50.0).count();
    s.reflex = turn.iter().filter(|&&t| t < -50.0).count();
    s.minimum = (s.convex as i64 - s.reflex as i64 - 4).unsigned_abs() as usize;
    let mut irregular: BTreeSet<u32> = BTreeSet::new();
    let (mut int_sum, mut border_sum) = (0i64, 0i64);
    for (&p, &v) in &valence {
        if (p as usize) < border {
            border_sum += usual(p as usize) as i64 - v as i64;
            if v != usual(p as usize) {
                s.border_irregular += 1;
                irregular.insert(p);
            }
        } else {
            int_sum += 4 - v as i64;
            if v != 4 {
                if v < 3 {
                    s.interior_low += 1;
                } else {
                    s.interior[match v { 3 => 0, 5 => 1, _ => 2 }] += 1;
                }
                irregular.insert(p);
            }
        }
    }
    s.euler_ok = triangles.is_empty() && int_sum + border_sum == 4 - (s.convex as i64 - s.reflex as i64);
    // Knot: most irregular points (itself included) within two edges of one of them.
    for &i in &irregular {
        let mut d: BTreeMap<u32, usize> = BTreeMap::from([(i, 0)]);
        let mut queue = VecDeque::from([i]);
        while let Some(x) = queue.pop_front() {
            if d[&x] >= 2 {
                continue;
            }
            for &y in &graph[&x] {
                if !d.contains_key(&y) {
                    d.insert(y, d[&x] + 1);
                    queue.push_back(y);
                }
            }
        }
        s.knot = s.knot.max(d.keys().filter(|y| irregular.contains(y)).count());
    }
    // Size ratio of quads that share an edge, size = square root of the area.
    let size_of = |q: &[u32; 4]| {
        let [a, b, c, d] = q.map(at);
        (0.5 * (norm3(cross3(sub3(b, a), sub3(c, a))) + norm3(cross3(sub3(c, a), sub3(d, a))))).sqrt()
    };
    let mut across: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    for (i, q) in quads.iter().enumerate() {
        for k in 0..4 {
            let (a, b) = (q[k], q[(k + 1) % 4]);
            across.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    let sizes: Vec<f64> = quads.iter().map(size_of).collect();
    let mut ratios: Vec<f64> = across.values().filter(|v| v.len() == 2).map(|v| sizes[v[0]].max(sizes[v[1]]) / sizes[v[0]].min(sizes[v[1]]).max(1e-300)).collect();
    ratios.sort_by(f64::total_cmp);
    s.ratio_p90 = percentile(&ratios, 0.9);
    s
}

/// Signed turn at each of `border` points in loop order, convex positive: turns about the surface normal there, the whole
/// loop flipped when its turns add up negative (a loop with its interior on the left turns about +360 degrees in all).
pub fn turns(border: &[V3], normal_at: &dyn Fn(V3) -> V3) -> Vec<f64> {
    let n = border.len();
    let raw: Vec<f64> = (0..n).map(|k| {
        let (a, b, c) = (border[(k + n - 1) % n], border[k], border[(k + 1) % n]);
        let (u, w) = (sub3(b, a), sub3(c, b));
        dot3(cross3(u, w), normal_at(b)).atan2(dot3(u, w)).to_degrees()
    }).collect();
    let sign = if raw.iter().sum::<f64>() >= 0.0 { 1.0 } else { -1.0 };
    raw.into_iter().map(|t| sign * t).collect()
}

/// `chamfers` false is what the patch pipeline lays out and projects on; true is the surface the harness measures against.
fn layers_of(path: &str, chamfers: bool) -> Vec<LayerField> {
    let file = crate::sdf_file::SdfFile::load(std::path::Path::new(path)).unwrap_or_else(|e| panic!("{path}: {e:?}"));
    layer_fields(&file).into_iter().filter(|f| !f.hidden).map(|f| if chamfers { f } else { f.without_chamfers() }).collect()
}

struct Row {
    model: String,
    id: u32,
    sides: usize,
    flat: bool,
    alone: Alone,
    stats: Stats,
    matches: bool,
    /// What the full run made: quads and way.
    truth: (usize, Option<usize>),
    seconds: f64,
}

fn key(r: &Row) -> f64 {
    // What "worst" means: broken quads first, then squareness and irregular points beyond the fewest the border needs.
    3.0 * (r.stats.flipped + r.stats.folded + r.stats.crossing) as f64 + r.stats.bad as f64 + 2.0 * r.stats.irregular().saturating_sub(r.stats.minimum) as f64 + 30.0 * (1.0 - r.stats.squareness)
}

/// GEODE_BANK=<dir> (default target/bank), GEODE_BANK_ONLY=<substring of a bank file name>. Refills every banked patch alone.
#[test]
#[ignore = "reads the patch bank written by GEODE_BANK runs (tools/fill_bank/dump.sh)"]
fn fill_bank() {
    let dir = std::path::PathBuf::from(std::env::var("GEODE_BANK").unwrap_or_else(|_| "target/bank".into()));
    let only = std::env::var("GEODE_BANK_ONLY").unwrap_or_default();
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "bank") && p.file_name().unwrap().to_string_lossy().contains(&only)).collect();
    files.sort();
    let (started, d) = (std::time::Instant::now(), super::patches::Options::default());
    let mut all: Vec<Row> = Vec::new();
    println!("model patch sides flat quads bad flip cross fold sq irr(i3,i5,i6+,i2|border) min knot p90 euler ms replay");
    for file in &files {
        let bank = Bank::read(file);
        let model = file.file_stem().unwrap().to_string_lossy().into_owned();
        let layers = layers_of(&bank.sdf, false);
        let distance = |p: V3| layers.iter().filter_map(|l| l.distance(p)).reduce(f64::min);
        let measured = layers_of(&bank.sdf, true);
        let measure = |p: V3| measured.iter().filter_map(|l| l.distance(p)).reduce(f64::min);
        let (size, target) = (bank.size, bank.target);
        let project = |p: V3| project_safe(&distance, p, size * 1e-2);
        let normal = |p: V3| unit3(gradient(&distance, p, target * 1e-3));
        let off = |p: V3| distance(p).map_or(0.0, f64::abs) / target;
        let normal_measured = |p: V3| unit3(gradient(&measure, p, target * 1e-3));
        let ids: Vec<u32> = std::env::var("GEODE_BANK_PATCH").map(|v| v.split(',').map(|x| x.parse().unwrap()).collect()).unwrap_or_default();
        let rows: Vec<Row> = bank.entries.par_iter().filter(|e| ids.is_empty() || ids.contains(&(e.id as u32))).map(|e| {
            if !ids.is_empty() {
                let k = e.sides.len();
                let angle = |i: usize| {
                    let (a, b) = (&e.sides[i], &e.sides[(i + k - 1) % k]);
                    let (u, v) = (unit3(sub3(a[1], a[0])), unit3(sub3(b[b.len() - 2], a[0])));
                    dot3(u, v).clamp(-1.0, 1.0).acos().to_degrees()
                };
                let length = |s: &Vec<V3>| s.windows(2).map(|w| norm3(sub3(w[1], w[0]))).sum::<f64>() / target;
                println!("BORDER {} whole={} counts={:?} lengths={:.1?} corner_angles={:.0?} at={:.2?}", e.id, e.whole, e.sides.iter().map(|s| s.len() - 1).collect::<Vec<_>>(), e.sides.iter().map(length).collect::<Vec<_>>(), (0..k).map(angle).collect::<Vec<_>>(), e.sides[0][0]);
            }
            // GEODE_BANK_RECOUNT=c1,c2,..: the chosen patches' sides respaced evenly to these counts (what other counts would give).
            let recount: Vec<usize> = std::env::var("GEODE_BANK_RECOUNT").map(|v| v.split(',').map(|x| x.parse().unwrap()).collect()).unwrap_or_default();
            let sides: Vec<Vec<V3>> = if recount.len() == e.sides.len() && !ids.is_empty() {
                e.sides.iter().zip(&recount).map(|(s, &c)| {
                    let at: Vec<f64> = std::iter::once(0.0).chain(s.windows(2).scan(0.0, |t, w| { *t += norm3(sub3(w[1], w[0])); Some(*t) })).collect();
                    let total = at[at.len() - 1];
                    (0..=c).map(|k| {
                        let want = total * k as f64 / c as f64;
                        let j = at.partition_point(|&x| x < want).clamp(1, s.len() - 1);
                        let f = ((want - at[j - 1]) / (at[j] - at[j - 1]).max(1e-300)).clamp(0.0, 1.0);
                        let p = add3(s[j - 1], [(s[j][0] - s[j - 1][0]) * f, (s[j][1] - s[j - 1][1]) * f, (s[j][2] - s[j - 1][2]) * f]);
                        if k == 0 || k == c { p } else { project(p) }
                    }).collect()
                }).collect()
            } else {
                e.sides.clone()
            };
            let alone = fill_alone(&sides, e.whole, bank.tris, &project, &normal, &off, d.rounds, d.relax_rounds);
            if !ids.is_empty() {
                println!("WAY {} {:?}", e.id, alone.way);
            }
            // Border points: the patch's own corners are convex or reflex by the turn there, all the others straight.
            let mut turn = vec![0.0; alone.border];
            let measured = turns(&alone.points[..alone.border], &normal);
            // A turn near 180 is a needle's tip, convex whatever its sign; with 4 corners or fewer all are taken as convex (the turns
            // measured on curved, twisted patches are too noisy to call one reflex).
            // A turn near 180 is a needle's tip, convex whatever its sign; with 4 corners or fewer all are taken as convex (the turns
            // measured on curved, twisted patches are too noisy to call one reflex).
            if std::env::var_os("GEODE_BANK_TURNS").is_some() {
                println!("TURNS {} {} {:?}", model, e.id, alone.sides.iter().map(|side| measured[side[0] as usize].round()).collect::<Vec<_>>());
            }
            alone.sides.iter().for_each(|side| turn[side[0] as usize] = if alone.sides.len() <= 4 || !(-150.0..0.0).contains(&measured[side[0] as usize]) { 90.0 } else { -90.0 });
            let stats = stats(&alone.points, &alone.quads, &alone.triangles, &turn, &normal_measured, target);
            if let (false, Ok(out)) = (ids.is_empty(), std::env::var("GEODE_BANK_DUMP")) {
                let mut text = format!("b {}
", alone.border);
                alone.points.iter().for_each(|p| text += &format!("v {} {} {}
", p[0], p[1], p[2]));
                alone.quads.iter().for_each(|q| text += &format!("f {} {} {} {}
", q[0], q[1], q[2], q[3]));
                alone.sides.iter().for_each(|side| text += &format!("c {}
", side[0]));
                std::fs::write(format!("{out}_{}.txt", e.id), text).unwrap();
            }
            let matches = alone.before == e.truth_quads && alone.way == e.truth_way;
            let seconds = alone.seconds;
            Row { model: model.clone(), id: e.id, sides: e.sides.len(), flat: e.whole, alone, stats, matches, truth: (e.truth_quads, e.truth_way), seconds }
        }).collect();
        let sum = |f: &dyn Fn(&Row) -> usize| rows.iter().map(f).sum::<usize>();
        let fine = rows.iter().filter(|r| r.alone.way.is_some()).count();
        let sq = rows.iter().map(|r| r.stats.squareness * r.stats.quads as f64).sum::<f64>() / sum(&|r| r.stats.quads).max(1) as f64;
        for r in &rows {
            let s = &r.stats;
            println!("{} {} {} {} {} {} {} {} {} {:.3} ({},{},{},{}|{}) {} {} {:.2} {} {:.0} {}", r.model, r.id, r.sides, r.flat as u8, s.quads, s.bad, s.flipped, s.crossing, s.folded, s.squareness, s.interior[0], s.interior[1], s.interior[2], s.interior_low, s.border_irregular, s.minimum, s.knot, s.ratio_p90, if s.euler_ok { "ok" } else if r.alone.way.is_none() { "unfilled" } else { "EULER" }, 1000.0 * r.seconds, if r.matches { "same" } else { "DIFF" });
        }
        println!("TOTAL {model}: patches={} filled={fine} quads={} bad={} ({:.2}%) flipped={} crossing={} folded={} sq={sq:.3} irr_int(3,5,6+,2)=({},{},{},{}) irr_border={} minimum={} euler_fail={} knot_max={} knot>=3={} p90_max={:.2} replay_diff={} seconds={:.1}",
            rows.len(), sum(&|r| r.stats.quads), sum(&|r| r.stats.bad), 100.0 * sum(&|r| r.stats.bad) as f64 / sum(&|r| r.stats.quads).max(1) as f64, sum(&|r| r.stats.flipped), sum(&|r| r.stats.crossing), sum(&|r| r.stats.folded),
            sum(&|r| r.stats.interior[0]), sum(&|r| r.stats.interior[1]), sum(&|r| r.stats.interior[2]), sum(&|r| r.stats.interior_low), sum(&|r| r.stats.border_irregular), sum(&|r| r.stats.minimum),
            rows.iter().filter(|r| r.alone.way.is_some() && !r.stats.euler_ok && r.stats.triangles == 0).count(), rows.iter().map(|r| r.stats.knot).max().unwrap_or(0), rows.iter().filter(|r| r.stats.knot >= 3).count(),
            rows.iter().map(|r| r.stats.ratio_p90).fold(0.0, f64::max), rows.iter().filter(|r| !r.matches).count(), rows.iter().map(|r| r.seconds).sum::<f64>());
        all.extend(rows);
    }
    // Grand totals, by sides too.
    let total = |rows: &[&Row]| {
        let q: usize = rows.iter().map(|r| r.stats.quads).sum();
        let bad: usize = rows.iter().map(|r| r.stats.bad).sum();
        let sq = rows.iter().map(|r| r.stats.squareness * r.stats.quads as f64).sum::<f64>() / q.max(1) as f64;
        let irr = |f: &dyn Fn(&Stats) -> usize| rows.iter().map(|r| f(&r.stats)).sum::<usize>();
        format!("patches={} quads={q} bad={:.2}% flipped={} crossing={} folded={} sq={sq:.3} irr_int(3,5,6+,2)=({},{},{},{}) irr_border={} irr_total={} minimum={} excess={} knot>=3={} knot_max={} p90_mean={:.3} euler_fail={} replay_diff={} seconds={:.1}",
            rows.len(), 100.0 * bad as f64 / q.max(1) as f64, irr(&|s| s.flipped), irr(&|s| s.crossing), irr(&|s| s.folded), irr(&|s| s.interior[0]), irr(&|s| s.interior[1]), irr(&|s| s.interior[2]), irr(&|s| s.interior_low), irr(&|s| s.border_irregular), irr(&|s| s.irregular()), irr(&|s| s.minimum),
            rows.iter().map(|r| r.stats.irregular().saturating_sub(r.stats.minimum)).sum::<usize>(), rows.iter().filter(|r| r.stats.knot >= 3).count(), rows.iter().map(|r| r.stats.knot).max().unwrap_or(0),
            rows.iter().map(|r| r.stats.ratio_p90).sum::<f64>() / rows.len().max(1) as f64, rows.iter().filter(|r| r.alone.way.is_some() && !r.stats.euler_ok && r.stats.triangles == 0).count(), rows.iter().filter(|r| !r.matches).count(), rows.iter().map(|r| r.seconds).sum::<f64>())
    };
    let everything: Vec<&Row> = all.iter().collect();
    println!("BANK TOTAL {}", total(&everything));
    for sides in 3..=8 {
        let some: Vec<&Row> = all.iter().filter(|r| if sides == 8 { r.sides >= 8 } else { r.sides == sides }).collect();
        if !some.is_empty() {
            println!("BANK SIDES {sides}{}: {}", if sides == 8 { "+" } else { "" }, total(&some));
        }
    }
    println!("BANK wall time {:.1} s for {} patches in {} banks", started.elapsed().as_secs_f64(), all.len(), files.len());
    if super::fill::tile::phases_on() {
        let p: Vec<String> = super::fill::tile::PHASE_US.iter().map(|a| format!("{:.2}", a.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6)).collect();
        println!("PHASES thread-seconds: {}", p.join(" "));
    }
    for r in all.iter().filter(|r| !r.matches) {
        println!("REPLAY DIFF {} patch {}: full run {} quads way {:?}, alone {} quads way {:?}", r.model, r.id, r.truth.0, r.truth.1, r.alone.before, r.alone.way);
    }
    println!("check: patches of 4 sides or fewer with a reflex corner: {}", all.iter().filter(|r| r.sides <= 4 && r.stats.reflex > 0).count());
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by(|&a, &b| key(&all[b]).total_cmp(&key(&all[a])).then(a.cmp(&b)));
    println!("WORST 20 (key = 3*(flipped+folded+crossing) + bad + 2*(irregular - minimum) + 30*(1 - squareness))");
    for &i in order.iter().take(20) {
        let (r, s) = (&all[i], &all[i].stats);
        println!("  {} patch {} sides {} quads {} key {:.1} bad {} flipped {} fold {} sq {:.3} irregular {} (min {}) knot {}{}", r.model, r.id, r.sides, s.quads, key(r), s.bad, s.flipped, s.folded, s.squareness, s.irregular(), s.minimum, s.knot, if r.matches { "" } else { "  [REPLAY DIFF]" });
    }
    worst_picture(&all, &order[..20.min(order.len())], &dir.join("worst.png"), &dir);
}

/// The worst patches side by side, each seen from above its middle, scaled to one cell. Red: a corner under 30 or over 150
/// degrees; blue: turned over; orange: next to an irregular interior point.
fn worst_picture(all: &[Row], pick: &[usize], path: &std::path::Path, dir: &std::path::Path) {
    let (mut positions, mut faces, mut colours): (Vec<[f32; 3]>, Vec<Vec<u32>>, Vec<[f32; 3]>) = (Vec::new(), Vec::new(), Vec::new());
    let mut lines: HashSet<(u32, u32)> = HashSet::default();
    let mut banks: BTreeMap<String, (LayerField, Bank)> = BTreeMap::new();
    let _ = &mut banks;
    for (slot, &i) in pick.iter().enumerate() {
        let r = &all[i];
        let bank = Bank::read(&dir.join(format!("{}.bank", r.model)));
        let layers = layers_of(&bank.sdf, true);
        let distance = |p: V3| layers.iter().filter_map(|l| l.distance(p)).reduce(f64::min);
        let normal = |p: V3| unit3(gradient(&distance, p, bank.target * 1e-3));
        let a = &r.alone;
        let centre = a.points.iter().fold([0.0; 3], |m, &p| add3(m, p)).map(|x| x / a.points.len() as f64);
        let n = normal(centre);
        let up = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let x = unit3(cross3(up, n));
        let y = cross3(n, x);
        let (s, c) = (0.35f64.sin(), 0.35f64.cos());
        let local: Vec<V3> = a.points.iter().map(|&p| {
            let q = sub3(p, centre);
            let (u, v, w) = (dot3(q, x), dot3(q, y), dot3(q, n));
            [u, c * v + s * w, -s * v + c * w]
        }).collect();
        let reach = local.iter().fold(1e-9f64, |m, p| m.max(p[0].abs()).max(p[1].abs()));
        let (col, row) = ((slot % 5) as f64, (slot / 5) as f64);
        let base = positions.len() as u32;
        positions.extend(local.iter().map(|p| [(p[0] / reach + 2.4 * col) as f32, (p[1] / reach - 2.4 * row) as f32, (p[2] / reach) as f32]));
        let mut valence = vec![0usize; a.points.len()];
        a.quads.iter().for_each(|q| q.iter().for_each(|&j| valence[j as usize] += 1));
        for q in &a.quads {
            let at = |k: usize| a.points[q[k % 4] as usize];
            let bad = (0..4).any(|k| !(30.0..=150.0).contains(&dot3(unit3(sub3(at(k + 1), at(k))), unit3(sub3(at(k + 3), at(k)))).clamp(-1.0, 1.0).acos().to_degrees()));
            let mid = (0..4).fold([0.0; 3], |m, k| add3(m, at(k))).map(|v| v / 4.0);
            let normal_face = (0..4).fold([0.0; 3], |m, k| add3(m, cross3(at(k), at(k + 1))));
            let turned = dot3(normal_face, normal(mid)) < 0.0;
            let odd = q.iter().any(|&j| j as usize >= a.border && valence[j as usize] != 4);
            colours.push(if turned { [0.1, 0.3, 0.95] } else if bad { [0.9, 0.15, 0.1] } else if odd { [1.0, 0.75, 0.35] } else { [0.85, 0.85, 0.85] });
            faces.push(q.iter().map(|&j| j + base).collect());
            for k in 0..4 {
                let (p, q2) = (q[k] + base, q[(k + 1) % 4] + base);
                lines.insert((p.min(q2), p.max(q2)));
            }
        }
    }
    if faces.is_empty() {
        return;
    }
    let mesh = PolyMesh { positions, faces, ..Default::default() };
    painted(&mesh, &path.to_string_lossy(), 0.0, Some(&|i| colours[i]), &lines);
    println!("worst patches picture (in the order of the WORST list, left to right, top to bottom): {}", path.display());
}

// ---------------------------------------------------------------------------------------------------------------------
// Mirror symmetry (phase 0 step 4)

/// Which coordinate planes (axis, plane position) the field mirrors about: `distance` is sampled at random points of the box
/// round `low..high` and at their mirror images; planes through 0 and through the box middle are tried.
pub fn mirror_planes(distance: &dyn Fn(V3) -> Option<f64>, low: V3, high: V3, scale: f64) -> Vec<(usize, f64)> {
    let mut seed = 0x2545F4914F6CDD1Du64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let samples: Vec<V3> = (0..3000).map(|_| [0, 1, 2].map(|a| low[a] - 0.1 * (high[a] - low[a]) + 1.2 * (high[a] - low[a]) * random())).collect();
    let mut found = Vec::new();
    for axis in 0..3 {
        let mut planes = vec![0.0, 0.5 * (low[axis] + high[axis])];
        planes.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        for plane in planes {
            let worst = samples.iter().map(|&p| {
                let mut q = p;
                q[axis] = 2.0 * plane - p[axis];
                match (distance(p), distance(q)) {
                    (Some(a), Some(b)) => (a - b).abs(),
                    (None, None) => 0.0,
                    _ => f64::INFINITY,
                }
            }).fold(0.0, f64::max);
            if worst < 1e-6 * scale {
                found.push((axis, plane));
            }
        }
    }
    found
}

/// `SYM axis=x plane=0.000 twin=97.3 patches=a/b/on quads=A/B/on` for every plane the field mirrors about, or `SYM none`:
/// the share of the quad vertices that have a vertex within `0.1 * target` where the plane mirrors them, and how many
/// patches and quads lie on each side (by their middles; `on` is within a tenth of an edge of the plane).
pub fn symmetry_line(distance: &dyn Fn(V3) -> Option<f64>, positions: &[V3], faces: &[Vec<u32>], spans: &[(usize, usize)], target: f64) -> String {
    let used: BTreeSet<u32> = faces.iter().flatten().copied().collect();
    let used: Vec<V3> = used.into_iter().map(|i| positions[i as usize]).collect();
    if used.is_empty() {
        return "SYM none".into();
    }
    let low = [0, 1, 2].map(|a| used.iter().map(|p| p[a]).fold(f64::MAX, f64::min));
    let high = [0, 1, 2].map(|a| used.iter().map(|p| p[a]).fold(f64::MIN, f64::max));
    let scale = (0..3).map(|a| high[a] - low[a]).fold(0.0, f64::max);
    let planes = mirror_planes(distance, low, high, scale);
    if planes.is_empty() {
        return "SYM none".into();
    }
    let cell = target;
    let key = |p: V3| [0, 1, 2].map(|a| (p[a] / cell).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (i, &p) in used.iter().enumerate() {
        grid.entry(key(p)).or_default().push(i);
    }
    let mid = |f: &[u32]| f.iter().fold([0.0; 3], |m, &j| add3(m, positions[j as usize])).map(|x| x / f.len() as f64);
    let mut out = Vec::new();
    for (axis, plane) in planes {
        let twin = used.par_iter().filter(|&&p| {
            let mut q = p;
            q[axis] = 2.0 * plane - p[axis];
            let k = key(q);
            (-1..=1).any(|i| (-1..=1).any(|j| (-1..=1).any(|l| grid.get(&[k[0] + i, k[1] + j, k[2] + l]).is_some_and(|c| c.iter().any(|&n| norm3(sub3(used[n], q)) < 0.1 * target)))))
        }).count();
        let side = |x: f64| if (x - plane).abs() < 0.1 * target { 2 } else if x < plane { 0 } else { 1 };
        let (mut quads, mut patches) = ([0usize; 3], [0usize; 3]);
        for &(first, end) in spans {
            let m = faces[first..end].iter().fold([0.0; 3], |m, f| add3(m, mid(f))).map(|x| x / (end - first).max(1) as f64);
            if end > first {
                patches[side(m[axis])] += 1;
            }
            for f in &faces[first..end] {
                quads[side(mid(f)[axis])] += 1;
            }
        }
        out.push(format!("SYM axis={} plane={plane:.3} twin={:.2} patches={}/{}/{} quads={}/{}/{}", ["x", "y", "z"][axis], 100.0 * twin as f64 / used.len() as f64, patches[0], patches[1], patches[2], quads[0], quads[1], quads[2]));
    }
    out.join("\nSYM ")
}

#[test]
fn a_mirrored_sheet_is_found_symmetric_and_a_shifted_one_is_not() {
    // A box about (0, 0.3, 0): mirrors about x = 0, z = 0 and (through the box middle) y = 0.3, but not y = 0.
    let field = |p: V3| Some((p[0].abs() - 1.0).max((p[1] - 0.3).abs() - 0.5).max(p[2].abs() - 0.7));
    let planes = mirror_planes(&field, [-1.0, -0.2, -0.7], [1.0, 0.8, 0.7], 2.0);
    assert_eq!(planes.iter().map(|p| (p.0, (p.1 * 100.0).round())).collect::<Vec<_>>(), vec![(0, 0.0), (1, 30.0), (2, 0.0)]);
    let positions: Vec<V3> = vec![[-1.0, 0.0, 0.0], [-0.5, 0.0, 0.0], [0.5, 0.0, 0.0], [1.0, 0.0, 0.0], [-1.0, 1.0, 0.0], [-0.5, 1.0, 0.0], [0.5, 1.0, 0.0], [1.3, 1.0, 0.0]];
    let faces = vec![vec![0, 1, 5, 4], vec![2, 3, 7, 6]];
    let line = symmetry_line(&field, &positions, &faces, &[(0, 1), (1, 2)], 1.0);
    assert!(line.starts_with("SYM axis=x plane=0.000 twin=75.00 patches=1/1/0 quads=1/1/0"), "{line}");
}

// ---------------------------------------------------------------------------------------------------------------------
// Tile Garden levels (phase 0 step 3)

/// GEODE_GAME=<dir> (default target/game): fills every Tile Garden level without a hole with the current filler (`fill_alone`,
/// a flat patch: `whole`, projection and normal of the plane) from the border the player gets (tools/fill_bank/game_levels.py),
/// then lets that script lift, relax and score the fills against the best player solves. GEODE_GAME_EXPORT=1 exports again.
#[test]
#[ignore = "needs python, node and E:/_TileGarden (tools/fill_bank/game_levels.py)"]
fn fill_game_levels() {
    let dir = std::path::PathBuf::from(std::env::var("GEODE_GAME").unwrap_or_else(|_| "target/game".into()));
    let script = "tools/fill_bank/game_levels.py";
    let have = std::fs::read_dir(&dir).map(|d| d.filter_map(|e| e.ok()).any(|e| e.path().extension().is_some_and(|x| x == "level"))).unwrap_or(false);
    if !have || std::env::var_os("GEODE_GAME_EXPORT").is_some() {
        let status = std::process::Command::new("python").args([script, "export", &dir.to_string_lossy()]).status().unwrap();
        assert!(status.success());
    }
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "level")).collect();
    let only = std::env::var("GEODE_GAME_ONLY").unwrap_or_default();
    files.retain(|p| p.file_stem().unwrap().to_string_lossy().contains(&only));
    files.sort();
    let d = super::patches::Options::default();
    let flat_normal = |_: V3| [0.0, 0.0, 1.0];
    let identity = |p: V3| p;
    let off = |_: V3| 0.0;
    let started = std::time::Instant::now();
    println!("level corners sides quads way flipped bad sq irr(i3,i5,i6+,i2|border) knot p90 euler ms");
    let out: Vec<String> = files.par_iter().map(|path| {
        let text = std::fs::read_to_string(path).unwrap();
        let mut lines = text.lines();
        let id = lines.next().unwrap().to_string();
        let _par: usize = lines.next().unwrap().parse().unwrap();
        let _curved = lines.next().unwrap();
        let n: usize = lines.next().unwrap().parse().unwrap();
        let rows: Vec<(V3, i32, bool)> = lines.take(n).map(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            ([w[0].parse().unwrap(), w[1].parse().unwrap(), 0.0], w[2].parse().unwrap(), w[3] == "1")
        }).collect();
        // Counter-clockwise, the interior on the left, as the plane's normal (0, 0, 1) wants.
        let area: f64 = (0..n).map(|i| rows[i].0[0] * rows[(i + 1) % n].0[1] - rows[(i + 1) % n].0[0] * rows[i].0[1]).sum();
        let mut order: Vec<usize> = (0..n).collect();
        if area < 0.0 {
            order.reverse();
        }
        let is_corner = |i: usize| rows[i].1 != 0 || rows[i].2;
        let first = (0..n).find(|&k| is_corner(order[k])).unwrap();
        order.rotate_left(first);
        let corner = |k: usize| is_corner(order[k]);
        let corners: Vec<usize> = (0..n).filter(|&k| corner(k)).collect();
        let sides: Vec<Vec<V3>> = (0..corners.len()).map(|j| {
            let (a, b) = (corners[j], corners[(j + 1) % corners.len()]);
            let end = if b > a { b } else { b + n };
            (a..=end).map(|k| rows[order[k % n]].0).collect()
        }).collect();
        let alone = fill_alone(&sides, true, 0.0, &identity, &flat_normal, &off, d.rounds, d.relax_rounds);
        let turn: Vec<f64> = (0..n).map(|k| 90.0 * rows[order[k]].1 as f64).collect();
        let s = stats(&alone.points, &alone.quads, &alone.triangles, &turn, &flat_normal, 1.0);
        let mut fill = format!("b {}\n", order.iter().map(|k| k.to_string()).collect::<Vec<_>>().join(" "));
        for p in &alone.points {
            fill += &format!("v {:?} {:?}\n", p[0], p[1]);
        }
        for q in &alone.quads {
            fill += &format!("f {} {} {} {}\n", q[0], q[1], q[2], q[3]);
        }
        // Triangles (an odd border) on lines of their own: the scorer reads quads only.
        for t in &alone.triangles {
            fill += &format!("t {} {} {}\n", t[0], t[1], t[2]);
        }
        std::fs::write(path.with_extension("fill"), fill).unwrap();
        format!("{id} {} {} {} {:?} {} {} {:.3} ({},{},{}|{}) {} {:.2} {} {:.0}", turn.iter().filter(|&&t| t != 0.0).count(), sides.len(), s.quads, alone.way, s.flipped, s.bad, s.squareness, s.interior[0], s.interior[1], s.interior[2], s.border_irregular, s.knot, s.ratio_p90, if s.euler_ok { "ok" } else if alone.way.is_none() { "unfilled" } else { "EULER" }, 1000.0 * alone.seconds)
    }).collect();
    out.iter().for_each(|l| println!("{l}"));
    println!("filled {} levels in {:.1} s; scoring against the player solves:", files.len(), started.elapsed().as_secs_f64());
    let status = std::process::Command::new("python").args([script, "score", &dir.to_string_lossy()]).status().unwrap();
    assert!(status.success());
}

// ---------------------------------------------------------------------------------------------------------------------
// Equivariance and determinism of the filler (plan, Phase 1 step 1)

/// A patch's fill reduced to what the comparison needs: every point, and every quad's middle.
fn shape(a: &Alone, back: &dyn Fn(V3) -> V3) -> (Vec<V3>, Vec<V3>) {
    let points: Vec<V3> = a.points.iter().map(|&p| back(p)).collect();
    let middles = a.quads.iter().map(|q| q.iter().fold([0.0; 3], |m, &i| add3(m, points[i as usize])).map(|x| x / 4.0)).collect();
    (points, middles)
}

/// The largest distance, in either direction, from a point of one set to the nearest point of the other (infinite for sets of
/// different size).
fn set_gap(a: &[V3], b: &[V3]) -> f64 {
    if a.len() != b.len() {
        return f64::INFINITY;
    }
    let near = |from: &[V3], to: &[V3]| from.iter().map(|&p| to.iter().map(|&q| norm3(sub3(p, q))).fold(f64::INFINITY, f64::min)).fold(0.0, f64::max);
    near(a, b).max(near(b, a))
}

/// GEODE_BANK, GEODE_BANK_ONLY as `fill_bank`; GEODE_EQ_STRIDE=<n> takes every n-th patch. Fills every banked patch as it is
/// (a), with the loop started one and two sides on (b), with the loop run the other way and the normal turned (c), mirrored
/// in the plane x = 0 (d: the field, the projection and the normal mirrored too, the loop run back to stay counter-clockwise),
/// and a second time (e: bit for bit). Prints the share of patches whose points and quad middles agree with (a) within
/// 1e-3 of an edge, by side count, the 20 worst, and one hash of all the (a) fills to compare between runs with different
/// RAYON_NUM_THREADS.
#[test]
#[ignore = "reads the patch bank written by GEODE_BANK runs (tools/fill_bank/dump.sh)"]
fn fill_equivariance() {
    let dir = std::path::PathBuf::from(std::env::var("GEODE_BANK").unwrap_or_else(|_| "target/bank".into()));
    let only = std::env::var("GEODE_BANK_ONLY").unwrap_or_default();
    let stride: usize = std::env::var("GEODE_EQ_STRIDE").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "bank") && p.file_name().unwrap().to_string_lossy().contains(&only)).collect();
    files.sort();
    let (started, d) = (std::time::Instant::now(), super::patches::Options::default());
    let flip = |p: V3| [-p[0], p[1], p[2]];
    let names = ["b", "c", "d", "e"];
    // (model, id, sides, quads, gaps per variant: the worst of its trials in edges, e bit for bit as 0 or infinity)
    let mut rows: Vec<(String, u32, usize, usize, [f64; 4])> = Vec::new();
    let mut hash = 0xcbf29ce484222325u64;
    let mut eat = |x: u64| hash = (hash ^ x).wrapping_mul(0x100000001b3);
    for file in &files {
        let bank = Bank::read(file);
        let model = file.file_stem().unwrap().to_string_lossy().into_owned();
        let layers = layers_of(&bank.sdf, false);
        let distance = |p: V3| layers.iter().filter_map(|l| l.distance(p)).reduce(f64::min);
        let (size, target) = (bank.size, bank.target);
        let project = |p: V3| project_safe(&distance, p, size * 1e-2);
        let normal = |p: V3| unit3(gradient(&distance, p, target * 1e-3));
        let off = |p: V3| distance(p).map_or(0.0, f64::abs) / target;
        let (project_d, normal_d, off_d) = (|p: V3| flip(project(flip(p))), |p: V3| flip(normal(flip(p))), |p: V3| off(flip(p)));
        let normal_c = |p: V3| normal(p).map(|x| -x);
        let picked: Vec<&crate::quadfield::bank::Entry> = bank.entries.iter().enumerate().filter(|(i, _)| i % stride == 0).map(|(_, e)| e).collect();
        let out: Vec<(u32, usize, usize, [f64; 4], u64)> = picked.par_iter().map(|e| {
            let run = |sides: &[Vec<V3>], pr: &(dyn Fn(V3) -> V3 + Sync), nr: &(dyn Fn(V3) -> V3 + Sync), of: &(dyn Fn(V3) -> f64 + Sync)| fill_alone(sides, e.whole, bank.tris, pr, nr, of, d.rounds, d.relax_rounds);
            let a = run(&e.sides, &project, &normal, &off);
            let edge = a.points[..a.border].iter().enumerate().map(|(i, &p)| norm3(sub3(a.points[(i + 1) % a.border], p))).sum::<f64>() / a.border as f64;
            let sa = shape(&a, &|p| p);
            let gap = |x: &Alone, back: &dyn Fn(V3) -> V3| {
                let sx = shape(x, back);
                set_gap(&sa.0, &sx.0).max(set_gap(&sa.1, &sx.1)) / edge
            };
            let n = e.sides.len();
            let mut g = [0.0f64; 4];
            for shift in [1, 2.min(n - 1)] {
                let mut rotated = e.sides.clone();
                rotated.rotate_left(shift);
                g[0] = g[0].max(gap(&run(&rotated, &project, &normal, &off), &|p| p));
            }
            let mut reversed: Vec<Vec<V3>> = e.sides.iter().rev().map(|s| s.iter().rev().copied().collect()).collect();
            g[1] = gap(&run(&reversed, &project, &normal_c, &off), &|p| p);
            reversed = e.sides.iter().rev().map(|s| s.iter().rev().map(|&p| flip(p)).collect()).collect();
            g[2] = gap(&run(&reversed, &project_d, &normal_d, &off_d), &flip);
            let again = run(&e.sides, &project, &normal, &off);
            g[3] = if again.points.iter().zip(&a.points).all(|(x, y)| x.iter().zip(y).all(|(u, v)| u.to_bits() == v.to_bits())) && again.quads == a.quads { 0.0 } else { f64::INFINITY };
            let mut h = 0xcbf29ce484222325u64;
            for p in &a.points {
                p.iter().for_each(|x| h = (h ^ x.to_bits()).wrapping_mul(0x100000001b3));
            }
            for q in &a.quads {
                q.iter().for_each(|&i| h = (h ^ i as u64).wrapping_mul(0x100000001b3));
            }
            (e.id, n, a.quads.len(), g, h)
        }).collect();
        for (id, n, quads, g, h) in out {
            eat(h);
            rows.push((model.clone(), id, n, quads, g));
        }
        println!("{model}: {} patches ({:.0} s)", rows.iter().filter(|r| r.0 == model).count(), started.elapsed().as_secs_f64());
    }
    let tol = 1e-3;
    println!("EQUIVARIANCE agree = points and quad middles within {tol} edge of (a); a patch fails a variant when any of its trials does");
    println!("variant  all  3  4  5  6  7+   (shares of patches, percent; count in brackets)");
    let sets: [(&str, Box<dyn Fn(usize) -> bool>); 6] = [("all", Box::new(|_| true)), ("3", Box::new(|n| n == 3)), ("4", Box::new(|n| n == 4)), ("5", Box::new(|n| n == 5)), ("6", Box::new(|n| n == 6)), ("7+", Box::new(|n| n >= 7))];
    for (v, name) in names.iter().enumerate() {
        let line: Vec<String> = sets.iter().map(|(_, f)| {
            let of: Vec<_> = rows.iter().filter(|r| f(r.2)).collect();
            format!("{:6.2}% [{}]", 100.0 * of.iter().filter(|r| r.4[v] <= tol).count() as f64 / of.len().max(1) as f64, of.len())
        }).collect();
        println!("{name}  {}", line.join("  "));
    }
    for (v, name) in names.iter().enumerate().take(3) {
        let mut bad: Vec<&(String, u32, usize, usize, [f64; 4])> = rows.iter().filter(|r| r.4[v] > tol).collect();
        bad.sort_by(|x, y| y.4[v].total_cmp(&x.4[v]).then(x.0.cmp(&y.0)).then(x.1.cmp(&y.1)));
        println!("WORST 20 of variant {name} ({} fail): model patch sides quads gap(edges)", bad.len());
        for r in bad.iter().take(20) {
            println!("  {} {} {} {} {:.3}", r.0, r.1, r.2, r.3, r.4[v]);
        }
    }
    println!("run to run (e): {} of {} patches differ", rows.iter().filter(|r| r.4[3] > 0.0).count(), rows.len());
    println!("HASH {hash:016x} threads={}", rayon::current_num_threads());
}

/// A fill with one triangle (an odd border) goes through what follows the Quad Mesh node: the triangle mesh it hands on,
/// Subdivide (midpoint), Auto UVs by patches, and OBJ export with quads paired back, read in again.
#[test]
fn a_fill_with_a_triangle_survives_the_mesh_nodes() {
    let corners = [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [5.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
    let counts = [5usize, 1, 5, 2];
    let sides: Vec<Vec<V3>> = (0..4).map(|k| (0..=counts[k]).map(|i| {
        let (a, b) = (corners[k], corners[(k + 1) % 4]);
        let t = i as f64 / counts[k] as f64;
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, 0.0]
    }).collect()).collect();
    let d = super::patches::Options::default();
    let alone = fill_alone(&sides, true, 0.0, &|p| p, &|_| [0.0, 0.0, 1.0], &|_| 0.0, d.rounds, d.relax_rounds);
    assert_eq!(alone.triangles.len(), 1);
    let n = alone.border;
    let mut triangles: Vec<[u32; 3]> = alone.quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
    triangles.extend(&alone.triangles);
    let positions: Vec<[f32; 3]> = alone.points.iter().map(|p| p.map(|x| x as f32)).collect();
    let border: Vec<(u32, u32)> = (0..n as u32).map(|i| (i.min((i + 1) % n as u32), i.max((i + 1) % n as u32))).collect();
    let mesh = crate::surface::RawMesh { normals: vec![[0.0, 0.0, 1.0]; positions.len()], positions, triangles, patch_edges: border.clone(), ..Default::default() };
    // Paired back for export: every quad again, the triangle alone.
    let poly = PolyMesh::from_triangles(&mesh);
    assert_eq!((poly.quad_count(), poly.faces.len() - poly.quad_count()), (alone.quads.len(), 1));
    let path = std::env::temp_dir().join(format!("geode_triangle_{}.obj", std::process::id()));
    poly.write_obj(&path).unwrap();
    let back = crate::mesh::Mesh::load_obj(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(back.triangles.len(), mesh.triangles.len());
    // Subdivide: four for each, the patch border carried (halved).
    let params = crate::subdivide::SubdivideParams { method: crate::subdivide::SubdivideMethod::Midpoint, levels: 1, ..Default::default() };
    let fine = crate::subdivide::subdivide(&mesh, &params).unwrap();
    assert_eq!((fine.triangles.len(), fine.patch_edges.len()), (4 * mesh.triangles.len(), 2 * border.len()));
    // Auto UVs by patches: one island, every triangle kept.
    let uv = crate::uvgen::generate(&fine, &crate::uvgen::UvParams { patches: true, ..Default::default() }).unwrap();
    assert_eq!(uv.triangles.len(), fine.triangles.len());
}

/// `GEODE_PANEL_SDF=file.sdf` (`GEODE_QUAD_EDGE`, default 0.1): the Quad Mesh node alone, written as quads (its own faces)
/// and as triangles paired back (`PolyMesh::from_triangles`, what the OutMesh node does after any other node); prints the
/// triangles and the pairs of triangles that share an edge and would make a fair quad (squareness over 0.3).
#[test]
#[ignore = "reads a file named by GEODE_PANEL_SDF, needs a GPU"]
fn quad_mesh_triangle_pairs() {
    use crate::graph::{Graph, NodeKind};
    use crate::meshgraph::{MeshCache, OutParams, Runner};
    let Ok(file) = std::env::var("GEODE_PANEL_SDF") else { return };
    let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter: skipped") };
    let dir = std::env::temp_dir().join(format!("geode-tripairs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let edge = std::env::var("GEODE_QUAD_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.1);
    let mut g = Graph::default();
    let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge, ..Default::default() }), [0.0; 2]);
    for (name, as_quads) in [("quads", true), ("tris", false)] {
        let out = g.add(NodeKind::OutMesh(OutParams { folder: dir.to_string_lossy().into_owned(), name: name.into(), quads: as_quads, ..Default::default() }), [0.0; 2]);
        g.connect(quads, out, 0);
    }
    let mut cache = MeshCache::default();
    let mut lines = Vec::new();
    let mut note = |s: &str| lines.push(s.to_string());
    Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut note, batch_file: None, max_triangles: None, tags: Default::default() }.run(&g).unwrap();
    lines.iter().filter(|l| l.contains("triangles")).for_each(|l| eprintln!("LOG {l}"));
    let pairs = |faces: &[Vec<u32>], at: &dyn Fn(u32) -> V3| {
        let mut on: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
        for (i, f) in faces.iter().enumerate() {
            for k in 0..f.len() {
                let (a, b) = (f[k], f[(k + 1) % f.len()]);
                on.entry((a.min(b), a.max(b))).or_default().push(i);
            }
        }
        on.iter().filter(|&(&(a, b), list)| {
            let [x, y] = list[..] else { return false };
            let (f, h) = (&faces[x], &faces[y]);
            if f.len() != 3 || h.len() != 3 {
                return false;
            }
            let c = *f.iter().find(|&&v| v != a && v != b).unwrap();
            let d = *h.iter().find(|&&v| v != a && v != b).unwrap();
            squareness([at(c), at(a), at(d), at(b)]) > 0.3
        }).count()
    };
    for name in ["quads", "tris"] {
        let path = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.file_stem().is_some_and(|s| s.to_string_lossy().starts_with(name)) && p.extension().is_some_and(|x| x == "obj")).unwrap();
        let mesh = crate::mesh::Mesh::load_obj(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let faces: Vec<Vec<u32>> = text.lines().filter(|l| l.starts_with("f ")).map(|l| l.split_whitespace().skip(1).map(|w| w.split('/').next().unwrap().parse::<u32>().unwrap() - 1).collect()).collect();
        let positions: Vec<V3> = text.lines().filter(|l| l.starts_with("v ")).map(|l| { let w: Vec<f64> = l.split_whitespace().skip(1).take(3).map(|x| x.parse().unwrap()).collect(); [w[0], w[1], w[2]] }).collect();
        let at = |i: u32| positions[i as usize];
        let tris = faces.iter().filter(|f| f.len() == 3).count();
        let bent = faces.iter().filter(|f| f.len() == 4 && crate::polymesh::quad_quality([0, 1, 2, 3].map(|k| at(f[k]).map(|x| x as f32))) <= 0.0).count();
        eprintln!("TRIPAIRS {name}.obj faces={} quads={} triangles={tris} good_pairs={} quads_too_bent_to_pair={bent}", faces.len(), faces.len() - tris, pairs(&faces, &at));
        if name == "tris" {
            let raw = crate::surface::RawMesh { positions: mesh.positions.clone(), normals: vec![[0.0, 0.0, 1.0]; mesh.positions.len()], triangles: mesh.triangles.clone(), patch_edges: Vec::new(), ..Default::default() };
            let poly = PolyMesh::from_triangles(&raw);
            let at = |i: u32| { let p = poly.positions[i as usize]; [p[0] as f64, p[1] as f64, p[2] as f64] };
            eprintln!("TRIPAIRS paired faces={} quads={} triangles={} good_pairs={}", poly.faces.len(), poly.quad_count(), poly.faces.len() - poly.quad_count(), pairs(&poly.faces, &at));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `GEODE_PAIR_OBJ=file.obj`: its faces cut into triangles (quads along the 0-2 diagonal) and paired back into quads by
/// `PolyMesh::from_triangles`, as the OutMesh node and the view do: quads and triangles before and after.
#[test]
#[ignore = "reads an OBJ named by GEODE_PAIR_OBJ"]
fn obj_triangles_paired_back() {
    let Ok(path) = std::env::var("GEODE_PAIR_OBJ") else { return };
    let text = std::fs::read_to_string(&path).unwrap();
    let positions: Vec<[f32; 3]> = text.lines().filter(|l| l.starts_with("v ")).map(|l| { let w: Vec<f32> = l.split_whitespace().skip(1).take(3).map(|x| x.parse().unwrap()).collect(); [w[0], w[1], w[2]] }).collect();
    let faces: Vec<Vec<u32>> = text.lines().filter(|l| l.starts_with("f ")).map(|l| l.split_whitespace().skip(1).map(|w| w.split('/').next().unwrap().parse::<u32>().unwrap() - 1).collect()).collect();
    let triangles: Vec<[u32; 3]> = faces.iter().flat_map(|f| (1..f.len() - 1).map(move |k| [f[0], f[k], f[k + 1]])).collect();
    let raw = crate::surface::RawMesh { normals: vec![[0.0, 0.0, 1.0]; positions.len()], positions, triangles, patch_edges: Vec::new(), ..Default::default() };
    let poly = PolyMesh::from_triangles(&raw);
    let quads = faces.iter().filter(|f| f.len() == 4).count();
    eprintln!("PAIRBACK file quads={quads} triangles={} -> paired quads={} triangles={}", faces.len() - quads, poly.quad_count(), poly.faces.len() - poly.quad_count());
}

/// The same layout run three times on one thread gives the same quads: no patch left set on the thread from the run before
/// (`patch_now`) may steer where the next run's arc points land.
#[test]
#[ignore = "slow: three layouts of box.sdf"]
fn a_layout_repeats_on_one_thread() {
    let file = crate::sdf_file::SdfFile::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf"))).unwrap();
    let counts: Vec<usize> = (0..3).map(|_| {
        let (_, faces) = crate::quadfield::patches::shape_layout_file(&file, 0.1, "", true, 0.0, 0, true, &mut |_| {}, &|_| {}).unwrap();
        eprintln!("REPEAT faces={} patch_after={}", faces.len(), patch_now());
        faces.len()
    }).collect();
    assert!(counts.iter().all(|&c| c == counts[0]), "{counts:?}");
}
