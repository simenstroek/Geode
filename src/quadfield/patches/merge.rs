//! The merge pass: two patches that only a cut of ours (an axis plane, a stretch tile, a strip or ring border, all inside one
//! face of one shape) keeps apart become one when the filler does no worse on the merged patch than on the two. The trial
//! fills each patch alone (`fill_alone`) on the border points the real fill would get, scores it with the game's formula less
//! the search's own objective (`Alone::value`), and merges greedily, the largest gain first, a patch in one merge a round.
//! The Composer preview shows the labels before this pass (its colours are the builder's patches without it).

use super::*;
use super::super::fill::alone::fill_alone;

/// `GEODE_MERGE` (read once): off with `off`, else the value (game points) a merged patch may lose against its parts (default 0).
pub(super) fn tolerance() -> Option<f64> {
    static T: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *T.get_or_init(|| match std::env::var("GEODE_MERGE") { Ok(s) if s == "off" => None, Ok(s) => s.parse().ok().filter(|&t: &f64| t >= 0.0).or(Some(0.0)), Err(_) => Some(0.0) })
}

/// `GEODE_MERGE_GAIN` (read once): the least value (game points) a merged patch must gain over its parts. A gain near zero is
/// a coin toss that mirror twins decide differently.
fn margin() -> f64 {
    static T: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("GEODE_MERGE_GAIN").ok().and_then(|s| s.parse().ok()).unwrap_or(3.0))
}

/// `GEODE_MERGE_QUADS` (read once): the most quads a merged patch may have (the trial fill reads a flat world; big curved
/// patches near thin walls come out differently in the real fill).
fn most_quads() -> usize {
    static T: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("GEODE_MERGE_QUADS").ok().and_then(|s| s.parse().ok()).unwrap_or(60))
}

/// `GEODE_MERGE_SETTLE` (read once): smoothing and relaxing rounds of the trial fills (the real fill's are 30 and 60).
fn settle() -> usize {
    static T: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("GEODE_MERGE_SETTLE").ok().and_then(|s| s.parse().ok()).unwrap_or(30))
}

/// `GEODE_MERGE_SIDES` (read once): the most corners a merged patch may have.
fn most_sides() -> usize {
    static T: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("GEODE_MERGE_SIDES").ok().and_then(|s| s.parse().ok()).unwrap_or(4))
}

pub(super) struct Setup<'a> {
    pub size: f64,
    pub target: f64,
    pub tris: f64,
    pub tile_fill: bool,
    pub rounds: usize,
    pub relax_rounds: usize,
    pub project: &'a (dyn Fn(V3) -> V3 + Sync),
    pub normal: &'a (dyn Fn(V3) -> V3 + Sync),
    pub off: &'a (dyn Fn(V3) -> f64 + Sync),
}

