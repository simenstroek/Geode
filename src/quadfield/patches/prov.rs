//! Diagnostics for the patch layout (docs/quad-filler-plan.md, phase 2): where each patch border came from, and whether
//! mirrored geometry gets mirrored patches. Measuring only; nothing here changes a result. Off unless asked for:
//! - `GEODE_PROV=1`: every patch border edge between two patches, by what made it (`KINDS`), printed as `PROV` lines and kept
//!   for the picture (`last_lines`); `GEODE_PROV=cuts` also prints each `four_corners` cut and why it was made.
//! - `GEODE_MIRROR=1`: after the proxy and after each stage, how well the patches pair up with their mirror twins about the
//!   planes the field mirrors about (`MIRROR` lines); `GEODE_MIRROR=list` also lists the worst unpaired patches.

use super::*;
use std::cell::RefCell;

/// What can make a patch border. The first group are label changes ("natural": the owning shape, its face, one of its axis
/// planes, a stretch tile, a ring or grid cell of `rings.rs`); the second are cuts made by a stage.
pub(super) const KINDS: [&str; 16] = ["shape", "face", "axis", "tile", "ring", "split", "strips", "cut5", "cut5-aimed", "cut6", "cut6-aimed", "cut-second", "join", "runs", "other", "cut-iso"];
/// Picture colours of `KINDS`.
pub(in crate::quadfield) const INK: [[u8; 3]; 16] = [
    [10, 10, 10], [30, 70, 230], [0, 170, 60], [0, 180, 190], [150, 100, 0],
    [255, 140, 0], [170, 0, 210], [235, 0, 0], [255, 0, 160], [150, 0, 0], [255, 120, 120], [250, 215, 0], [120, 120, 120], [120, 120, 120], [120, 120, 120], [120, 255, 0],
];

thread_local! {
    static BORN: RefCell<HashMap<u32, (&'static str, u32)>> = RefCell::new(HashMap::default());
    static LAST: RefCell<Vec<((u32, u32), usize)>> = const { RefCell::new(Vec::new()) };
    static PLANES: RefCell<Vec<(usize, f64)>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// Tests turn the twin check on for their own thread without touching the environment.
    static FORCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some() || (name == "GEODE_MIRROR" && FORCE.with(|f| f.get()))
}

pub(super) fn on() -> bool {
    flag("GEODE_PROV") || flag("GEODE_MIRROR")
}

/// The patches `ids` were made by `stage` out of patch `parent`.
pub(super) fn born(ids: impl IntoIterator<Item = u32>, stage: &'static str, parent: u32) {
    if on() {
        BORN.with(|b| ids.into_iter().for_each(|id| { b.borrow_mut().insert(id, (stage, parent)); }));
    }
}

pub(super) fn reset() {
    BORN.with(|b| b.borrow_mut().clear());
    LAST.with(|l| l.borrow_mut().clear());
}

/// The border edges of the last `borders` call with their `KINDS` index.
#[cfg(test)]
pub(in crate::quadfield) fn last_lines() -> Vec<((u32, u32), usize)> {
    LAST.with(|l| l.borrow().clone())
}

fn born_of(id: u32) -> Option<&'static str> {
    BORN.with(|b| b.borrow().get(&id).map(|x| x.0))
}

/// The stage that split the nearest common ancestor of patches `p` and `q` into the branch of `p` and that of `q`; None
/// when they have none (two runs of one label).
fn split_by(p: u32, q: u32) -> Option<&'static str> {
    BORN.with(|b| {
        let b = b.borrow();
        let mut above = HashSet::default();
        let mut x = q;
        above.insert(x);
        while let Some(&(_, parent)) = b.get(&x) {
            above.insert(parent);
            x = parent;
        }
        let mut x = p;
        while let Some(&(stage, parent)) = b.get(&x) {
            if above.contains(&parent) {
                return Some(stage);
            }
            x = parent;
        }
        None
    })
}

