//! Neck cuts (GEODE_NECK, off by default): a disk patch whose border is long for its area (P²/4πA, 1 for a circle) and that
//! is wide enough to hold rows of quads is cut where it is narrowest: across the two border points that are closest in
//! space for how far apart they are along the border. A cut is kept when both pieces are disks and the more ragged of them
//! is clearly less ragged than the patch was. This decides by shape where the axis-plane split decides by corner count.

use super::*;

/// The thresholds, from GEODE_NECK="ratio,width,score" (any left out keep their default).
struct Limits {
    /// The least P²/4πA of a patch to cut.
    ratio: f64,
    /// The least mean width (2A/P) of a patch to cut, in quads: a thinner one is a sliver, which folding takes.
    width: f64,
    /// The most a neck's straight length may be of the shorter border arc between its ends.
    score: f64,
}

fn limits() -> Limits {
    let given: Vec<f64> = std::env::var("GEODE_NECK").unwrap_or_default().split(',').filter_map(|x| x.trim().parse().ok()).collect();
    let at = |i: usize, default: f64| given.get(i).copied().unwrap_or(default);
    Limits { ratio: at(0, 2.5), width: at(1, 1.5), score: at(2, 0.35) }
}

pub(super) fn on() -> bool {
    std::env::var_os("GEODE_NECK").is_some()
}

/// Area, border length and P²/4πA of a disk patch's triangles `faces` with border `border`.
fn shape(v: &[V3], triangles: &[[u32; 3]], faces: &[usize], border: &[u32]) -> (f64, f64, f64) {
    let area: f64 = faces.iter().map(|&i| {
        let [a, b, c] = triangles[i].map(|j| v[j as usize]);
        0.5 * len(cross(sub(b, a), sub(c, a)))
    }).sum();
    let n = border.len();
    let perimeter: f64 = (0..n).map(|k| len(sub(v[border[(k + 1) % n] as usize], v[border[k] as usize]))).sum();
    (area, perimeter, perimeter * perimeter / (4.0 * std::f64::consts::PI * area.max(1e-12)))
}

/// The neck of one patch: its two ends, best first (a few, for when the first has no way through the patch).
fn necks(v: &[V3], border: &[u32], perimeter: f64, target: f64, size: f64, most: f64) -> Vec<(u32, u32)> {
    let n = border.len();
    // Points about a proxy triangle apart along the border, with how far along it they are.
    let (mut points, mut gone, mut last) = (Vec::new(), 0.0, f64::MIN);
    for k in 0..n {
        if k > 0 {
            gone += len(sub(v[border[k] as usize], v[border[k - 1] as usize]));
        }
        if gone - last >= size {
            points.push((border[k], gone));
            last = gone;
        }
    }
    let least_arc = 2.0 * target;
    let mut found: Vec<((i64, [i64; 3], [i64; 3]), u32, u32)> = Vec::new();
    for i in 0..points.len() {
        for j in i + 1..points.len() {
            let arc = points[j].1 - points[i].1;
            let shorter = arc.min(perimeter - arc);
            if shorter < least_arc {
                continue;
            }
            let (a, b) = (points[i].0, points[j].0);
            let score = len(sub(v[a as usize], v[b as usize])) / shorter;
            if score <= most {
                // Scores within a fiftieth tie; then the ends' positions, which mirror twins share.
                let (ka, kb) = (gkey(v[a as usize], size), gkey(v[b as usize], size));
                found.push(((steps(score, 0.02), ka.min(kb), ka.max(kb)), a, b));
            }
        }
    }
    found.sort_unstable();
    // Necks next to a better one are the same neck.
    let mut kept: Vec<(u32, u32)> = Vec::new();
    for (_, a, b) in found {
        let near = |x: u32, y: u32| len(sub(v[x as usize], v[y as usize])) < 2.0 * target;
        if !kept.iter().any(|&(p, q)| (near(a, p) && near(b, q)) || (near(a, q) && near(b, p))) {
            kept.push((a, b));
        }
        if kept.len() == 4 {
            break;
        }
    }
    kept
}