/// Merges patches in `patch`, updating `corners_of`. Returns how many merges were made.
#[allow(clippy::too_many_arguments)]
pub(super) fn merge_cuts(v: &[V3], triangles: &[[u32; 3]], labels: &[Label], patch: &mut [u32], curved: &[(u32, u32)], corners_of: &mut HashMap<u32, Vec<u32>>, s: &Setup, tolerance: f64, note: &dyn Fn(&str)) -> usize {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, s.size);
    let curved: HashSet<(u32, u32)> = curved.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
    let face = |i: usize| (labels[i].0, labels[i].1, labels[i].2);
    let mut merged = 0;
    let mut value_cache: HashMap<u32, Option<(f64, usize, usize)>> = HashMap::default();
    let mut pair_cache: HashMap<(u32, u32), Result<(f64, Vec<u32>, usize), &'static str>> = HashMap::default();
    for round in 0..8 {
        let members = members_of(patch);
        // Pairs whose every border edge is a cut inside one face and not a bend.
        let mut pairs: BTreeMap<(u32, u32), bool> = BTreeMap::new();
        for (e, f) in &edges {
            if let [i, j] = f[..] {
                if patch[i] != patch[j] {
                    let ok = face(i) == face(j) && !curved.contains(e);
                    let c = pairs.entry((patch[i].min(patch[j]), patch[i].max(patch[j]))).or_insert(true);
                    *c &= ok;
                }
            }
        }
        let pairs: Vec<(u32, u32)> = pairs.into_iter().filter(|p| p.1).map(|p| p.0).collect();
        if pairs.is_empty() {
            break;
        }
        let Traced { arcs, shapes, ids, whole, .. } = trace_arcs(v, triangles, &layout, patch, &members, corners_of, s.tile_fill);
        let (arcs, shapes) = merge_close_junctions(v, &arcs, &shapes, 2.0 * s.size, &|_| ());
        let points = fill::border_points(v, &arcs, &shapes, s.target, s.tris, s.project, &whole);
        let at: HashMap<u32, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        // A side of a patch as points, a side's last point the next side's first.
        let side_points = |cycle: &[(usize, bool)], corners: &[usize]| -> Vec<Vec<V3>> {
            // `cycle` as one ring of points; corners are indices of the ring.
            let _ = corners;
            let mut ring: Vec<V3> = Vec::new();
            for &(a, back) in cycle {
                let mut run = points[a].clone();
                if back {
                    run.reverse();
                }
                run.pop();
                ring.extend(run);
            }
            let k = corners.len();
            (0..k).map(|i| {
                let n = ring.len();
                let len = (corners[(i + 1) % k] + n - corners[i]) % n;
                (0..=len).map(|j| ring[(corners[i] + j) % n]).collect()
            }).collect()
        };
        let ring_len = |cycle: &[(usize, bool)]| cycle.iter().map(|&(a, _)| points[a].len() - 1).sum::<usize>();
        // The ring index where each arc of a cycle starts.
        let starts = |cycle: &[(usize, bool)]| -> Vec<usize> { cycle.iter().scan(0, |t, &(a, _)| { let k = *t; *t += points[a].len() - 1; Some(k) }).collect() };
        // A pair far over the quad limit is not tried: its area over the quad's says as much, and the fills are the cost.
        let area = |id: u32| members[&id].iter().map(|&i| { let [a, b, c] = triangles[i].map(|k| v[k as usize]); len(cross(sub(b, a), sub(c, a))) / 2.0 }).sum::<f64>() / (s.target * s.target);
        let pairs: Vec<(u32, u32)> = pairs.into_iter().filter(|&(a, b)| area(a) + area(b) <= 1.5 * most_quads() as f64).collect();
        let fresh: Vec<(u32, u32)> = pairs.iter().copied().filter(|p| !pair_cache.contains_key(p)).collect();
        {
            let ones: BTreeSet<u32> = fresh.iter().flat_map(|&(a, b)| [a, b]).filter(|id| !value_cache.contains_key(id)).collect();
            let ones: Vec<u32> = ones.into_iter().collect();
            let values: Vec<(u32, Option<(f64, usize, usize)>)> = ones.par_iter().map(|&id| {
                let Some(&k) = at.get(&id) else { return (id, None) };
                let cycle: Vec<(usize, bool)> = shapes[k].iter().flatten().copied().collect();
                let st = starts(&cycle);
                let corners: Vec<usize> = shapes[k].iter().scan(0, |t, side| { let c = st[*t]; *t += side.len(); Some(c) }).collect();
                let sides = side_points(&cycle, &corners);
                // A side of one point (two corners in one place) is no patch the filler can be asked about.
                if sides.iter().any(|side| side.len() < 2) {
                    return (id, None);
                }
                let alone = fill_alone(&sides, whole[k], s.tris, s.project, s.normal, s.off, s.rounds.min(settle()), s.relax_rounds.min(2 * settle()));
                (id, alone.value(s.target).map(|x| (x, alone.quads.len(), alone.broken(s.normal))))
            }).collect();
            value_cache.extend(values);
        }
        let apart: Vec<Option<(f64, usize, usize)>> = fresh.iter().flat_map(|&(a, b)| [value_cache[&a], value_cache[&b]]).collect();
        let outcomes: Vec<Result<(f64, Vec<u32>, usize), &'static str>> = fresh.par_iter().enumerate().map(|(pi, &(a, b))| {
            let (Some(va), Some(vb)) = (apart[2 * pi], apart[2 * pi + 1]) else { return Err("part unfilled") };
            let (Some(&ka), Some(&kb)) = (at.get(&a), at.get(&b)) else { return Err("no arcs") };
            let cycle_of = |k: usize| -> Vec<(usize, bool)> { shapes[k].iter().flatten().copied().collect() };
            let (ca, cb) = (cycle_of(ka), cycle_of(kb));
            let shared: HashSet<usize> = ca.iter().map(|x| x.0).filter(|x| cb.iter().any(|y| y.0 == *x)).collect();
            if shared.is_empty() {
                return Err("no shared arc");
            }
            // The cycle from just after its shared block, round to just before it; None unless the block is one run.
            let chain = |c: &[(usize, bool)]| -> Option<Vec<(usize, bool)>> {
                let n = c.len();
                let begins: Vec<usize> = (0..n).filter(|&i| !shared.contains(&c[i].0) && shared.contains(&c[(i + n - 1) % n].0)).collect();
                if begins.len() != 1 {
                    return None;
                }
                let out: Vec<(usize, bool)> = (0..n).map(|j| c[(begins[0] + j) % n]).take_while(|x| !shared.contains(&x.0)).collect();
                (out.len() + shared.len() == n && !out.is_empty()).then_some(out)
            };
            let (Some(chain_a), Some(chain_b)) = (chain(&ca), chain(&cb)) else { return Err("shared block not one run") };
            let end = |&(arc, back): &(usize, bool), at_end: bool| if back == at_end { arcs[arc][0] } else { *arcs[arc].last().unwrap() };
            if end(chain_a.last().unwrap(), true) != end(&chain_b[0], false) || end(chain_b.last().unwrap(), true) != end(&chain_a[0], false) {
                return Err("chains do not meet");
            }
            let cycle: Vec<(usize, bool)> = chain_a.into_iter().chain(chain_b).collect();
            let faces: Vec<usize> = members[&a].iter().chain(&members[&b]).copied().collect();
            let mut trial = patch.to_vec();
            members[&a].iter().for_each(|&i| trial[i] = b);
            let Some(outline) = Outline::of(&layout, v, &trial, &faces, s.size).filter(|o| (3..=most_sides()).contains(&o.corners.len())) else { return Err("corner count") };
            // A neighbour's corner on the merged border would stop being a place where three patches meet.
            let inside: HashSet<usize> = faces.iter().copied().collect();
            let lost = corners_of.iter().filter(|(p, _)| **p != a && **p != b).flat_map(|(_, c)| c).any(|&x| {
                layout.around(x).iter().any(|i| inside.contains(i)) && layout.around(x).iter().map(|&i| trial[i]).collect::<BTreeSet<_>>().len() < 3
            });
            if lost {
                return Err("neighbour corner lost");
            }
            // Each corner of the merged outline: the ring point nearest it.
            let n = ring_len(&cycle);
            let ring: Vec<V3> = cycle.iter().flat_map(|&(arc, back)| {
                let mut run = points[arc].clone();
                if back {
                    run.reverse();
                }
                run.pop();
                run
            }).collect();
            let mut corners: Vec<usize> = outline.corners.iter().map(|&c| (0..n).min_by(|&i, &j| len(sub(ring[i], v[c as usize])).total_cmp(&len(sub(ring[j], v[c as usize]))).then(i.cmp(&j))).unwrap()).collect();
            corners.sort_unstable();
            corners.dedup();
            if corners.len() != outline.corners.len() {
                return Err("corner mapping");
            }
            let sides = side_points(&cycle, &corners);
            if sides.iter().any(|side| side.len() < 2) {
                return Err("a side of one point");
            }
            let flat = s.tile_fill && patch_bend(v, triangles, &faces) <= flat_angle();
            let alone = fill_alone(&sides, flat, s.tris, s.project, s.normal, s.off, s.rounds.min(settle()), s.relax_rounds.min(2 * settle()));
            if alone.quads.len() > most_quads() {
                return Err("too many quads");
            }
            let broken = alone.broken(s.normal);
            // What the trial cannot see (thin walls) breaks parts as well as the whole: only a merge that breaks more is refused.
            if broken > va.2.max(vb.2) {
                return Err("merged fill broken");
            }
            let Some(vm) = alone.value(s.target) else { return Err("merged unfilled") };
            let (qa, qb) = (va.1 as f64, vb.1 as f64);
            let together = (va.0 * qa + vb.0 * qb) / (qa + qb);
            Ok((vm - together, outline.corners, alone.quads.len()))
        }).collect();
        pair_cache.extend(fresh.iter().copied().zip(outcomes));
        let outcomes: Vec<&Result<(f64, Vec<u32>, usize), &'static str>> = pairs.iter().map(|p| &pair_cache[p]).collect();
        let results: Vec<Option<(f64, Vec<u32>, usize)>> = outcomes.iter().map(|r| (*r).clone().ok()).collect();
        if std::env::var_os("GEODE_MERGE_LIST").is_some() {
            let mut why: BTreeMap<&str, usize> = BTreeMap::new();
            outcomes.iter().filter_map(|r| r.as_ref().err()).for_each(|e| *why.entry(e).or_default() += 1);
            note(&format!("MERGE refused: {why:?}"));
            let gains: Vec<String> = results.iter().flatten().map(|r| format!("{:.1}", r.0)).collect();
            note(&format!("MERGE round {round}: {} pairs inside a face, {} with both parts filled, {} merged patches filled; gains {gains:?}", pairs.len(), apart.chunks(2).filter(|c| c[0].is_some() && c[1].is_some()).count(), gains.len()));
        }
        // The largest gain first; ties by where the pair is; a patch joins once a round.
        let key = |a: u32| gkey(mul(members[&a].iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / members[&a].len() as f64), s.size);
        let mut order: Vec<(i64, [i64; 3], (u32, u32), usize)> = results.iter().enumerate().filter_map(|(pi, r)| {
            let (gain, _, _) = r.as_ref()?;
            (*gain >= margin() - tolerance).then(|| (-((*gain * 20.0).round() as i64), key(pairs[pi].0), pairs[pi], pi))
        }).collect();
        order.sort();
        let mut touched: HashSet<u32> = HashSet::default();
        let mut done = 0;
        for (_, _, (a, b), pi) in order {
            if touched.contains(&a) || touched.contains(&b) {
                continue;
            }
            let (gain, corners, quads) = results[pi].clone().unwrap();
            members[&a].iter().for_each(|&i| patch[i] = b);
            corners_of.remove(&a);
            corners_of.insert(b, corners);
            touched.extend([a, b]);
            done += 1;
            value_cache.remove(&a);
            value_cache.remove(&b);
            pair_cache.retain(|p, _| ![a, b].contains(&p.0) && ![a, b].contains(&p.1));
            if std::env::var_os("GEODE_MERGE_LIST").is_some() {
                note(&format!("MERGE round {round}: patches {a} and {b} ({} + {} triangles) at {:.3?}, gain {gain:.2}, {quads} quads", members[&a].len(), members[&b].len(), mul(members[&b].iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / members[&b].len() as f64)));
            }
        }
        merged += done;
        if done == 0 {
            break;
        }
    }
    merged
}