/// Finds the coordinate planes the field mirrors about (tests only; the planes are what `fill_tests` calls them).
pub(super) fn init(distance: &dyn Fn(V3) -> Option<f64>, v: &[V3]) {
    if !flag("GEODE_MIRROR") {
        return;
    }
    let low = [0, 1, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MAX, f64::min));
    let high = [0, 1, 2].map(|a| v.iter().map(|p| p[a]).fold(f64::MIN, f64::max));
    let scale = (0..3).map(|a| high[a] - low[a]).fold(0.0, f64::max);
    #[cfg(test)]
    let planes = super::super::fill_tests::mirror_planes(distance, low, high, scale);
    #[cfg(not(test))]
    let planes = {
        let _ = (distance, scale);
        Vec::new()
    };
    PLANES.with(|p| *p.borrow_mut() = planes);
}

fn natural(a: Label, b: Label) -> usize {
    if a.0 != b.0 || a.1 != b.1 {
        0
    } else if (a.3 | b.3) >> 30 != 0 {
        4
    } else if a.2 != b.2 {
        1
    } else if (a.3 ^ b.3) & 7 != 0 {
        2
    } else if (a.3 ^ b.3) >> 3 != 0 {
        3
    } else {
        14
    }
}

/// Every border between two patches by origin: a label change tells which label part changed; where the labels are the
/// same a stage cut it, and the newer of the two patches says which.
pub(super) fn borders(v: &[V3], triangles: &[[u32; 3]], labels: &[Label], patch: &[u32], target: f64, note: &dyn Fn(&str)) {
    if !flag("GEODE_PROV") {
        return;
    }
    let edges = edges_of(triangles);
    let mut total = [(0usize, 0.0f64); KINDS.len()];
    let mut lines = Vec::new();
    for (&(a, b), f) in &edges {
        let [i, j] = f[..] else { continue };
        if patch[i] == patch[j] {
            continue;
        }
        let kind = if labels[i] != labels[j] {
            natural(labels[i], labels[j])
        } else {
            split_by(patch[i], patch[j]).and_then(|s| KINDS.iter().position(|&k| k == s)).unwrap_or(13)
        };
        total[kind].0 += 1;
        total[kind].1 += len(sub(v[a as usize], v[b as usize]));
        lines.push(((a, b), kind));
    }
    let all: f64 = total.iter().map(|t| t.1).sum();
    note(&format!("PROV total border length {all:.3} = {:.1} quad edges, {} proxy edges", all / target, lines.len()));
    for (k, t) in KINDS.iter().zip(&total) {
        if t.0 > 0 {
            note(&format!("PROV {k:<11} {:>6} edges {:>8.3} long ({:>5.1}%)", t.0, t.1, 100.0 * t.1 / all.max(1e-12)));
        }
    }
    lines.sort_unstable();
    LAST.with(|l| *l.borrow_mut() = lines);
}