/// Cuts the patches at their necks, round after round on the pieces, and says how many cuts it made.
pub(super) fn neck_cuts(v: &mut Vec<V3>, triangles: &mut Vec<[u32; 3]>, labels: &mut Vec<Label>, patch: &mut Vec<u32>, size: f64, target: f64, normal: &dyn Fn(V3) -> V3, on_surface: &dyn Fn(V3) -> V3, note: &dyn Fn(&str)) -> usize {
    let limits = limits();
    let mut next = patch.iter().copied().max().map_or(0, |m| m + 1);
    let mut todo: Option<BTreeSet<u32>> = None;
    let (mut cuts, mut tried, mut refused) = (0, 0, 0);
    let mut paths: Vec<Vec<u32>> = Vec::new();
    for _round in 0..6 {
        // Choose on the uncut layout: (patch, its ratio, the neck's ends).
        let mut plans: Vec<(u32, f64, u32, u32)> = Vec::new();
        {
            let edges = edges_of(triangles);
            let layout = Layout::new(v, triangles, &edges, size);
            let members = members_of(patch);
            for (&id, faces) in &members {
                if todo.as_ref().is_some_and(|t| !t.contains(&id)) || faces.len() < 200 {
                    continue;
                }
                let loops = layout.loops(patch, faces);
                if loops.len() != 1 || layout.corner_points(patch, faces).is_none() {
                    continue;
                }
                let (area, perimeter, ratio) = shape(v, triangles, faces, &loops[0]);
                if ratio < limits.ratio || 2.0 * area / perimeter < limits.width * target {
                    continue;
                }
                tried += 1;
                for (a, b) in necks(v, &loops[0], perimeter, target, size, limits.score) {
                    // The way through the patch must be about as short as the straight line: not round the outside of a bend.
                    let (origin, across) = cut_plane(v, a, b, normal, on_surface);
                    let Some((path, hugging)) = cut_route(v, triangles, faces, a, b, origin, across, size) else { continue };
                    let way: f64 = path.windows(2).map(|w| len(sub(v[w[0] as usize], v[w[1] as usize]))).sum();
                    if hugging <= HUGGING && way <= 1.5 * len(sub(v[a as usize], v[b as usize])) + 2.0 * size {
                        plans.push((id, ratio, a, b));
                        break;
                    }
                }
            }
        }
        if plans.is_empty() {
            break;
        }
        // Split the triangles along each cut's plane, so that there are mesh edges to follow.
        let mut planes: HashMap<u32, (V3, V3)> = HashMap::default();
        {
            let all = members_of(patch);
            let mut split: HashMap<(u32, u32), u32> = HashMap::default();
            for &(id, _, a, b) in &plans {
                let (from, across) = cut_plane(v, a, b, normal, on_surface);
                planes.insert(id, (from, across));
                for &i in &all[&id] {
                    for k in 0..3 {
                        let (p, q) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                        let key = (p.min(q), p.max(q));
                        let (x, y) = (dot(sub(v[key.0 as usize], from), across), dot(sub(v[key.1 as usize], from), across));
                        if x.min(y) < -0.1 * size && x.max(y) > 0.1 * size && !split.contains_key(&key) {
                            let t = (x / (x - y)).clamp(0.05, 0.95);
                            v.push(on_surface(add(mul(v[key.0 as usize], 1.0 - t), mul(v[key.1 as usize], t))));
                            split.insert(key, v.len() as u32 - 1);
                        }
                    }
                }
            }
            split_triangles(triangles, labels, patch, &split);
        }
        let edges = edges_of(triangles);
        let layout = Layout::new(v, triangles, &edges, size);
        let all = members_of(patch);
        let mut born = BTreeSet::new();
        for &(id, ratio, a, b) in &plans {
            let faces = &all[&id];
            let (origin, across) = planes[&id];
            let Some((path, _)) = cut_route(v, triangles, faces, a, b, origin, across, size) else {
                refused += 1;
                continue;
            };
            let along: HashSet<(u32, u32)> = path.windows(2).map(|w| (w[0].min(w[1]), w[0].max(w[1]))).collect();
            let side_of = |i: usize, j: usize| {
                let shared: Vec<u32> = triangles[i].iter().copied().filter(|x| triangles[j].contains(x)).collect();
                shared.len() == 2 && along.contains(&(shared[0].min(shared[1]), shared[0].max(shared[1])))
            };
            // The pieces either side of the path.
            let mut piece_of: HashMap<usize, usize> = HashMap::default();
            let mut pieces: Vec<Vec<usize>> = Vec::new();
            for &first in faces {
                if piece_of.contains_key(&first) {
                    continue;
                }
                let n = pieces.len();
                piece_of.insert(first, n);
                let mut piece = vec![first];
                let mut k = 0;
                while k < piece.len() {
                    let i = piece[k];
                    for &j in &layout.beside[i] {
                        if patch[j] == id && !piece_of.contains_key(&j) && !side_of(i, j) {
                            piece_of.insert(j, n);
                            piece.push(j);
                        }
                    }
                    k += 1;
                }
                pieces.push(piece);
            }
            let mut trial = patch.clone();
            for (n, piece) in pieces.iter().enumerate() {
                piece.iter().for_each(|&i| trial[i] = next + n as u32);
            }
            let sound = pieces.len() == 2 && pieces.iter().all(|p| {
                p.len() >= 100 && layout.corner_points(&trial, p).is_some() && {
                    let border = layout.loops(&trial, p).remove(0);
                    shape(v, triangles, p, &border).2 <= 0.8 * ratio
                }
            });
            if !sound {
                refused += 1;
                continue;
            }
            *patch = trial;
            prov::born(next..next + 2, "neck", id);
            born.extend([next, next + 1]);
            next += 2;
            cuts += 1;
            paths.push(path);
        }
        todo = Some(born);
    }
    // Mesh edges zigzag: each point of a path moves towards the middle of its neighbours, unless a triangle turns over.
    let mut around: HashMap<u32, Vec<[u32; 3]>> = paths.iter().flatten().map(|&a| (a, Vec::new())).collect();
    for t in triangles.iter() {
        t.iter().for_each(|a| if let Some(list) = around.get_mut(a) { list.push(*t) });
    }
    for _ in 0..8 {
        for path in &paths {
            for w in path.windows(3) {
                let a = w[1] as usize;
                let halfway = mul(add(v[w[0] as usize], v[w[2] as usize]), 0.5);
                let (was, to) = (v[a], on_surface(mul(add(v[a], halfway), 0.5)));
                let facing = |v: &[V3], t: [u32; 3]| {
                    let [p, q, r] = t.map(|i| v[i as usize]);
                    cross(sub(q, p), sub(r, p))
                };
                let before: Vec<V3> = around[&w[1]].iter().map(|&t| facing(v, t)).collect();
                v[a] = to;
                if around[&w[1]].iter().zip(&before).any(|(&t, &n)| dot(facing(v, t), n) <= 0.0) {
                    v[a] = was;
                }
            }
        }
    }
    note(&format!("  neck cuts: {cuts} made, {tried} patches ragged enough, {refused} cuts refused"));
    cuts
}