/// How the patches pair with their mirror images about each plane the field mirrors about. A triangle's mirror image lies
/// in some triangle of the mesh; a patch pairs with the patch most of its area lands in when that patch lands back in it,
/// both over 85%. `corners` (final stage only) lets the pairs be compared by corner count.
#[allow(clippy::too_many_arguments)]
pub(super) fn mirror(stage: &str, v: &[V3], triangles: &[[u32; 3]], labels: &[Label], patch: &[u32], size: f64, corners: Option<&HashMap<u32, Vec<u32>>>, note: &dyn Fn(&str)) {
    if !flag("GEODE_MIRROR") {
        return;
    }
    let list = std::env::var("GEODE_MIRROR").is_ok_and(|s| s.contains("list")) && (stage == "final" || std::env::var("GEODE_MIRROR").is_ok_and(|s| s.contains("all")));
    let planes = PLANES.with(|p| p.borrow().clone());
    if planes.is_empty() {
        note(&format!("MIRROR stage={stage} no mirror plane"));
        return;
    }
    let centre: Vec<V3> = triangles.iter().map(|t| mul(add(add(v[t[0] as usize], v[t[1] as usize]), v[t[2] as usize]), 1.0 / 3.0)).collect();
    let area: Vec<f64> = triangles.iter().map(|t| {
        let [a, b, c] = t.map(|k| v[k as usize]);
        len(cross(sub(b, a), sub(c, a))) / 2.0
    }).collect();
    let cell = 2.0 * size;
    let key = |p: V3| [0, 1, 2].map(|a| (p[a] / cell).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::default();
    for (i, &c) in centre.iter().enumerate() {
        grid.entry(key(c)).or_default().push(i);
    }
    let mut members: BTreeMap<u32, (usize, f64, V3)> = BTreeMap::new();
    for (i, &p) in patch.iter().enumerate() {
        let m = members.entry(p).or_insert((0, 0.0, [0.0; 3]));
        m.0 += 1;
        m.1 += area[i];
        m.2 = add(m.2, mul(centre[i], area[i]));
    }
    for (axis, plane) in planes {
        let twin: Vec<Option<usize>> = (0..triangles.len()).into_par_iter().map(|i| {
            let mut q = centre[i];
            q[axis] = 2.0 * plane - q[axis];
            let k = key(q);
            let mut best: Option<(f64, usize)> = None;
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        for &j in grid.get(&[k[0] + x, k[1] + y, k[2] + z]).into_iter().flatten() {
                            let d = len(sub(centre[j], q));
                            if best.is_none_or(|b| d < b.0 || (d == b.0 && j < b.1)) {
                                best = Some((d, j));
                            }
                        }
                    }
                }
            }
            best.filter(|b| b.0 < 0.75 * size).map(|b| b.1)
        }).collect();
        let mut overlap: BTreeMap<(u32, u32), f64> = BTreeMap::new();
        let mut lost = 0.0;
        for (i, t) in twin.iter().enumerate() {
            match t {
                Some(j) => *overlap.entry((patch[i], patch[*j])).or_default() += area[i],
                None => lost += area[i],
            }
        }
        let surface: f64 = area.iter().sum();
        let mut best: BTreeMap<u32, (u32, f64)> = BTreeMap::new();
        for (&(p, q), &o) in &overlap {
            if best.get(&p).is_none_or(|b| o > b.1 + 1e-15) {
                best.insert(p, (q, o));
            }
        }
        let agree: f64 = best.values().map(|b| b.1).sum();
        // (patch, partner, share of its area in the partner, share of the partner's in it)
        let mut rows: Vec<(u32, u32, f64, f64)> = Vec::new();
        for (&p, &(q, o)) in &best {
            let back = best.get(&q).filter(|b| b.0 == p).map_or(0.0, |_| overlap.get(&(q, p)).copied().unwrap_or(0.0) / members[&q].1.max(1e-30));
            rows.push((p, q, o / members[&p].1.max(1e-30), back));
        }
        let good = |r: &(u32, u32, f64, f64)| r.2 >= 0.85 && r.3 >= 0.85;
        let selfs = rows.iter().filter(|r| good(r) && r.0 == r.1).count();
        let pairs = rows.iter().filter(|r| good(r) && r.0 < r.1).count();
        let bad: Vec<&(u32, u32, f64, f64)> = rows.iter().filter(|r| !good(r)).collect();
        let bad_area: f64 = bad.iter().map(|r| members[&r.0].1).sum();
        let sides = [0, 1].map(|s| members.values().filter(|m| ((m.2[axis] / m.1.max(1e-30) - plane) > 0.0) as usize == s).count());
        let mut line = format!(
            "MIRROR stage={stage} axis={} plane={plane:.3} agree={:.2}% no_twin_surface={:.2}% patches={} (low/high side {}/{}) self_twin={selfs} pairs={pairs} unpaired={} ({:.2}% of area)",
            ["x", "y", "z"][axis], 100.0 * agree / (surface - lost).max(1e-30), 100.0 * lost / surface.max(1e-30), members.len(), sides[0], sides[1], bad.len(), 100.0 * bad_area / surface.max(1e-30)
        );
        if let Some(corners) = corners {
            let by_pair = rows.iter().filter(|r| good(r) && r.0 < r.1);
            let differ = by_pair.filter(|r| corners.get(&r.0).map(Vec::len) != corners.get(&r.1).map(Vec::len)).count();
            line += &format!(", pairs with different corner counts {differ}");
        }
        note(&line);
        if list {
            let mut worst: Vec<&(u32, u32, f64, f64)> = bad;
            worst.sort_by(|a, b| members[&b.0].1.total_cmp(&members[&a.0].1).then(a.0.cmp(&b.0)));
            for r in worst.iter().take(40) {
                let m = &members[&r.0];
                let at = mul(m.2, 1.0 / m.1.max(1e-30));
                let first = patch.iter().position(|&p| p == r.0).unwrap();
                let label = labels[first];
                note(&format!(
                    "MIRROR   patch {} born={} tris={} area={:.1}sq at {at:.3?} shape={} face={} sides={:#x} corners={:?} -> partner {} ({:.0}% / {:.0}%), partner born={} corners={:?}",
                    r.0, born_of(r.0).unwrap_or("runs"), m.0, m.1 / (size * size), label.1, label.2, label.3, corners.and_then(|c| c.get(&r.0)).map(Vec::len), r.1, 100.0 * r.2, 100.0 * r.3, born_of(r.1).unwrap_or("runs"), corners.and_then(|c| c.get(&r.1)).map(Vec::len)
                ));
            }
        }
    }
}

/// The proxy mesh itself: the share of its vertices with a vertex at their mirror image, within 0.01, 0.1 and 0.5 sides.
pub(super) fn proxy(v: &[V3], triangles: &[[u32; 3]], size: f64, note: &dyn Fn(&str)) {
    if !flag("GEODE_MIRROR") {
        return;
    }
    let cell = size;
    let key = |p: V3| [0, 1, 2].map(|a| (p[a] / cell).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::default();
    for (i, &p) in v.iter().enumerate() {
        grid.entry(key(p)).or_default().push(i);
    }
    for (axis, plane) in PLANES.with(|p| p.borrow().clone()) {
        let near: Vec<f64> = v.par_iter().map(|&p| {
            let mut q = p;
            q[axis] = 2.0 * plane - q[axis];
            let k = key(q);
            let mut best = f64::MAX;
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        for &j in grid.get(&[k[0] + x, k[1] + y, k[2] + z]).into_iter().flatten() {
                            best = best.min(len(sub(v[j], q)));
                        }
                    }
                }
            }
            best
        }).collect();
        let share = |tol: f64| 100.0 * near.iter().filter(|&&d| d < tol * size).count() as f64 / near.len().max(1) as f64;
        let halves = [0, 1].map(|s| triangles.iter().filter(|t| (t.iter().map(|&a| v[a as usize][axis]).sum::<f64>() / 3.0 > plane) as usize == s).count());
        note(&format!("MIRROR stage=proxy axis={} plane={plane:.3} vertices={} twin within 0.01 side {:.2}%, 0.1: {:.2}%, 0.5: {:.2}%; triangles low/high {}/{}", ["x", "y", "z"][axis], v.len(), share(0.01), share(0.1), share(0.5), halves[0], halves[1]));
    }
}

/// One line per `four_corners` cut (`GEODE_PROV=cuts`): the patch, its corners with the turn of the border there (degrees,
/// over the reach `corner_points` uses), how many patches meet there, and the lengths of its sides in proxy sides.
pub(super) fn cut_report(v: &[V3], id: u32, border: &[u32], corners: &[u32], junctions: &[u32], size: f64, meeting: &dyn Fn(u32) -> usize, note: &dyn Fn(&str)) {
    // `cuts`: patches with 5 or 6 corners (the caller), `turns`: every patch, listing junctions with a turn of 35 to 60
    // degrees (corner or not): the border bends there about as much as the corner threshold of 45.
    let turns = std::env::var("GEODE_PROV").is_ok_and(|s| s.contains("turns"));
    if !turns && !std::env::var("GEODE_PROV").is_ok_and(|s| s.contains("cuts")) {
        return;
    }
    let n = border.len();
    let at = |j: usize| v[border[j % n] as usize];
    let mut along = vec![0.0; n + 1];
    for i in 0..n {
        along[i + 1] = along[i] + len(sub(at(i + 1), at(i)));
    }
    let total = along[n];
    let reach = (4.0 * size).min(total / 8.0);
    let from = |i: usize, step: usize| {
        let mut j = i;
        for _ in 0..n {
            j = (j + step) % n;
            let gone = if step == 1 { along[j] - along[i] } else { along[i] - along[j] };
            if gone.rem_euclid(total) >= reach {
                break;
            }
        }
        at(j)
    };
    let mut parts = Vec::new();
    let mut last = None;
    let mut marginal = false;
    for i in 0..n {
        let is_corner = corners.contains(&border[i]);
        if !is_corner && !(turns && junctions.contains(&border[i])) {
            continue;
        }
        let turn = dot(unit(sub(at(i), from(i, n - 1))), unit(sub(from(i, 1), at(i)))).clamp(-1.0, 1.0).acos().to_degrees();
        let gap = last.map(|l: usize| (along[i] - along[l]) / size);
        if !is_corner && !(35.0..60.0).contains(&turn) {
            continue;
        }
        marginal |= (35.0..60.0).contains(&turn);
        parts.push(format!("[{}{:.3?} turn {turn:.0} meet {} gap {}]", if is_corner { "" } else { "not a corner " }, at(i).map(|x| (x * 1000.0).round() / 1000.0), meeting(border[i]), gap.map_or("-".into(), |g| format!("{g:.1}"))));
        last = Some(i);
    }
    if turns && !marginal {
        return;
    }
    note(&format!("PROVCUT patch {id}: {} corners, border {:.1} sides long: {}", corners.len(), total / size, parts.join(" ")));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box with two slots cut into its top, mirrored about x = 0 (built from primitives, nothing special about the
    /// file): the patches must pair up with their mirror images. Before the symmetric proxy (samples on the planes through
    /// 0, mirror-invariant diagonals) the layout of the two slots differed.
    #[test]
    fn a_box_with_two_mirrored_slots_gets_mirrored_patches() {
        let spec = serde_json::json!({"shapes": [
            {"brush": "cube", "size": [2.0, 0.7, 1.3]},
            {"brush": "cube", "at": [-0.6, 0.35, 0.15], "size": [0.5, 0.3, 0.12], "mode": "sub"},
            {"brush": "cube", "at": [0.6, 0.35, 0.15], "size": [0.5, 0.3, 0.12], "mode": "sub"}]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let options = Options { edge: Some(0.08), resolution: 260, patches_only: true, ..Default::default() };
        FORCE.with(|f| f.set(true));
        let notes = std::sync::Mutex::new(Vec::new());
        let made = run(&file, "", &options, &mut |_, _, _, _| false, &|line| notes.lock().unwrap().push(line.to_string()), &|_| {});
        FORCE.with(|f| f.set(false));
        made.unwrap().unwrap();
        let notes = notes.into_inner().unwrap();
        let proxy = notes.iter().find(|l| l.starts_with("MIRROR stage=proxy axis=x")).expect("a mirror plane about x");
        let twin: f64 = proxy.split("0.1: ").nth(1).unwrap().split('%').next().unwrap().parse().unwrap();
        assert!(twin > 90.0, "{proxy}");
        let last = notes.iter().rfind(|l| l.starts_with("MIRROR stage=final axis=x")).expect("a final check");
        let unpaired: usize = last.split("unpaired=").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        assert_eq!(unpaired, 0, "{last}");
    }
}
