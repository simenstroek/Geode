//! Shape patches: the surface of an SDF file cut into patches by which face of which primitive owns it, each patch
//! filled with quads (`fill`). The Quad Mesh node's third method and the scoreboard (`tests.rs`) both run this.

use super::*;
use crate::sdf_file::SdfFile;
use std::collections::{BTreeMap, BTreeSet};

mod merge;
mod neck;
mod prov;
mod rings;

#[cfg(test)]
pub(in crate::quadfield) use prov::{INK as PROV_INK, last_lines as prov_lines};

// Fixed hash keys: iteration order reaches the patch numbering, so the same file must walk the same way every run.
type Fixed = std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>;
type HashMap<K, V> = std::collections::HashMap<K, V, Fixed>;
type HashSet<K> = std::collections::HashSet<K, Fixed>;

/// Rounds of relaxing the inside of each patch. Fixed, not a node setting: 0 was worse on every harness model.
pub const RELAX_ROUNDS: usize = 60;
/// Flat patches of five corners or more are filled whole. Fixed, not a node setting: off was worse wherever it changed anything.
pub const TILE_FILL: bool = true;

/// The most border segments (perimeter over the edge) of a patch the searched filler takes whole.
const SEARCH_MOST: f64 = 160.0;

/// The knobs of the pipeline; the defaults are what the scoreboard measures.
pub(super) struct Options {
    /// The quad size in the file's units; None: the bounds' diagonal over `quads`.
    pub edge: Option<f64>,
    pub quads: f64,
    /// Cells along the longest side of the dense mesh the cutting starts from.
    pub resolution: usize,
    pub decimate: Option<usize>,
    pub relax: usize,
    /// Patches narrower than this many triangle sides are folded into a neighbour.
    pub thin: f64,
    /// The side of a chunk, in quads; 0 leaves the patches as they are.
    pub chunk: f64,
    /// How unequal opposite sides may be, as a share of the shorter, to end the surplus in triangles; 0 is all quads.
    pub tris: f64,
    pub rounds: usize,
    /// Rounds of per-patch relaxation of the points inside each patch (0: none).
    pub relax_rounds: usize,
    pub primitives: bool,
    pub no_split: bool,
    /// Stop with the patches as the filler would get them: no quads, and no error for what it could not trace.
    pub patches_only: bool,
    /// Cut long thin patches across from junction to junction, before narrow patches are folded.
    pub strips: bool,
    pub show_bad: bool,
    /// Join patches the filler is expected to do badly into a neighbour across a border that is not a sharp bend.
    pub join: bool,
    /// Print each patch's corners, side lengths and angles, with the share of bad quads expected from them.
    pub diagnose: bool,
    /// Patches of five corners or more that lie flat enough (`flat_patch`) are not cut but filled whole by the searched
    /// filler (`fill/tile.rs`).
    pub tile_fill: bool,
    /// Prototype fillers (simple.rs): 1 a grid with a stitched band, 2 rows from side to side, 3 searched cuts, 4 the drawn cut rules (cuts.rs); 0 the node's.
    pub simple: u8,
    /// Mirror planes (axis, coordinate) the shape was cut at for the symmetry mode: the patches lying in them are the cap,
    /// which is dropped after, so they get no quads, only their border as one face.
    pub mirror: Vec<(usize, f64)>,
}

impl Default for Options {
    fn default() -> Self {
        Options { strips: true, edge: None, quads: 100.0, resolution: 420, decimate: None, relax: 5, thin: 2.5, chunk: 0.0, tris: 0.0, rounds: 30, relax_rounds: RELAX_ROUNDS, primitives: false, no_split: false, patches_only: false, show_bad: false, join: false, diagnose: false, simple: 0, tile_fill: TILE_FILL, mirror: Vec::new() }
    }
}

/// What the pipeline made, with the cut triangle mesh behind it.
// The node reads the faces; the scoreboard reads the rest.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) struct Patched {
    pub v: Vec<V3>,
    pub triangles: Vec<[u32; 3]>,
    /// The patch of each triangle, and the patches that were filled.
    pub patch: Vec<u32>,
    pub done: HashSet<u32>,
    pub patches: usize,
    pub positions: Vec<V3>,
    /// The quads first (`quads` of them), then the triangles.
    pub faces: Vec<Vec<u32>>,
    pub quads: usize,
    pub target: f64,
    /// A typical side of the dense mesh's triangles.
    pub size: f64,
    /// Mean corner error of the quads from 90 degrees, and the percentage of bad ones.
    pub corner: f64,
    pub bad: f64,
    /// Preview only: the border edges that run along a sharp bend of the surface.
    pub curved: Vec<(u32, u32)>,
    /// The corners `four_corners` settled, by patch.
    pub corners: HashMap<u32, Vec<u32>>,
    /// Per filled patch: (patch id, sides, first quad, end quad, way).
    pub spans: Vec<(u32, usize, usize, usize, Option<usize>)>,
    /// The patch id of each of `faces`, `u32::MAX` where a face (a triangle among the quads) has none.
    pub face_patch: Vec<u32>,
}

/// The edges that lie between two faces of different patches, or on only one face. A face without a patch (`u32::MAX`)
/// never makes a border by itself.
pub(super) fn border_edges(faces: &[Vec<u32>], face_patch: &[u32]) -> Vec<(u32, u32)> {
    let mut sharing: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
    for (i, face) in faces.iter().enumerate() {
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            sharing.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    sharing.into_iter()
        .filter(|(_, on)| {
            let known: Vec<u32> = on.iter().map(|&i| face_patch.get(i).copied().unwrap_or(u32::MAX)).filter(|&p| p != u32::MAX).collect();
            on.len() == 1 || known.iter().any(|&p| p != known[0])
        })
        .map(|(edge, _)| edge)
        .collect()
}

/// Open, non-manifold and doubly-run edges.
pub(super) fn edge_defects(faces: &[Vec<u32>]) -> (usize, usize, usize) {
    let mut edges: HashMap<(u32, u32), (usize, usize)> = HashMap::default();
    for f in faces {
        for k in 0..f.len() {
            let (a, b) = (f[k], f[(k + 1) % f.len()]);
            let e = edges.entry((a.min(b), a.max(b))).or_default();
            if a < b { e.0 += 1 } else { e.1 += 1 }
        }
    }
    let open = edges.values().filter(|e| e.0 + e.1 == 1).count();
    let many = edges.values().filter(|e| e.0 + e.1 > 2).count();
    let twice = edges.values().filter(|e| e.0 > 1 || e.1 > 1).count();
    (open, many, twice)
}

pub(super) fn mean_edge(positions: &[V3], faces: &[Vec<u32>]) -> f64 {
    let edges: HashSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
    edges.iter().map(|&(a, b)| len(sub(positions[a as usize], positions[b as usize]))).sum::<f64>() / edges.len().max(1) as f64
}

/// The face of a primitive at `q` (in its own frame) and which side of each of its axis planes `q` is on, one bit per
/// axis. The axis plane a face is perpendicular to is left out. Every kind but a tube is cut by the same planes as the
/// Composer's patch preview (`patch_color` in `composer_view.wgsl`: keep the two identical).
///
/// A cap (the flat end of a cylinder, polygon, prism or stretched box) is everything beyond the cap plane, which runs
/// `Primitive::cap_offset` inside the cap face, so the side faces end there whatever the surface does at a round edge.
/// A stretched shape (`Primitive::stretch`) has its long axis cut into `stretch_tiles(n)` tiles instead of two halves:
/// the tile number is kept above the three sign bits.
pub(super) fn face_and_axis_sides(s:&crate::sdf_model::Primitive, q: V3) -> (u8, u32) {
    face_and_axis_sides_at(s, q, 0.0)
}

/// `face_and_axis_sides` for a point `depth` inside the shape's own surface: as on the shape shrunk by `depth`
/// (`Primitive::is_on_cap_at`). The floor of a deboss is its host's surface moved in by the mode's depth; without this
/// a floor deeper than the cap plane took the side face's label across the whole cap, and ran round the rim in one piece.
pub(super) fn face_and_axis_sides_at(s:&crate::sdf_model::Primitive, q: V3, depth: f64) -> (u8, u32) {
    use crate::sdf_model::PrimitiveKind;
    let h = s.half;
    let cap = s.is_on_cap_at(q, depth);
    let (face, across) = match s.kind {
        PrimitiveKind::Box => {
            // Faces with no flat part across an axis the rounding fills (a slot rounded right across its width) are only
            // the rounding between that axis's own two faces, and belong to them.
            let full = s.fully_rounded_at(depth);
            let k = match cap {
                Some(k) => k,
                None => (0..3).filter(|&i| Some(i) != s.cap_axis() && (full == 0 || full & 1 << i != 0)).max_by(|&i, &j| (q[i].abs() - h[i]).total_cmp(&(q[j].abs() - h[j]))).unwrap(),
            };
            (2 * k as u8 + (q[k] > 0.0) as u8, Some(k))
        }
        PrimitiveKind::Cylinder => match cap {
            Some(k) => (1 + (q[k] > 0.0) as u8, Some(k)),
            None => (0, None),
        },
        PrimitiveKind::Polygon => (s.polygon_face_at(q, depth), cap),
        PrimitiveKind::Prism => match cap {
            Some(k) => (1 + (q[k] > 0.0) as u8, Some(k)),
            None => (s.prism_wall(q), None),
        },
        _ => (0, None),
    };
    let mut sides = (0..3).filter(|&k| Some(k) != across && q[k] > 0.0).fold(0, |m, k| m | 1 << k);
    if let Some((_, tile)) = s.stretch_tile(q).filter(|&(axis, _)| Some(axis) != across) {
        sides |= tile << 3;
    }
    (face, sides)
}

/// The patch label of the assembly point `a`: the primitive copy that owns it (an index into `shapes`, `usize::MAX` for
/// none), its face and its axis sides. The copy of a mirror or repeat is the one the Composer's patch view colours
/// (`shape_local` in `composer_view.wgsl`: the fold sign, the linear cell, the nearer radial copy), in that copy's frame.
pub(crate) fn shape_label(field: &crate::sdf_model::LayerField, shapes: &[crate::sdf_model::Primitive], a: V3) -> (usize, u8, u32) {
    use crate::sdf_model::PrimitiveKind;
    let Some(owner) = field.owner(a) else { return (usize::MAX, 0, 0) };
    let copy = field.shape_copy_and_distance(&owner, a);
    let Some(best) = shapes.iter().position(|s| s.path == owner && copy.is_none_or(|c| c.1 == s.copy)) else { return (usize::MAX, 0, 0) };
    let s = &shapes[best];
    let (face, sides) = match copy {
        // A surface inside its owner's own (a deboss floor, a cut's blend) is cut as on the owner shrunk by that depth.
        Some((q, _, d)) if s.kind != PrimitiveKind::Tube => face_and_axis_sides_at(s, q.map(|v| v * s.scale), (-d).max(0.0) * s.scale),
        _ => (0, around_tube(s, a)),
    };
    (best, face, sides)
}

/// A tube's own axes: which Bezier segment of it `p` is by, which side of the plane the spline bends in, and whether it
/// is on the inside or the outside of the bend.
fn around_tube(s: &crate::sdf_model::Primitive, p: V3) -> u32 {
    let point = |k: &[[f64; 4]; 4], i: usize| [k[i][0], k[i][1], k[i][2]];
    // The plane of the control points, from the turns between them.
    let all: Vec<V3> = s.segments.iter().flat_map(|k| (0..4).map(|i| point(k, i))).collect();
    let flat = all.windows(3).fold([0.0; 3], |sum, w| {
        let n = cross(sub(w[1], w[0]), sub(w[2], w[1]));
        add(sum, if dot(n, sum) < 0.0 { mul(n, -1.0) } else { n })
    });
    let flat = if len(flat) > 1e-9 { unit(flat) } else { [0.0, 0.0, 1.0] };
    let mut best = (f64::INFINITY, 0, [0.0; 3], [0.0; 3]);
    for (n, k) in s.segments.iter().enumerate() {
        for step in 0..=64 {
            let t = step as f64 / 64.0;
            let u = 1.0 - t;
            let at: V3 = std::array::from_fn(|i| u * u * u * k[0][i] + 3.0 * u * u * t * k[1][i] + 3.0 * u * t * t * k[2][i] + t * t * t * k[3][i]);
            let d = len(sub(p, at));
            if d < best.0 {
                let along: V3 = std::array::from_fn(|i| u * u * (k[1][i] - k[0][i]) + 2.0 * u * t * (k[2][i] - k[1][i]) + t * t * (k[3][i] - k[2][i]));
                best = (d, n as u32, at, along);
            }
        }
    }
    let (_, segment, at, along) = best;
    let from = sub(p, at);
    (dot(from, flat) > 0.0) as u32 | ((dot(from, cross(flat, along)) > 0.0) as u32) << 1 | segment << 3
}

/// The triangles at each side.
pub(super) fn edges_of(triangles: &[[u32; 3]]) -> HashMap<(u32, u32), Vec<usize>> {
    let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::default();
    for (i, t) in triangles.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            edges.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    edges
}

/// Gives the triangles of each small patch that is no disk (a Moebius strip or a ring where the mesher's surface passes
/// from one side of a sheet to the other as the sheet thins out under the sampling) to the patches around it, from the
/// border inwards, each to the neighbour it shares most sides with. Kept only when every patch that grew is still a disk.
/// Returns how many patches went.
fn dissolve_twisted(v: &[V3], triangles: &[[u32; 3]], patch: &mut [u32], size: f64, most: usize) -> usize {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let across = |i: usize| -> Vec<usize> {
        (0..3).flat_map(|k| {
            let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
            edges[&(a.min(b), a.max(b))].iter().copied().filter(|&j| j != i).collect::<Vec<_>>()
        }).collect()
    };
    let mut done = 0;
    for (id, faces) in members_of(patch) {
        if faces.len() > most || layout.corners(patch, &faces).is_some() {
            continue;
        }
        let before: Vec<(usize, u32)> = faces.iter().map(|&i| (i, patch[i])).collect();
        let mut left = faces.clone();
        let mut grew: BTreeSet<u32> = BTreeSet::new();
        while !left.is_empty() {
            let mut moves = Vec::new();
            for &i in &left {
                let mut count: BTreeMap<u32, usize> = BTreeMap::new();
                across(i).into_iter().filter(|&j| patch[j] != id).for_each(|j| *count.entry(patch[j]).or_default() += 1);
                if let Some((&q, _)) = count.iter().max_by_key(|e| (*e.1, std::cmp::Reverse(*e.0))) {
                    moves.push((i, q));
                }
            }
            if moves.is_empty() {
                break;
            }
            for &(i, q) in &moves {
                patch[i] = q;
                grew.insert(q);
            }
            left.retain(|&i| patch[i] == id);
        }
        let members = members_of(patch);
        if left.is_empty() && grew.iter().all(|q| layout.corners(patch, &members[q]).is_some()) {
            done += 1;
        } else {
            before.iter().for_each(|&(i, p)| patch[i] = p);
        }
    }
    done
}

/// The border sides of every band along an edge: a patch whose two neighbours with the longest borders meet roughly
/// square (mean normals more than 60 degrees from parallel or opposite).
fn edge_bands(v: &[V3], triangles: &[[u32; 3]], patch: &[u32]) -> Vec<(u32, u32)> {
    let mut normal: HashMap<u32, V3> = HashMap::default();
    for (i, t) in triangles.iter().enumerate() {
        let n = cross(sub(v[t[1] as usize], v[t[0] as usize]), sub(v[t[2] as usize], v[t[0] as usize]));
        let m = normal.entry(patch[i]).or_insert([0.0; 3]);
        *m = add(*m, n);
    }
    let mut shared: HashMap<u32, BTreeMap<u32, f64>> = HashMap::default();
    let mut sides: HashMap<u32, Vec<(u32, u32)>> = HashMap::default();
    for (&(a, b), faces) in &edges_of(triangles) {
        if let [i, j] = faces[..] {
            let (p, q) = (patch[i], patch[j]);
            if p != q {
                let l = len(sub(v[a as usize], v[b as usize]));
                *shared.entry(p).or_default().entry(q).or_default() += l;
                *shared.entry(q).or_default().entry(p).or_default() += l;
                sides.entry(p).or_default().push((a, b));
                sides.entry(q).or_default().push((a, b));
            }
        }
    }
    let band = |p: u32| {
        let Some(near) = shared.get(&p) else { return false };
        let mut near: Vec<(f64, u32)> = near.iter().map(|(&q, &l)| (l, q)).collect();
        near.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
        near.len() >= 2 && dot(unit(normal[&near[0].1]), unit(normal[&near[1].1])).abs() < 0.5
    };
    let mut standing: Vec<(u32, u32)> = sides.into_iter().filter(|&(p, _)| band(p)).flat_map(|(_, s)| s).collect();
    standing.sort_unstable();
    standing.dedup();
    standing
}

/// The triangles less the connected pieces (through shared points) whose area is under `least`.
fn without_crumbs(v: &[V3], triangles: Vec<[u32; 3]>, least: f64) -> Vec<[u32; 3]> {
    let mut parent: Vec<u32> = (0..v.len() as u32).collect();
    fn root(parent: &mut [u32], mut a: u32) -> u32 {
        while parent[a as usize] != a {
            parent[a as usize] = parent[parent[a as usize] as usize];
            a = parent[a as usize];
        }
        a
    }
    for t in &triangles {
        for k in 1..3 {
            let (a, b) = (root(&mut parent, t[0]), root(&mut parent, t[k]));
            parent[a.max(b) as usize] = a.min(b);
        }
    }
    let area = |t: &[u32; 3]| 0.5 * len(cross(sub(v[t[1] as usize], v[t[0] as usize]), sub(v[t[2] as usize], v[t[0] as usize])));
    let mut total: HashMap<u32, f64> = HashMap::default();
    for t in &triangles {
        *total.entry(root(&mut parent, t[0])).or_default() += area(t);
    }
    triangles.into_iter().filter(|t| total[&root(&mut parent, t[0])] >= least).collect()
}

/// Where two sheets of the mesher's surface touch, an edge has four triangles and no border can be walked past it. The
/// sheets are parted: such an edge gets a point of its own for each pair of triangles that bound the same solid, moved a
/// little their way, and a corner point still shared by two fans is doubled. Returns how many edges were parted.
fn unpinch(v: &mut Vec<V3>, triangles: &mut Vec<[u32; 3]>) -> usize {
    let mut ends: BTreeSet<u32> = BTreeSet::new();
    let mut parted = 0;
    // (forward faces run from `a` to `b`)
    let forward = |t: [u32; 3], a: u32, b: u32| (0..3).any(|k| t[k] == a && t[(k + 1) % 3] == b);
    // The edge map is kept up to date as faces are split, and the pinched edges with it (the smallest goes first).
    let mut edges = edges_of(triangles);
    let pinched = |edges: &HashMap<(u32, u32), Vec<usize>>, triangles: &[[u32; 3]], (a, b): (u32, u32)| edges.get(&(a, b)).is_some_and(|f| f.len() == 4 && f.iter().filter(|&&i| forward(triangles[i], a, b)).count() == 2);
    let mut pinches: BTreeSet<(u32, u32)> = edges.keys().copied().filter(|&e| pinched(&edges, triangles, e)).collect();
    let edges_at = |t: [u32; 3]| [0, 1, 2].map(|k| (t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3])));
    loop {
        if stop() {
            return parted;
        }
        let Some(&(a, b)) = pinches.iter().next() else { break };
        let mut faces = edges[&(a, b)].clone();
        faces.sort_unstable();
        let mut touched: Vec<(u32, u32)> = Vec::new();
        let (pa, pb) = (v[a as usize], v[b as usize]);
        let (along, mid) = (unit(sub(pb, pa)), mul(add(pa, pb), 0.5));
        let third = |t: [u32; 3]| t.into_iter().find(|&c| c != a && c != b).unwrap();
        // The direction of a face from the edge.
        let out = |i: usize| {
            let w = sub(v[third(triangles[i]) as usize], pa);
            unit(sub(w, mul(along, dot(w, along))))
        };
        let (ahead, back): (Vec<usize>, Vec<usize>) = faces.iter().copied().partition(|&i| forward(triangles[i], a, b));
        // The partner of the first is the first face met turning from it into the solid.
        let w = out(ahead[0]);
        let inward = mul(cross(along, w), -1.0);
        let turn = |i: usize| dot(out(i), inward).atan2(dot(out(i), w)).rem_euclid(std::f64::consts::TAU);
        let partner = if turn(back[0]) < turn(back[1]) { 0 } else { 1 };
        for pair in [[ahead[0], back[partner]], [ahead[1], back[1 - partner]]] {
            let toward = mul(add(v[third(triangles[pair[0]]) as usize], v[third(triangles[pair[1]]) as usize]), 0.5);
            v.push(add(mid, mul(sub(toward, mid), 0.1)));
            let m = v.len() as u32 - 1;
            for i in pair {
                let t = triangles[i];
                let k = (0..3).find(|&k| t[k] != a && t[k] != b).unwrap();
                let (c, x, y) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
                for e in edges_at(t) {
                    edges.get_mut(&e).unwrap().retain(|&f| f != i);
                    touched.push(e);
                }
                triangles[i] = [c, x, m];
                triangles.push([c, m, y]);
                for (f, t) in [(i, triangles[i]), (triangles.len() - 1, triangles[triangles.len() - 1])] {
                    for e in edges_at(t) {
                        edges.entry(e).or_default().push(f);
                        touched.push(e);
                    }
                }
            }
        }
        for e in touched {
            if pinched(&edges, triangles, e) {
                pinches.insert(e);
            } else {
                pinches.remove(&e);
            }
        }
        ends.extend([a, b]);
        parted += 1;
    }
    for &a in &ends {
        let around: Vec<usize> = (0..triangles.len()).filter(|&i| triangles[i].contains(&a)).collect();
        part_point(v, triangles, a, &around);
    }
    parted
}

/// Gives point `a` a copy for each fan of the triangles `around` it (those that share a side from it) after the first.
/// Returns how many copies were made.
fn part_point(v: &mut Vec<V3>, triangles: &mut [[u32; 3]], a: u32, around: &[usize]) -> usize {
    let mut fan: Vec<usize> = (0..around.len()).collect();
    for i in 0..around.len() {
        for j in 0..i {
            if triangles[around[i]].iter().any(|&c| c != a && triangles[around[j]].contains(&c)) && fan[i] != fan[j] {
                let (from, to) = (fan[i], fan[j]);
                fan.iter_mut().filter(|f| **f == from).for_each(|f| *f = to);
            }
        }
    }
    let mut copies = 0;
    for other in fan.iter().copied().collect::<BTreeSet<_>>().into_iter().skip(1) {
        v.push(v[a as usize]);
        let copy = v.len() as u32 - 1;
        for (n, &i) in around.iter().enumerate() {
            if fan[n] == other {
                triangles[i].iter_mut().filter(|c| **c == a).for_each(|c| *c = copy);
            }
        }
        copies += 1;
    }
    copies
}

/// The most a narrow ring and its island may cover, in quads, for the ring to take the island in (`cut_rings`).
const ISLAND_QUADS: f64 = 8.0;

/// A patch that is a ring (two border loops, as round a boss the labels did not part from it) is no disk and stays
/// unfilled. It is cut across twice, along the shortest mesh paths from loop to loop, the second as far round the loops
/// from the first as it can be (a quarter of each loop kept clear of the first's ends): two strips of four corners that
/// fill as rows. A ring narrower than a quad round a small island takes the island in instead. Returns how many rings
/// were cut and how many took their island in.
fn cut_rings(v: &[V3], triangles: &[[u32; 3]], patch: &mut [u32], size: f64, target: f64) -> (usize, usize) {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let mut next = patch.iter().copied().max().map_or(0, |m| m + 1);
    let (mut cut, mut joined) = (0, 0);
    for (id, faces) in members_of(patch) {
        if layout.corners(patch, &faces).is_some() {
            continue;
        }
        let loops = layout.loops(patch, &faces);
        let points: HashSet<u32> = faces.iter().flat_map(|&i| triangles[i]).collect();
        let sides: HashSet<(u32, u32)> = faces.iter().flat_map(|&i| (0..3).map(move |k| (i, k))).map(|(i, k)| {
            let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
            (a.min(b), a.max(b))
        }).collect();
        // A ring: two loops and Euler characteristic 0.
        if loops.len() != 2 || points.len() as i64 - sides.len() as i64 + faces.len() as i64 != 0 {
            continue;
        }
        // A ring narrower than a quad round a small island (both less than `ISLAND_QUADS`) holds no row of quads: the island's
        // patches join it, which leaves one disk; the patch outside keeps its hole as it was.
        let length = |l: &Vec<u32>| (0..l.len()).map(|i| len(sub(v[l[(i + 1) % l.len()] as usize], v[l[i] as usize]))).sum::<f64>();
        let area_of = |faces: &[usize]| faces.iter().map(|&i| {
            let [a, b, c] = triangles[i].map(|k| v[k as usize]);
            len(cross(sub(b, a), sub(c, a))) / 2.0
        }).sum::<f64>();
        let area = area_of(&faces);
        if 2.0 * area / (length(&loops[0]) + length(&loops[1])) < target {
            let ring: HashSet<usize> = faces.iter().copied().collect();
            let inner = if length(&loops[0]) <= length(&loops[1]) { &loops[0] } else { &loops[1] };
            let mut island: Vec<usize> = (0..inner.len()).flat_map(|i| {
                let (a, b) = (inner[i], inner[(i + 1) % inner.len()]);
                edges[&(a.min(b), a.max(b))].iter().copied().filter(|f| !ring.contains(f)).collect::<Vec<_>>()
            }).collect();
            island.sort_unstable();
            island.dedup();
            let mut seen: HashSet<usize> = island.iter().copied().collect();
            let (most, mut k, mut small) = (ISLAND_QUADS * target * target, 0, true);
            let mut grown = area_of(&island);
            while k < island.len() {
                if grown + area > most {
                    small = false;
                    break;
                }
                let t = triangles[island[k]];
                for j in 0..3 {
                    for &f in &edges[&(t[j].min(t[(j + 1) % 3]), t[j].max(t[(j + 1) % 3]))] {
                        if !ring.contains(&f) && seen.insert(f) {
                            island.push(f);
                            grown += area_of(&[f]);
                        }
                    }
                }
                k += 1;
            }
            if small && !island.is_empty() {
                let mut trial = patch.to_vec();
                island.iter().for_each(|&i| trial[i] = id);
                let all: Vec<usize> = faces.iter().chain(&island).copied().collect();
                if layout.corners(&trial, &all).is_some() {
                    patch.copy_from_slice(&trial);
                    joined += 1;
                    continue;
                }
            }
        }
        let mut beside: HashMap<u32, Vec<u32>> = HashMap::default();
        for &(a, b) in &sides {
            beside.entry(a).or_default().push(b);
            beside.entry(b).or_default().push(a);
        }
        beside.values_mut().for_each(|l| l.sort_unstable());
        let on_loop: HashMap<u32, usize> = loops.iter().enumerate().flat_map(|(n, l)| l.iter().map(move |&a| (a, n))).collect();
        // Distance along each loop from its first point.
        let along: HashMap<u32, f64> = loops.iter().flat_map(|l| {
            let mut gone = 0.0;
            (0..l.len()).map(move |i| {
                let here = gone;
                gone += len(sub(v[l[(i + 1) % l.len()] as usize], v[l[i] as usize]));
                (l[i], here)
            }).collect::<Vec<_>>()
        }).collect();
        let total: Vec<f64> = loops.iter().map(|l| (0..l.len()).map(|i| len(sub(v[l[(i + 1) % l.len()] as usize], v[l[i] as usize]))).sum()).collect();
        // The shortest path from loop 0 to loop 1 through inner points not in `blocked`, from its point on loop 1 back.
        let shortest = |blocked: &HashSet<u32>| -> Option<Vec<u32>> {
            let mut best: HashMap<u32, (f64, u32)> = HashMap::default();
            let mut queue = std::collections::BinaryHeap::new();
            for &a in loops[0].iter().filter(|a| !blocked.contains(a)) {
                best.insert(a, (0.0, a));
                queue.push(std::cmp::Reverse((0u64, a)));
            }
            while let Some(std::cmp::Reverse((d, x))) = queue.pop() {
                if f64::from_bits(d) > best[&x].0 {
                    continue;
                }
                if on_loop.get(&x) == Some(&1) {
                    let mut path = vec![x];
                    while best[&path[path.len() - 1]].1 != path[path.len() - 1] {
                        path.push(best[&path[path.len() - 1]].1);
                    }
                    return Some(path);
                }
                for &y in beside.get(&x).into_iter().flatten() {
                    // On to an inner point, or to loop 1; never along loop 0.
                    if blocked.contains(&y) || on_loop.get(&y) == Some(&0) {
                        continue;
                    }
                    let there = best[&x].0 + len(sub(v[x as usize], v[y as usize]));
                    if best.get(&y).is_none_or(|old| there < old.0) {
                        best.insert(y, (there, x));
                        queue.push(std::cmp::Reverse((there.to_bits(), y)));
                    }
                }
            }
            None
        };
        let Some(first) = shortest(&HashSet::default()) else { continue };
        let ends = [first[first.len() - 1], first[0]];
        let near = |a: u32| on_loop.get(&a).is_some_and(|&n| {
            let d = (along[&a] - along[&ends[n]]).abs();
            d.min(total[n] - d) < total[n] / 4.0
        });
        let blocked: HashSet<u32> = points.iter().copied().filter(|&a| near(a)).chain(first.iter().copied()).collect();
        let Some(second) = shortest(&blocked) else { continue };
        let along_cuts: HashSet<(u32, u32)> = first.windows(2).chain(second.windows(2)).map(|w| (w[0].min(w[1]), w[0].max(w[1]))).collect();
        let inside: HashSet<usize> = faces.iter().copied().collect();
        let mut seen: HashSet<usize> = HashSet::default();
        let mut pieces: Vec<Vec<usize>> = Vec::new();
        for &start in &faces {
            if !seen.insert(start) {
                continue;
            }
            let mut piece = vec![start];
            let mut k = 0;
            while k < piece.len() {
                let t = triangles[piece[k]];
                for j in 0..3 {
                    let key = (t[j].min(t[(j + 1) % 3]), t[j].max(t[(j + 1) % 3]));
                    if !along_cuts.contains(&key) {
                        piece.extend(edges[&key].iter().copied().filter(|f| inside.contains(f) && seen.insert(*f)));
                    }
                }
                k += 1;
            }
            pieces.push(piece);
        }
        let mut trial = patch.to_vec();
        for (n, piece) in pieces.iter().enumerate() {
            piece.iter().for_each(|&i| trial[i] = next + n as u32);
        }
        if pieces.len() == 2 && pieces.iter().all(|p| layout.corners(&trial, p).is_some()) {
            patch.copy_from_slice(&trial);
            prov::born([next, next + 1], "ring", id);
            next += 2;
            cut += 1;
        }
    }
    (cut, joined)
}

/// Where a thin sheet is grazed by a cut, the mesher's surface can touch itself at a point inside a patch: the patch is
/// then a disk with two of its inner points made one, which no border walk sees and the filler cannot take. Such a point,
/// all of whose triangles are in one patch that is no disk, gets a copy for each fan. Returns how many copies were made.
fn part_pinched_points(v: &mut Vec<V3>, triangles: &mut [[u32; 3]], patch: &[u32], size: f64) -> usize {
    let mut found: Vec<(u32, Vec<usize>)> = Vec::new();
    {
        let edges = edges_of(triangles);
        let layout = Layout::new(v, triangles, &edges, size);
        for (id, faces) in members_of(patch) {
            if layout.corners(patch, &faces).is_some() {
                continue;
            }
            let points: BTreeSet<u32> = faces.iter().flat_map(|&i| triangles[i]).collect();
            found.extend(points.into_iter().filter(|&a| layout.around(a).iter().all(|&i| patch[i] == id)).map(|a| (a, layout.around(a).to_vec())));
        }
    }
    found.into_iter().map(|(a, around)| part_point(v, triangles, a, &around)).sum()
}

/// The patch of each triangle: the connected runs of one label.
fn runs<T: PartialEq>(edges: &HashMap<(u32, u32), Vec<usize>>, labels: &[T]) -> Vec<u32> {
    let mut parent: Vec<u32> = (0..labels.len() as u32).collect();
    for faces in edges.values() {
        for pair in faces.windows(2) {
            if labels[pair[0]] == labels[pair[1]] {
                let (a, b) = (find(&mut parent, pair[0] as u32), find(&mut parent, pair[1] as u32));
                parent[a as usize] = b;
            }
        }
    }
    (0..labels.len() as u32).map(|i| find(&mut parent, i)).collect()
}

/// What judging a patch needs: which triangles meet at each side and vertex.
pub(super) struct Layout<'a> {
    v: &'a [V3],
    triangles: &'a [[u32; 3]],
    beside: Vec<Vec<usize>>,
    around: Vec<Vec<usize>>,
    /// A typical triangle side, to measure along borders.
    size: f64,
}

impl<'a> Layout<'a> {
    pub(super) fn new(v: &'a [V3], triangles: &'a [[u32; 3]], edges: &HashMap<(u32, u32), Vec<usize>>, size: f64) -> Layout<'a> {
        let mut beside = vec![Vec::new(); triangles.len()];
        for faces in edges.values() {
            for &i in faces {
                beside[i].extend(faces.iter().filter(|&&j| j != i));
            }
        }
        let mut around = vec![Vec::new(); v.len()];
        triangles.iter().enumerate().for_each(|(i, t)| t.iter().for_each(|&a| around[a as usize].push(i)));
        Layout { v, triangles, beside, around, size }
    }

    pub(super) fn around(&self, a: u32) -> &[usize] {
        &self.around[a as usize]
    }

    /// The border loops of the triangles `faces`, all of one patch.
    pub(super) fn loops(&self, patch: &[u32], faces: &[usize]) -> Vec<Vec<u32>> {
        let id = patch[faces[0]];
        let mut next: HashMap<u32, u32> = HashMap::default();
        for &i in faces {
            let t = self.triangles[i];
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if !self.beside[i].iter().any(|&j| patch[j] == id && self.triangles[j].contains(&a) && self.triangles[j].contains(&b)) {
                    next.insert(a, b);
                }
            }
        }
        let mut loops = Vec::new();
        while let Some(&start) = next.keys().min_by_key(|&&a| (gkey(self.v[a as usize], self.size), a)) {
            let mut at = start;
            let mut walk = Vec::new();
            while let Some(to) = next.remove(&at) {
                walk.push(at);
                at = to;
            }
            loops.push(walk);
        }
        loops
    }

    /// For a patch that is a disk, how often its border turns where other patches meet it; a neighbour's corner on a
    /// straight side (a T-junction) is not one of its own.
    pub(super) fn corners(&self, patch: &[u32], faces: &[usize]) -> Option<usize> {
        self.corner_points(patch, faces).map(|c| c.len())
    }

    /// The vertices where those corners are.
    fn corner_points(&self, patch: &[u32], faces: &[usize]) -> Option<Vec<u32>> {
        self.shared_points(patch, faces, std::f64::consts::FRAC_1_SQRT_2)
    }

    /// The same at any angle, T-junctions with it: what the five and six cut counts. The earlier cutting steps run in
    /// rounds, and would count the Ts of their own last round.
    fn junction_points(&self, patch: &[u32], faces: &[usize]) -> Option<Vec<u32>> {
        self.shared_points(patch, faces, 2.0)
    }

    /// Junctions of a disk's border where the cosine of its turn is under `straight`.
    fn shared_points(&self, patch: &[u32], faces: &[usize], straight: f64) -> Option<Vec<u32>> {
        let vertices: HashSet<u32> = faces.iter().flat_map(|&i| self.triangles[i]).collect();
        let sides: HashSet<(u32, u32)> = faces.iter().flat_map(|&i| (0..3).map(move |k| (i, k))).map(|(i, k)| {
            let (a, b) = (self.triangles[i][k], self.triangles[i][(k + 1) % 3]);
            (a.min(b), a.max(b))
        }).collect();
        let loops = self.loops(patch, faces);
        if loops.len() != 1 || vertices.len() as i64 - sides.len() as i64 + faces.len() as i64 != 1 {
            return None;
        }
        let border = &loops[0];
        let n = border.len();
        // Distances along the border, since cutting leaves its pieces of very different lengths.
        let at = |j: usize| self.v[border[j % n] as usize];
        let mut along = vec![0.0; n + 1];
        for i in 0..n {
            along[i + 1] = along[i] + len(sub(at(i + 1), at(i)));
        }
        let total = along[n];
        let reach = (4.0 * self.size).min(total / 8.0);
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
        let cosine = |i: usize| dot(unit(sub(at(i), from(i, n - 1))), unit(sub(from(i, 1), at(i))));
        let turns: Vec<usize> = (0..n).filter(|&i| {
            let a = border[i] as usize;
            let patches: HashSet<u32> = self.around[a].iter().map(|&j| patch[j]).collect();
            patches.len() >= 3 && cosine(i) < straight
        }).collect();
        // Several junctions at one rounded corner are one corner.
        let mut apart: Vec<u32> = (0..turns.len()).filter(|&k| (along[turns[k]] - along[turns[(k + turns.len() - 1) % turns.len()]]).rem_euclid(total) > reach / 2.0).map(|k| border[turns[k]]).collect();
        if apart.is_empty() {
            apart.extend(turns.first().map(|&i| border[i]));
        }
        // A turn that is only a little over the corner threshold is a bend of the proxy's noise as often as a corner (real
        // turns of 45 degrees are common: the diagonals of rounded edges), and two mirror twins land on either side of it.
        // Beyond four corners the softest of them (under `soft_corner` degrees) are not corners.
        let soft = SOFT_CORNER;
        if straight < 1.5 {
            let position: HashMap<u32, usize> = (0..n).map(|i| (border[i], i)).collect();
            while apart.len() > 4 {
                // Soft against the others too: the corners of a regular hexagon are all 60 degrees and all real.
                let turn: Vec<f64> = apart.iter().map(|a| cosine(position[a]).clamp(-1.0, 1.0).acos().to_degrees()).collect();
                let total: f64 = turn.iter().sum();
                let softest = (0..turn.len()).min_by(|&a, &b| turn[a].total_cmp(&turn[b])).unwrap();
                let others = (total - turn[softest]) / (turn.len() - 1) as f64;
                if turn[softest] < soft && turn[softest] < 0.75 * others {
                    apart.remove(softest);
                } else {
                    break;
                }
            }
        }
        Some(apart)
    }

    /// The connected runs of `faces` that lie on one side.
    pub(super) fn components(&self, faces: &[usize], side: &Sides) -> Vec<Vec<usize>> {
        let mut seen = HashSet::default();
        let mut out = Vec::new();
        for &first in faces {
            if !seen.insert(first) {
                continue;
            }
            let mut piece = vec![first];
            let mut k = 0;
            while k < piece.len() {
                for &j in &self.beside[piece[k]] {
                    if side.get(&j) == side.get(&first) && seen.insert(j) {
                        piece.push(j);
                    }
                }
                k += 1;
            }
            out.push(piece);
        }
        out
    }
}

/// The longest cut across a strip, in its widths. A chord much longer than the width runs diagonally from a junction to a far
/// corner and cuts the strip into a triangle and a trapezoid (1.4 was tried: worse).
const STRIP_CHORD: f64 = 1.8;

/// The turn (degrees) under which a corner beyond the fourth does not count.
const SOFT_CORNER: f64 = 60.0;

/// A tie-break key that a reflection in a coordinate plane through the origin leaves alone: the absolute coordinates in
/// units of `q`. Mirror twins have the same key; index order tells them apart only when the key does not.
fn gkey(p: V3, q: f64) -> [i64; 3] {
    p.map(|x| (x.abs() / q).round() as i64)
}

/// A length or angle in steps of `q`, so that twins whose values differ by the proxy's noise tie.
fn steps(x: f64, q: f64) -> i64 {
    (x / q).round() as i64
}

pub(super) type Label = (usize, usize, u8, u32);
/// Which side of a cut each triangle is on.
pub(super) type Sides = HashMap<usize, bool>;

/// Cuts patches that are long, large or not four-sided into squarer pieces: a plane through two points on different
/// sides, side middles or where a neighbour's border already ends. `quad` is the quad size, `chunk` the side wanted.
fn chunks(mut v: Vec<V3>, mut triangles: Vec<[u32; 3]>, mut labels: Vec<Label>, mut patch: Vec<u32>, size: f64, quad: f64, chunk: f64, distance: &(dyn Fn(V3) -> Option<f64> + Sync), on_surface: &dyn Fn(V3) -> V3, note: &dyn Fn(&str)) -> (Vec<V3>, Vec<[u32; 3]>, Vec<Label>, Vec<u32>) {
    let mut next = patch.iter().copied().max().map_or(0, |m| m + 1);
    // The neighbours of the triangles as the last round left them: finding them is most of a round's time.
    let mut kept: Option<(Vec<Vec<usize>>, Vec<Vec<usize>>)> = None;
    for round in 0..8 {
        if stop() {
            break;
        }
        let layout = match kept.take() {
            Some((beside, around)) => Layout { v: &v, triangles: &triangles, beside, around, size },
            None => Layout::new(&v, &triangles, &edges_of(&triangles), size),
        };
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        // (patch, a point of the cutting plane, its normal)
        let mut cuts: Vec<(u32, V3, V3)> = Vec::new();
        for (&id, faces) in &members {
            let Some(corners) = layout.corner_points(&patch, faces).filter(|c| (3..=6).contains(&c.len())) else { continue };
            let mut border = layout.loops(&patch, faces).remove(0);
            let start = border.iter().position(|a| *a == corners[0]).unwrap();
            border.rotate_left(start);
            let n = border.len();
            let at = |j: usize| v[border[j % n] as usize];
            let mut along = vec![0.0; n + 1];
            for i in 0..n {
                along[i + 1] = along[i] + len(sub(at(i + 1), at(i)));
            }
            let mut ends: Vec<usize> = (0..n).filter(|&i| corners.contains(&border[i])).collect();
            let sides = ends.len();
            ends.push(n);
            let length: Vec<f64> = (0..sides).map(|s| along[ends[s + 1]] - along[ends[s]]).collect();
            let longest = length.iter().copied().fold(0.0, f64::max);
            let (mut area, mut normal) = (0.0, [0.0; 3]);
            for &i in faces {
                let [a, b, c] = triangles[i].map(|k| v[k as usize]);
                let twice = cross(sub(b, a), sub(c, a));
                area += len(twice) / 2.0;
                normal = add(normal, twice);
            }
            let long = if sides == 4 {
                let (a, b) = ((length[0] + length[2]) / 2.0, (length[1] + length[3]) / 2.0);
                a.max(b) > chunk || (a.max(b) > 2.0 * a.min(b) && a.max(b) > 6.0 * quad)
            } else {
                longest > 0.75 * chunk || area > chunk * chunk
            };
            if !long {
                continue;
            }
            // (index in the border, side, already a junction)
            let mut points = Vec::new();
            for s in 0..sides {
                let middle = (ends[s]..ends[s + 1]).min_by(|&a, &b| {
                    let off = |i: usize| (along[i] - along[ends[s]] - length[s] / 2.0).abs();
                    off(a).total_cmp(&off(b))
                }).unwrap();
                points.push((middle, s, false));
                for i in ends[s] + 1..ends[s + 1] {
                    let node = layout.around[border[i] as usize].iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len() >= 3;
                    if node {
                        points.push((i, s, true));
                    }
                }
                // Only points that leave room for a few quads either side.
                points.retain(|&(i, of, _)| of != s || (along[i] - along[ends[s]]).min(along[ends[s + 1]] - along[i]) > 2.5 * quad);
            }
            let tangent = |i: usize| unit(sub(at(i + 3), at(i + n - 3)));
            let mut best: Option<(f64, V3, V3)> = None;
            for (k, &(i, s, held)) in points.iter().enumerate() {
                for &(j, t, other) in &points[k + 1..] {
                    if s == t {
                        continue;
                    }
                    let chord = sub(at(j), at(i));
                    let d = len(chord);
                    if d < 2.5 * quad {
                        continue;
                    }
                    let one = ends[..sides].iter().filter(|&&c| c > i.min(j) && c < i.max(j)).count();
                    let counts = [one + 2, sides - one + 2];
                    let wrong: usize = counts.iter().map(|&c| c.abs_diff(4)).sum();
                    let share = (along[i] - along[j]).abs() / along[n];
                    let slant = dot(unit(chord), tangent(i)).abs() + dot(unit(chord), tangent(j)).abs();
                    let score = d / area.sqrt() + 0.4 * wrong as f64 + (share - 0.5).abs() + slant - 0.4 * (held as u8 + other as u8) as f64;
                    let across = unit(cross(unit(normal), chord));
                    if len(across) > 0.5 && best.is_none_or(|b| score < b.0) {
                        best = Some((score, at(i), across));
                    }
                }
            }
            if let Some((_, point, across)) = best {
                cuts.push((id, point, across));
            }
        }
        if cuts.is_empty() {
            break;
        }
        // New points where those planes cross the patch's own sides; every triangle on such a side is split.
        let mut split: HashMap<(u32, u32), u32> = HashMap::default();
        for &(id, point, across) in &cuts {
            for &i in &members[&id] {
                for k in 0..3 {
                    let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                    let key = (a.min(b), a.max(b));
                    let (p, q) = (v[key.0 as usize], v[key.1 as usize]);
                    let (x, y) = (dot(sub(p, point), across), dot(sub(q, point), across));
                    // Far from the chord's own part of the plane is the other side of a curved patch.
                    if (x > 0.0) != (y > 0.0) && !split.contains_key(&key) {
                        let t = (x / (x - y)).clamp(0.05, 0.95);
                        let m = add(mul(p, 1.0 - t), mul(q, t));
                        let m = if distance(m).is_some() { on_surface(m) } else { m };
                        v.push(m);
                        split.insert(key, v.len() as u32 - 1);
                    }
                }
            }
        }
        split_triangles(&mut triangles, &mut labels, &mut patch, &split);
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let mut done = 0;
        for &(id, point, across) in &cuts {
            let faces = &members[&id];
            let side: HashMap<usize, bool> = faces.iter().map(|&i| {
                let middle = mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
                (i, dot(sub(middle, point), across) > 0.0)
            }).collect();
            let pieces = layout.components(faces, &side);
            let mut trial = patch.clone();
            for (j, piece) in pieces.iter().enumerate() {
                piece.iter().for_each(|&i| trial[i] = next + j as u32);
            }
            // Only a cut that leaves usable pieces is taken.
            if pieces.len() > 1 && pieces.iter().all(|p| layout.corners(&trial, p).is_some_and(|c| (3..=6).contains(&c))) {
                patch = trial;
                next += pieces.len() as u32;
                done += 1;
            }
        }
        note(&format!("  chunk round {round}: {done} of {} cuts taken", cuts.len()));
        kept = Some((layout.beside, layout.around));
        if done == 0 {
            break;
        }
    }
    (v, triangles, labels, patch)
}

/// Cuts long thin patches across wherever a neighbour's border arrives on one of their sides: that border carries on to
/// the other side, and the strip becomes a row of short pieces.
fn strips(v: &mut Vec<V3>, triangles: &mut Vec<[u32; 3]>, labels: &mut Vec<Label>, patch: &mut Vec<u32>, size: f64, on_surface: &dyn Fn(V3) -> V3, note: &dyn Fn(&str)) {
    let mut next = patch.iter().copied().max().map_or(0, |m| m + 1);
    // Points whose cut did not leave two sound pieces.
    let mut rejected: HashSet<u32> = HashSet::default();
    let (mut done, mut tried) = (0, 0);
    let members_of = |patch: &[u32]| {
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        members
    };
    let centre = |v: &[V3], t: [u32; 3]| mul(t.iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
    // (patch, its corners, the vertex cut from, the chord's middle, its plane's normal, its length): the cuts of the last
    // round, judged on the next round's layout (one layout per round: the triangles change only where cuts split them).
    let mut pending: Vec<(u32, usize, u32, V3, V3, f64)> = Vec::new();
    // One cut per patch and round.
    for round in 0..=40 {
        let edges = edges_of(triangles);
        let layout = Layout::new(v, triangles, &edges, size);
        let mut members = members_of(patch);
        for &(id, corners, from, middle, across, length) in &pending {
            let faces = &members[&id];
            let side: HashMap<usize, bool> = faces.iter().map(|&i| (i, dot(sub(centre(v, triangles[i]), middle), across) > 0.0)).collect();
            // The pieces: triangles joined by a side, unless the two are across the cut from each other.
            let mut seen: HashSet<usize> = HashSet::default();
            let mut pieces: Vec<Vec<usize>> = Vec::new();
            for &first in faces {
                if !seen.insert(first) {
                    continue;
                }
                let mut piece = vec![first];
                let mut k = 0;
                while k < piece.len() {
                    let i = piece[k];
                    for &j in &layout.beside[i] {
                        let cut = side.get(&j) != side.get(&i) && len(sub(centre(v, triangles[i]), middle)) < 0.75 * length + size;
                        if side.contains_key(&j) && !cut && seen.insert(j) {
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
            if pieces.len() == 2 && pieces.iter().all(|p| layout.corners(&trial, p).is_some_and(|c| c <= corners.max(6) && (c >= 3 || corners < 3))) {
                *patch = trial;
                prov::born([next, next + 1], "strips", id);
                next += 2;
                done += 1;
            } else {
                rejected.insert(from);
            }
        }
        if !pending.is_empty() {
            members = members_of(patch);
        }
        if round == 40 || stop() {
            break;
        }
        let mut cuts: Vec<(u32, usize, u32, V3, V3, f64)> = Vec::new();
        for (&id, faces) in &members {
            // The border first: most patches are no strip, and that is cheaper to see than their corners.
            let mut loops = layout.loops(patch, faces);
            if loops.len() != 1 {
                continue;
            }
            let border = loops.remove(0);
            let n = border.len();
            let at = |j: usize| v[border[j] as usize];
            let mut along = vec![0.0; n + 1];
            for i in 0..n {
                along[i + 1] = along[i] + len(sub(at((i + 1) % n), at(i)));
            }
            let total = along[n];
            let area: f64 = faces.iter().map(|&i| {
                let [a, b, c] = triangles[i].map(|k| v[k as usize]);
                len(cross(sub(b, a), sub(c, a))) / 2.0
            }).sum();
            // The mean width of a long strip is twice its area over its border; thin is more than six widths long.
            let width = 2.0 * area / total;
            if total < 12.0 * width {
                continue;
            }
            let Some(corners) = layout.corners(patch, faces) else { continue };
            let node: Vec<bool> = border.iter().map(|&a| layout.around(a).iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len() >= 3).collect();
            // Far enough apart along the border to be on opposite sides, not round an end.
            let apart = |i: usize, j: usize| {
                let d = (along[i] - along[j]).abs();
                d.min(total - d) > 3.0 * width
            };
            // From one junction to another across the strip: a cut that ends on a plain border leaves a new T there.
            let junctions: Vec<usize> = (0..n).filter(|&i| node[i]).collect();
            let best = junctions.iter().flat_map(|&i| junctions.iter().map(move |&j| (i, j)))
                .filter(|&(i, j)| i < j && apart(i, j) && !rejected.contains(&border[i]) && len(sub(at(j), at(i))) <= STRIP_CHORD * width)
                .map(|(i, j)| (len(sub(at(j), at(i))), i, j))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((length, i, j)) = best else { continue };
            let middle = mul(add(at(i), at(j)), 0.5);
            let normal = faces.iter().map(|&f| triangles[f]).filter(|&t| len(sub(centre(v, t), middle)) < length + size).fold([0.0; 3], |s, t| {
                let [a, b, c] = t.map(|k| v[k as usize]);
                add(s, cross(sub(b, a), sub(c, a)))
            });
            let across = unit(cross(unit(normal), sub(at(j), at(i))));
            if len(across) > 0.5 {
                cuts.push((id, corners, border[i], middle, across, length));
            } else {
                rejected.insert(border[i]);
            }
        }
        if cuts.is_empty() {
            break;
        }
        tried += cuts.len();
        let mut split: HashMap<(u32, u32), u32> = HashMap::default();
        for &(id, _, _, middle, across, length) in &cuts {
            for &i in &members[&id] {
                for k in 0..3 {
                    let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                    let key = (a.min(b), a.max(b));
                    let (p, q) = (v[key.0 as usize], v[key.1 as usize]);
                    let (x, y) = (dot(sub(p, middle), across), dot(sub(q, middle), across));
                    // Only by the chord: further on, the same plane crosses the strip somewhere else.
                    if (x > 0.0) != (y > 0.0) && len(sub(mul(add(p, q), 0.5), middle)) < 0.75 * length + size && !split.contains_key(&key) {
                        let t = (x / (x - y)).clamp(0.05, 0.95);
                        v.push(on_surface(add(mul(p, 1.0 - t), mul(q, t))));
                        split.insert(key, v.len() as u32 - 1);
                    }
                }
            }
        }
        split_triangles(triangles, labels, patch, &split);
        pending = cuts;
    }
    note(&format!("  strips: {done} of {tried} cuts across thin patches taken"));
}

/// The borders that run along a sharp bend, as their mesh edges. Across an edge, two proxy triangles each way, the
/// surface turns by 30 degrees or more or it does not; a border from junction to junction is marked as a whole when more
/// than half its length does.
// shortcut: a fixed angle and reach; a node setting when a model needs another.
fn curved_borders(v: &[V3], triangles: &[[u32; 3]], patch: &[u32], size: f64, normal: &(dyn Fn(V3) -> V3 + Sync), on_surface: &(dyn Fn(V3) -> V3 + Sync)) -> Vec<(u32, u32)> {
    let mut border: Vec<(u32, u32)> = edges_of(triangles).into_iter().filter(|(_, f)| f.iter().any(|&i| patch[i] != patch[f[0]])).map(|(e, _)| e).collect();
    border.sort_unstable();
    let mut along: HashMap<u32, Vec<u32>> = HashMap::default();
    for &(a, b) in &border {
        along.entry(a).or_default().push(b);
        along.entry(b).or_default().push(a);
    }
    // A few steps on along the border, which jitters from edge to edge.
    let walk = |mut at: u32, mut from: u32| {
        for _ in 0..3 {
            let next = &along[&at];
            if next.len() != 2 {
                break;
            }
            (at, from) = (if next[0] == from { next[1] } else { next[0] }, at);
        }
        v[at as usize]
    };
    let bent: HashSet<(u32, u32)> = border.par_iter().copied().filter(|&(a, b)| {
        let middle = mul(add(v[a as usize], v[b as usize]), 0.5);
        let across = unit(cross(normal(middle), sub(walk(b, a), walk(a, b))));
        let side = |s: f64| normal(on_surface(add(middle, mul(across, s * 2.0 * size))));
        dot(side(1.0), side(-1.0)) < 30f64.to_radians().cos()
    }).collect::<Vec<_>>().into_iter().collect();
    // One vote per border: walked from each junction first, then what is left are closed loops.
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    let mut seen: HashSet<(u32, u32)> = HashSet::default();
    let mut marked = Vec::new();
    let junctions = border.iter().flat_map(|&(a, b)| [(a, b), (b, a)]).filter(|(a, _)| along[a].len() != 2);
    for (start, next) in junctions.chain(border.iter().copied()) {
        let (mut from, mut at) = (start, next);
        let mut run = Vec::new();
        while seen.insert(key(from, at)) {
            run.push(key(from, at));
            let on = &along[&at];
            if on.len() != 2 {
                break;
            }
            (from, at) = (at, if on[0] == from { on[1] } else { on[0] });
        }
        let length = |e: &(u32, u32)| len(sub(v[e.0 as usize], v[e.1 as usize]));
        if 2.0 * run.iter().filter(|e| bent.contains(e)).map(length).sum::<f64>() > run.iter().map(length).sum::<f64>() {
            marked.extend(run);
        }
    }
    marked.sort_unstable();
    marked
}

/// A patch with two corners or fewer joins the neighbour across a flat border (one not in `sharp`), the longest one,
/// where that leaves the neighbour its shape: in one piece, with no hole more or fewer and no new point where it touches
/// itself. A patch with no corners at all is a whole part of a shape (a blend fin), not a seam: it joins only a
/// neighbour on its own face, unless it is a speck. Returns how many joined, and how many such patches are left.
fn dissolve(v: &[V3], triangles: &[[u32; 3]], labels: &[Label], patch: &mut [u32], size: f64, sharp: &[(u32, u32)]) -> (usize, usize) {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let sharp: HashSet<(u32, u32)> = sharp.iter().copied().collect();
    let mut joined = 0;
    loop {
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let mut flat: HashMap<u32, BTreeMap<u32, f64>> = HashMap::default();
        for (&(a, b), faces) in &edges {
            if let [i, j] = faces[..] {
                if patch[i] != patch[j] && !sharp.contains(&(a, b)) {
                    let length = len(sub(v[a as usize], v[b as usize]));
                    *flat.entry(patch[i]).or_default().entry(patch[j]).or_default() += length;
                    *flat.entry(patch[j]).or_default().entry(patch[i]).or_default() += length;
                }
            }
        }
        // The one neighbour of a patch that lies inside another (an island), when no border of it is a sharp bend.
        let mut around: HashMap<u32, BTreeSet<u32>> = HashMap::default();
        let mut bends: HashSet<u32> = HashSet::default();
        for (&(a, b), faces) in &edges {
            if let [i, j] = faces[..] {
                if patch[i] != patch[j] {
                    around.entry(patch[i]).or_default().insert(patch[j]);
                    around.entry(patch[j]).or_default().insert(patch[i]);
                    if sharp.contains(&(a, b)) {
                        bends.extend([patch[i], patch[j]]);
                    }
                }
            }
        }
        // A patch takes part in one join a round, as its corners change with it.
        let mut touched: HashSet<u32> = HashSet::default();
        let (mut round, mut left) = (0, 0);
        let mut order: Vec<(&u32, &Vec<usize>)> = members.iter().collect();
        // Patch ids are union-find roots: twins on either side of a plane get unrelated ids, and the round order decides
        // which of them is joined first. Go by position instead.
        let key = |faces: &Vec<usize>| gkey(mul(faces.iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / faces.len() as f64), size);
        order.sort_by_cached_key(|e| (key(e.1), *e.0));
        // Counted by its turns, or by junctions at any angle: a border may leave another without turning.
        let few = |patch: &[u32], faces: &[usize]| {
            let few = |c: Option<Vec<u32>>| c.is_some_and(|c| c.len() <= 2);
            few(layout.corner_points(patch, faces)) || few(layout.junction_points(patch, faces))
        };
        // Counted for every patch at once, with the patches that share a point with it: the count only changes once one
        // of those has joined, and then it is counted again.
        let counted: Vec<(bool, BTreeSet<u32>)> = {
            let patch: &[u32] = patch;
            order.par_iter().map(|(_, faces)| {
                let near = faces.iter().flat_map(|&i| triangles[i]).flat_map(|a| layout.around(a).iter().map(|&j| patch[j])).collect();
                (few(patch, faces), near)
            }).collect()
        };
        for ((&id, faces), (few_then, near)) in order.into_iter().zip(counted) {
            if stop() {
                return (joined, 0);
            }
            let few_now = if near.iter().any(|p| touched.contains(p)) { few(patch, faces) } else { few_then };
            if !few_now {
                continue;
            }
            left += 1;
            if touched.contains(&id) {
                continue;
            }
            let mut across: Vec<(f64, u32)> = flat.get(&id).into_iter().flatten().filter(|(n, _)| !touched.contains(n)).map(|(&n, &l)| (l, n)).collect();
            across.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            let whole = layout.corner_points(patch, faces).is_some_and(|c| c.is_empty());
            // The face (layer, shape, face) all of a patch lies on, if one.
            let face_of = |faces: &[usize]| {
                let f = |i: usize| (labels[i].0, labels[i].1, labels[i].2);
                faces.iter().all(|&i| f(i) == f(faces[0])).then(|| f(faces[0]))
            };
            let area: f64 = faces.iter().map(|&i| {
                let [a, b, c] = triangles[i].map(|k| v[k as usize]);
                len(cross(sub(b, a), sub(c, a))) / 2.0
            }).sum();
            let speck = area < 30.0 * size * size;
            for (_, n) in across {
                if whole && !speck && (face_of(faces).is_none() || face_of(faces) != face_of(&members[&n])) {
                    continue;
                }
                // Neither patch has changed this round (`touched`), so their members are still theirs.
                let before = topology_of(triangles, &members[&n]);
                let after = topology_of(triangles, &[&members[&n][..], &faces[..]].concat());
                // An island fills the hole it sits in, so the neighbour's Euler number grows by one.
                let island = around.get(&id).is_some_and(|a| a.len() == 1) && !bends.contains(&id);
                if after.0 == 1 && (after.1 == before.1 || (island && after.1 == before.1 + 1)) && after.2 <= before.2 {
                    faces.iter().for_each(|&i| patch[i] = n);
                    touched.extend([id, n]);
                    round += 1;
                    break;
                }
            }
        }
        joined += round;
        if round == 0 {
            return (joined, left);
        }
    }
}

/// A patch narrower than `wide` (a band along a rounded edge, or a speck where two distances tie) joins the wider
/// neighbour it shares most border with; the borders stay on cuts already made. No `sharp` edge is ever dissolved.
/// With `size` (a typical triangle side) a join is only made when it leaves a disk of three to six corners: folding is not
/// allowed to make a patch the filler cannot take, and a thin patch that has no such neighbour stays. A thin patch that
/// is not itself a disk of three to six corners joins a neighbour that leaves a disk of any corner count.
/// With `labels` and `strict`, a thin patch only joins a neighbour on the same face and stretch tile of the same shape: it
/// drops an axis cut that runs next to another border, never a face, cap or tile border. A speck (narrower than one and
/// a half triangle sides) joins any neighbour. With `labels` and not `strict`, any neighbour will do (the one it shares
/// most border with), one on the same face of the same shape winning a tie.
/// With `facing`, a thin patch only joins a neighbour whose mean normal is within that dot of its own.
/// Returns how many were folded and how many narrow ones are left.
fn fold(v: &[V3], triangles: &[[u32; 3]], labels: Option<&[Label]>, strict: bool, patch: &mut [u32], wide: f64, sharp: &[(u32, u32)], size: Option<f64>, facing: Option<f64>) -> (usize, usize) {
    let edges = edges_of(triangles);
    let layout = size.map(|size| Layout::new(v, triangles, &edges, size));
    let usable = |layout: &Layout, patch: &[u32], faces: &[usize]| layout.corner_points(patch, faces).is_some_and(|c| (3..=6).contains(&c.len()));
    let mut folded = 0;
    // Thin patches that no neighbour could take without breaking a disk of three to six corners.
    let mut stays: BTreeSet<u32> = BTreeSet::new();
    loop {
        if stop() {
            return (folded, 0);
        }
        // Per patch: area, and the length of border shared with each neighbour.
        let mut area: HashMap<u32, f64> = HashMap::default();
        let mut normal: HashMap<u32, V3> = HashMap::default();
        let mut shared: HashMap<u32, BTreeMap<u32, f64>> = HashMap::default();
        for (i, t) in triangles.iter().enumerate() {
            let [a, b, c] = t.map(|k| v[k as usize]);
            let n = cross(sub(b, a), sub(c, a));
            *area.entry(patch[i]).or_default() += len(n) / 2.0;
            let m = normal.entry(patch[i]).or_insert([0.0; 3]);
            *m = add(*m, n);
        }
        for (&(a, b), faces) in &edges {
            if let [i, j] = faces[..] {
                if patch[i] != patch[j] {
                    let length = len(sub(v[a as usize], v[b as usize]));
                    *shared.entry(patch[i]).or_default().entry(patch[j]).or_default() += length;
                    *shared.entry(patch[j]).or_default().entry(patch[i]).or_default() += length;
                }
            }
        }
        let held: HashSet<(u32, u32)> = sharp.iter().flat_map(|e| {
            let faces = edges.get(e).map_or(&[][..], |f| &f[..]);
            faces.iter().flat_map(|&i| faces.iter().map(move |&j| (i, j)))
        }).map(|(i, j)| (patch[i], patch[j])).filter(|(a, b)| a != b).collect();
        // The mean width of a long strip is twice its area over its border.
        let thin: BTreeSet<u32> = shared.iter().filter(|(p, n)| 2.0 * area[p] / n.values().sum::<f64>() < wide).map(|(&p, _)| p).collect();
        let mut members: HashMap<u32, Vec<usize>> = HashMap::default();
        if layout.is_some() {
            patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        }
        // Two patches with a sharp border between them must not end up in the same neighbour either.
        let mut joined: HashMap<u32, Vec<u32>> = HashMap::default();
        let mut into: HashMap<u32, u32> = HashMap::default();
        let todo: Vec<u32> = thin.iter().copied().filter(|p| !stays.contains(p)).collect();
        // Per patch: the (layer, shape, face, tile) all of it lies on, None where it spans several.
        let mut place: HashMap<u32, Option<(usize, usize, u8, u32)>> = HashMap::default();
        if let Some(labels) = labels {
            for (i, l) in labels.iter().enumerate() {
                let key = (l.0, l.1, l.2, l.3 >> 3);
                place.entry(patch[i]).and_modify(|k| if *k != Some(key) { *k = None }).or_insert(Some(key));
            }
        }
        let speck = |p: u32| size.is_some_and(|size| 2.0 * area[&p] / shared[&p].values().sum::<f64>() < 1.5 * size);
        let same_place = |p: u32, n: u32| labels.is_none() || !strict || speck(p) || place.get(&p).copied().flatten().is_some_and(|k| place.get(&n).copied().flatten() == Some(k));
        // Per patch: the (layer, shape, face) most of it lies on, for ranking neighbours when not `strict`.
        let mut most: HashMap<u32, (usize, usize, u8)> = HashMap::default();
        if let (Some(labels), false) = (labels, strict) {
            let mut count: HashMap<u32, BTreeMap<(usize, usize, u8), usize>> = HashMap::default();
            for (i, l) in labels.iter().enumerate() {
                *count.entry(patch[i]).or_default().entry((l.0, l.1, l.2)).or_default() += 1;
            }
            most = count.into_iter().map(|(p, c)| (p, c.into_iter().max_by_key(|e| (e.1, std::cmp::Reverse(e.0))).unwrap().0)).collect();
        }
        let rank = |p: u32, n: u32| match (most.get(&p), most.get(&n)) {
            (Some(a), Some(b)) if a == b => 0,
            (Some(a), Some(b)) if (a.0, a.1) == (b.0, b.1) => 1,
            (Some(_), Some(_)) => 2,
            _ => 0,
        };
        for p in todo {
            let free = |n: u32, joined: &HashMap<u32, Vec<u32>>| !held.contains(&(p, n)) && joined.get(&n).is_none_or(|with| with.iter().all(|&q| !held.contains(&(p, q))));
            let mut candidates: Vec<(f64, u32)> = shared[&p].iter().filter(|(n, _)| !thin.contains(n) && free(**n, &joined) && same_place(p, **n) && facing.is_none_or(|f| dot(unit(normal[&p]), unit(normal[n])) >= f)).map(|(&n, &l)| (l, n)).collect();
            if super::knob("GEODE_FOLD_RANK", 0.0) > 0.5 {
                candidates.sort_by(|a, b| rank(p, a.1).cmp(&rank(p, b.1)).then(b.0.total_cmp(&a.0)).then(a.1.cmp(&b.1)));
            } else {
                candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(rank(p, a.1).cmp(&rank(p, b.1))).then(a.1.cmp(&b.1)));
            }
            let best = match &layout {
                None => candidates.first().map(|c| c.1),
                Some(layout) => {
                    let mine = members[&p].clone();
                    let itself = usable(layout, patch, &mine);
                    let mut found = None;
                    for pass in 0..2 {
                        if pass == 1 && itself {
                            break;
                        }
                        for &(_, n) in &candidates {
                            let both: Vec<usize> = members[&n].iter().chain(&mine).copied().collect();
                            mine.iter().for_each(|&i| patch[i] = n);
                            let fine = if pass == 0 { usable(layout, patch, &both) } else { layout.corner_points(patch, &both).is_some() };
                            mine.iter().for_each(|&i| patch[i] = p);
                            if fine {
                                found = Some(n);
                                break;
                            }
                        }
                        if found.is_some() {
                            break;
                        }
                    }
                    found
                }
            };
            if std::env::var_os("GEODE_FOLD_DEBUG").is_some() {
                let faces = members.get(&p).cloned().unwrap_or_default();
                let middle = mul(faces.iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / faces.len().max(1) as f64);
                let own = most.get(&p);
                let all: Vec<(u32, bool, bool, usize, f64, Option<(usize, usize, u8)>)> = shared[&p].iter().map(|(&n, &l)| (n, thin.contains(&n), held.contains(&(p, n)), rank(p, n), l, most.get(&n).copied())).collect();
                eprintln!("FOLD p={p} width={:.4} wide={wide:.4} at={middle:.3?} best={best:?} own={own:?} neighbours(id,thin,held,rank,shared,place)={all:.3?}", 2.0 * area[&p] / shared[&p].values().sum::<f64>());
            }
            if let Some(n) = best {
                joined.entry(n).or_default().push(p);
                into.insert(p, n);
                if layout.is_some() {
                    // The patch is applied at once, so that the next join into the same neighbour sees it.
                    let mine = members.remove(&p).unwrap_or_default();
                    mine.iter().for_each(|&i| patch[i] = n);
                    members.entry(n).or_default().extend(mine);
                }
            } else if layout.is_some() {
                stays.insert(p);
            }
        }
        if into.is_empty() {
            return (folded, thin.len());
        }
        folded += into.len();
        if layout.is_none() {
            patch.iter_mut().for_each(|p| *p = into.get(p).copied().unwrap_or(*p));
        }
    }
}

/// A patch that is a disk of two corners or fewer joins the neighbour it shares most border with, a flat border before a
/// sharp one, where that leaves a disk of three to six corners; failing that a disk of more corners (the cutting that
/// follows takes it from there). Runs after folding, which can leave such patches. Returns how many joined and how many
/// of these patches are left.
fn absorb(v: &[V3], triangles: &[[u32; 3]], patch: &mut [u32], size: f64, sharp: &[(u32, u32)]) -> (usize, usize) {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let sharp: HashSet<(u32, u32)> = sharp.iter().copied().collect();
    let mut joined = 0;
    loop {
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        // Per patch and neighbour: the flat and the sharp length of border between them.
        let mut shared: HashMap<u32, BTreeMap<u32, (f64, f64)>> = HashMap::default();
        for (&(a, b), faces) in &edges {
            if let [i, j] = faces[..] {
                if patch[i] != patch[j] {
                    let length = len(sub(v[a as usize], v[b as usize]));
                    let is_sharp = sharp.contains(&(a, b));
                    for (x, y) in [(patch[i], patch[j]), (patch[j], patch[i])] {
                        let entry = shared.entry(x).or_default().entry(y).or_default();
                        if is_sharp { entry.1 += length } else { entry.0 += length }
                    }
                }
            }
        }
        let mut touched: HashSet<u32> = HashSet::default();
        let (mut round, mut left) = (0, 0);
        for (&id, faces) in &members {
            if stop() {
                return (joined, 0);
            }
            if !layout.corner_points(patch, faces).is_some_and(|c| c.len() <= 2) {
                continue;
            }
            left += 1;
            if touched.contains(&id) {
                continue;
            }
            let mut across: Vec<(bool, f64, u32)> = shared.get(&id).into_iter().flatten().filter(|(n, _)| !touched.contains(n)).map(|(&n, &(flat, hard))| (flat == 0.0, -(flat + hard), n)).collect();
            across.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
            let mut chosen = None;
            for pass in 0..2 {
                for &(_, _, n) in &across {
                    let both: Vec<usize> = members[&n].iter().chain(faces).copied().collect();
                    faces.iter().for_each(|&i| patch[i] = n);
                    let corners = layout.corner_points(patch, &both).map(|c| c.len());
                    faces.iter().for_each(|&i| patch[i] = id);
                    if corners.is_some_and(|c| if pass == 0 { (3..=6).contains(&c) } else { c >= 3 }) {
                        chosen = Some(n);
                        break;
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }
            if let Some(n) = chosen {
                faces.iter().for_each(|&i| patch[i] = n);
                touched.extend([id, n]);
                round += 1;
            }
        }
        joined += round;
        if round == 0 {
            return (joined, left);
        }
    }
}

/// What a patch looks like to the filler: its corners (in order round the border), the length of each side, and the angle
/// at each corner (between the borders a few triangles away, 0 to 180 degrees).
struct Outline {
    corners: Vec<u32>,
    lengths: Vec<f64>,
    angles: Vec<f64>,
}

impl Outline {
    fn of(layout: &Layout, v: &[V3], patch: &[u32], faces: &[usize], size: f64) -> Option<Outline> {
        let corners = layout.corner_points(patch, faces).filter(|c| !c.is_empty())?;
        let border = layout.loops(patch, faces).remove(0);
        let n = border.len();
        let at: Vec<usize> = (0..n).filter(|&i| corners.contains(&border[i])).collect();
        let lengths = (0..at.len()).map(|k| (at[k]..at[k] + (at[(k + 1) % at.len()] + n - at[k]) % n).map(|j| len(sub(v[border[j % n] as usize], v[border[(j + 1) % n] as usize]))).sum()).collect();
        let angles = at.iter().map(|&i| {
            let c = v[border[i] as usize];
            let reach = |step: usize| (1..n).map(|j| v[border[(i + j * step) % n] as usize]).find(|&p| len(sub(p, c)) > 4.0 * size).unwrap_or(c);
            dot(unit(sub(reach(1), c)), unit(sub(reach(n - 1), c))).clamp(-1.0, 1.0).acos().to_degrees()
        }).collect();
        Some(Outline { corners: at.iter().map(|&i| border[i]).collect(), lengths, angles })
    }

    /// The share of quads that come out bad when a patch of this outline is filled. Measured on TopoChallenge at edges
    /// 0.03, 0.05 and 0.1: a corner under 30 degrees (under 40 for three sides) is most of it.
    // shortcut: a table read off one model's numbers.
    fn expected_bad(&self) -> f64 {
        let (least, most) = (self.angles.iter().copied().fold(180.0, f64::min), self.angles.iter().copied().fold(0.0, f64::max));
        match self.corners.len() {
            3 if least < 20.0 => 0.47,
            3 if least < 40.0 => 0.33,
            3 if least < 60.0 => 0.11,
            3 => 0.06,
            4 if least < 30.0 || most > 150.0 => 0.34,
            4 if least < 45.0 || most > 135.0 => 0.12,
            4 => {
                let mismatch = (0..2).map(|k| self.lengths[k].max(self.lengths[k + 2]) / self.lengths[k].min(self.lengths[k + 2]).max(1e-9)).fold(1.0, f64::max);
                if mismatch < 1.6 { 0.04 } else if mismatch < 2.5 { 0.10 } else { 0.20 }
            }
            _ => 0.25,
        }
    }
}

/// What `trace_arcs` finds: the arcs (runs of points between places where three patches meet), each patch's sides as arcs,
/// the patches' ids, whether each is flat enough for the searched filler, and the bends of the ones of five sides or more.
struct Traced {
    arcs: Vec<Vec<u32>>,
    shapes: Vec<fill::Patch>,
    ids: Vec<u32>,
    whole: Vec<bool>,
    bends: Vec<f64>,
}

fn members_of(patch: &[u32]) -> BTreeMap<u32, Vec<usize>> {
    let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
    members
}

fn trace_arcs(v: &[V3], triangles: &[[u32; 3]], layout: &Layout, patch: &[u32], members: &BTreeMap<u32, Vec<usize>>, corners_of: &HashMap<u32, Vec<u32>>, tile_fill: bool) -> Traced {
    let node = |a: u32| layout.around[a as usize].iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len() >= 3;
    let (mut arcs, mut arc_of, mut shapes, mut ids) = (Vec::<Vec<u32>>::new(), HashMap::default(), Vec::new(), Vec::new());
    // With the switch: which patches of five corners or more the searched filler takes whole, and how bent they are.
    let (mut whole, mut bends) = (Vec::new(), Vec::new());
    for (&id, faces) in members {
        // Any disk with a corner can be filled; three to six is what comes out well.
        let Some(corners) = corners_of.get(&id).cloned().or_else(|| layout.corner_points(patch, faces).filter(|c| !c.is_empty())) else { continue };
        let mut border = layout.loops(patch, faces).remove(0);
        let start = border.iter().position(|a| corners.contains(a)).unwrap();
        border.rotate_left(start);
        border.push(border[0]);
        let mut sides: fill::Patch = Vec::new();
        let mut from = 0;
        for k in 1..border.len() {
            if k + 1 < border.len() && !node(border[k]) {
                continue;
            }
            let run = border[from..=k].to_vec();
            let reversed: Vec<u32> = run.iter().rev().copied().collect();
            let back = reversed < run;
            let key = if back { reversed } else { run };
            let arc = *arc_of.entry(key.clone()).or_insert_with(|| {
                arcs.push(key);
                arcs.len() - 1
            });
            if corners.contains(&border[from]) {
                sides.push(Vec::new());
            }
            sides.last_mut().unwrap().push((arc, back));
            from = k;
        }
        let bend = (tile_fill && sides.len() >= 3).then(|| patch_bend(v, triangles, faces));
        whole.push(bend.is_some_and(|b| b <= FLAT_ANGLE));
        bends.extend(bend.filter(|_| sides.len() >= 5));
        shapes.push(sides);
        ids.push(id);
    }
    Traced { arcs, shapes, ids, whole, bends }
}

/// A patch the filler is expected to do badly with joins the neighbour across a border that is not on a sharp bend (an
/// arbitrary seam, not a feature) when the two together are a disk with three or four corners and fewer bad quads are
/// expected than from the two apart. `corners_of` is updated for the joined patches. Returns how many joined.
#[allow(clippy::too_many_arguments)]
fn join_poor(v: &[V3], triangles: &[[u32; 3]], patch: &mut [u32], size: f64, target: f64, curved: &[(u32, u32)], corners_of: &mut HashMap<u32, Vec<u32>>) -> usize {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let curved: HashSet<(u32, u32)> = curved.iter().map(|&(a, b)| (a.min(b), a.max(b))).collect();
    let quads = |faces: &[usize]| faces.iter().map(|&i| {
        let [a, b, c] = triangles[i].map(|k| v[k as usize]);
        len(cross(sub(b, a), sub(c, a))) / 2.0
    }).sum::<f64>() / (target * target);
    let mut joined = 0;
    loop {
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let mut flat: HashMap<u32, BTreeMap<u32, f64>> = HashMap::default();
        for (&(a, b), faces) in &edges {
            if let [i, j] = faces[..] {
                if patch[i] != patch[j] && !curved.contains(&(a, b)) {
                    let length = len(sub(v[a as usize], v[b as usize]));
                    *flat.entry(patch[i]).or_default().entry(patch[j]).or_default() += length;
                    *flat.entry(patch[j]).or_default().entry(patch[i]).or_default() += length;
                }
            }
        }
        let mut touched: HashSet<u32> = HashSet::default();
        let mut round = 0;
        for (&id, faces) in &members {
            if touched.contains(&id) {
                continue;
            }
            let Some(outline) = Outline::of(&layout, v, patch, faces, size).filter(|o| o.expected_bad() >= POOR) else { continue };
            let expected = quads(faces) * outline.expected_bad();
            let mut best: Option<(f64, u32, Vec<u32>)> = None;
            for n in flat.get(&id).into_iter().flat_map(|f| f.keys().copied()).filter(|n| !touched.contains(n)) {
                let both: Vec<usize> = faces.iter().chain(&members[&n]).copied().collect();
                let mut trial = patch.to_vec();
                faces.iter().for_each(|&i| trial[i] = n);
                let Some(whole) = Outline::of(&layout, v, &trial, &both, size).filter(|o| (3..=4).contains(&o.corners.len())) else { continue };
                let before = expected + quads(&members[&n]) * Outline::of(&layout, v, patch, &members[&n], size).map_or(0.25, |o| o.expected_bad());
                let gain = before - quads(&both) * whole.expected_bad();
                if gain < GAIN * quads(&both) || best.as_ref().is_some_and(|b| b.0 >= gain) {
                    continue;
                }
                // A neighbour's corner on the joined border would stop being a point where three patches meet.
                let inside: HashSet<usize> = both.iter().copied().collect();
                let lost = corners_of.iter().filter(|(p, _)| **p != id && **p != n).flat_map(|(_, c)| c).any(|&a| {
                    layout.around(a).iter().any(|i| inside.contains(i)) && layout.around(a).iter().map(|&i| trial[i]).collect::<BTreeSet<_>>().len() < 3
                });
                if !lost {
                    best = Some((gain, n, whole.corners));
                }
            }
            if let Some((_, n, corners)) = best {
                faces.iter().for_each(|&i| patch[i] = n);
                corners_of.remove(&id);
                corners_of.insert(n, corners);
                touched.extend([id, n]);
                round += 1;
            }
        }
        joined += round;
        if round == 0 {
            return joined;
        }
    }
}

/// A patch with at least this share of bad quads expected is looked at for joining.
const POOR: f64 = 0.15;
/// The fewest bad quads per quad that a join has to save.
const GAIN: f64 = 0.03;

/// Cuts five and six cornered patches into four cornered ones, each once;
/// three corners are left to the quad builder.
/// Five: from a corner to the middle of the side across from it, whichever such cut is shortest. Six: from one corner to
/// the opposite one, from an inward corner where there is one, else along the shortest way.
/// Returns the corners of every patch with 3 to 6 of them as they now are, in order round it, and how many patches were
/// cut and how many could not be. `sharp` edges that are split stay marked.
#[allow(clippy::too_many_arguments)]
fn four_corners(v: &mut Vec<V3>, triangles: &mut Vec<[u32; 3]>, labels: &mut Vec<Label>, patch: &mut Vec<u32>, sharp: &mut Vec<(u32, u32)>, size: f64, mut whole: Option<&mut usize>, normal: &dyn Fn(V3) -> V3, on_surface: &dyn Fn(V3) -> V3, owner: &dyn Fn(Label, V3) -> Option<V3>) -> (HashMap<u32, Vec<u32>>, usize, usize) {
    let members = |patch: &[u32]| {
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        members
    };
    let mut corners_of: HashMap<u32, Vec<u32>> = HashMap::default();
    // (patch, the point that becomes a corner besides its own, the cut from point to point)
    // The last says that the cut leaves a patch of five corners, which is cut once more.
    let mut plans: Vec<CutPlan> = Vec::new();
    let mut kinds: HashMap<u32, &'static str> = HashMap::default();
    // The bend points that `bend_cut` starts from: a corner of the piece they turn in only.
    let mut bends: HashSet<u32> = HashSet::default();
    let mut failed = 0;
    // All cuts are chosen on the uncut layout, so that two patches choose the same middle for a side they share.
    {
        let edges = edges_of(triangles);
        let layout = Layout::new(v, triangles, &edges, size);
        let members = members(patch);
        // The corners and border of every patch, found side by side: nothing below changes `patch`.
        let shapes: Vec<Option<(Vec<u32>, Vec<u32>)>> = {
            let patch: &[u32] = patch;
            members.par_iter().map(|(_, faces)| layout.corner_points(patch, faces).map(|found| (found, layout.loops(patch, faces).remove(0)))).collect()
        };
        for ((&id, faces), shape) in members.iter().zip(shapes) {
            // A patch with more than six junctions goes by its sharp corners alone.
            let Some((found, border)) = shape.filter(|(c, _)| c.len() >= 3) else { continue };
            let (n, k) = (border.len(), found.len());
            let at: Vec<usize> = (0..n).filter(|&i| found.contains(&border[i])).collect();
            let corners: Vec<u32> = at.iter().map(|&i| border[i]).collect();
            corners_of.insert(id, corners.clone());
            if std::env::var("GEODE_PROV").is_ok_and(|s| s.contains("turns")) {
                let junctions = layout.junction_points(patch, faces).unwrap_or_default();
                prov::cut_report(v, id, &border, &corners, &junctions, size, &|a| layout.around(a).iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len(), &|l| eprintln!("{l}"));
            }
            if k < 5 {
                continue;
            }
            prov::cut_report(v, id, &border, &corners, &[], size, &|a| layout.around(a).iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len(), &|l| eprintln!("{l}"));
            // With `whole` (the switch of the searched filler) a flat patch stays whole; a curved one is cut and counted.
            if let Some(curved) = whole.as_deref_mut() {
                if flat_patch(v, triangles, faces) {
                    continue;
                }
                *curved += 1;
            }
            // Side `i` runs from corner `i` to the next.
            let sides: Vec<Vec<u32>> = (0..k).map(|i| (0..=(at[(i + 1) % k] + n - at[i]) % n).map(|j| border[(at[i] + j) % n]).collect()).collect();
            let step = |a: u32, b: u32| len(sub(v[a as usize], v[b as usize]));
            let length: Vec<f64> = sides.iter().map(|s| s.windows(2).map(|w| step(w[0], w[1])).sum()).collect();
            // The point halfway along a side, or a point near there where other patches already meet.
            let middle = |i: usize| {
                let side = &sides[i];
                let mut gone = 0.0;
                let inner: Vec<(f64, u32)> = (1..side.len().saturating_sub(1)).map(|j| {
                    gone += step(side[j - 1], side[j]);
                    ((gone - length[i] / 2.0).abs(), side[j])
                }).collect();
                let junction = |a: u32| layout.around(a).iter().map(|&j| patch[j]).collect::<BTreeSet<_>>().len() >= 3;
                let nearest = |list: &mut dyn Iterator<Item = &(f64, u32)>| list.min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))).map(|x| x.1);
                nearest(&mut inner.iter().filter(|x| x.0 < 4.0 * size && junction(x.1))).or_else(|| nearest(&mut inner.iter()))
            };
            // A corner where the outline turns away from the patch.
            let inward = |i: usize| {
                let c = v[corners[i] as usize];
                let reach = |side: &mut dyn Iterator<Item = &u32>| side.map(|&a| v[a as usize]).find(|&p| len(sub(p, c)) > 3.0 * size);
                let (Some(before), Some(after)) = (reach(&mut sides[(i + k - 1) % k].iter().rev()), reach(&mut sides[i].iter())) else { return false };
                dot(cross(unit(sub(c, before)), unit(sub(after, c))), normal(c)) < -0.5
            };
            let at_corner = |i: usize| gkey(v[corners[i] as usize], size);
            let reflex = (0..k).filter(|&i| inward(i)).min_by_key(|&i| (at_corner(i), i));
            // The frame of the shape most of the patch lies on, for cuts along its own lines.
            let mine = majority_label(labels, faces);
            let local = |p: V3| owner(mine, p);
            let iso = iso_on();
            // A side that bends inwards where no corner is (a rounded inward corner) is cut from the bend first.
            if !stage_off("bend") {
                if let Some((p, q, on_corner)) = bend_cut(v, triangles, faces, &border, &sides, &corners, size, normal, on_surface) {
                    kinds.insert(id, "cut-bend");
                    bends.insert(p);
                    plans.push((id, (!on_corner).then_some(q), (p, q), false));
                    continue;
                }
            }
            if k == 5 && let Some((i, m)) = iso.then(|| iso_best(v, triangles, faces, &sides, &(0..5).map(|i| (i, (i + 2) % 5)).collect::<Vec<_>>(), size, &local, normal)).flatten() {
                kinds.insert(id, "cut-iso");
                plans.push((id, Some(m), (corners[i], m), false));
            } else if k == 5 {
                // Each corner could be cut to the middle of the side across from it; the shortest of those cuts is taken.
                let cuts: Vec<(f64, usize, u32)> = (0..5).filter_map(|i| middle((i + 2) % 5).map(|m| (step(corners[i], m), i, m))).collect();
                let i = (0..5).min_by(|&a, &b| {
                    let cost = |i: usize| cuts.iter().find(|c| c.1 == i).map_or(f64::MAX, |c| c.0);
                    // Costs within a fifth of a side tie (twins differ by the proxy's noise); then the corner's position.
                    steps(cost(a), 0.2 * size).cmp(&steps(cost(b), 0.2 * size)).then(at_corner(a).cmp(&at_corner(b))).then(a.cmp(&b))
                }).unwrap();
                let plan = middle((i + 2) % 5).filter(|&m| stage_off("aimed") || !obstructed(v, triangles, faces, corners[i], m, size, normal, on_surface));
                match plan {
                    Some(m) => {
                        kinds.insert(id, "cut5");
                        plans.push((id, Some(m), (corners[i], m), false))
                    }
                    None if stage_off("aimed") => failed += 1,
                    None => match aimed_best(v, triangles, faces, &sides, &(0..5).map(|i| (i, (i + 2) % 5)).collect::<Vec<_>>(), size, normal, on_surface) {
                        Some((i, m)) => {
                            kinds.insert(id, "cut5-aimed");
                            plans.push((id, Some(m), (corners[i], m), false))
                        }
                        None => failed += 1,
                    },
                }
            } else if k == 6 && let Some((i, m)) = iso.then(|| iso_best(v, triangles, faces, &sides, &(0..6).flat_map(|i| [(i, (i + 2) % 6), (i, (i + 3) % 6)]).collect::<Vec<_>>(), size, &local, normal)).flatten() {
                // Along the owner's lines to a side: four corners and five, the five cut again.
                kinds.insert(id, "cut-iso");
                plans.push((id, Some(m), (corners[i], m), true));
            } else if k == 6 {
                let i = reflex.unwrap_or_else(|| (0..3).min_by(|&a, &b| steps(step(corners[a], corners[a + 3]), 0.2 * size).cmp(&steps(step(corners[b], corners[b + 3]), 0.2 * size)).then(at_corner(a).cmp(&at_corner(b)))).unwrap());
                if stage_off("aimed") || !obstructed(v, triangles, faces, corners[i], corners[(i + 3) % 6], size, normal, on_surface) {
                    kinds.insert(id, "cut6");
                    plans.push((id, None, (corners[i], corners[(i + 3) % 6]), false));
                } else {
                    // No diagonal that runs through the patch: one cut to a side leaves four corners and five, which is cut again.
                    let ways: Vec<(usize, usize)> = (0..6).flat_map(|i| [(i, (i + 2) % 6), (i, (i + 3) % 6)]).collect();
                    match aimed_best(v, triangles, faces, &sides, &ways, size, normal, on_surface) {
                        Some((i, m)) => {
                            kinds.insert(id, "cut6-aimed");
                            plans.push((id, Some(m), (corners[i], m), true))
                        }
                        None => {
                            kinds.insert(id, "cut6");
                            plans.push((id, None, (corners[i], corners[(i + 3) % 6]), false))
                        }
                    }
                }
            }
        }
    }
    let mut next = patch.iter().copied().max().map_or(0, |m| m + 1);
    let mut cut_done = 0;
    // The mesh paths the cuts took, to be evened out.
    let mut paths: Vec<Vec<u32>> = Vec::new();
    for round in 0..2 {
        // Nothing to cut: the layout stays as it is (most calls after the first).
        if plans.is_empty() {
            break;
        }
        let mut leftover: Vec<u32> = Vec::new();
        // Split the triangles along the plane of each cut, so that there are mesh edges to follow.
        let mut planes: HashMap<u32, (V3, V3)> = HashMap::default();
        {
            let all = members(patch);
            let mut split: HashMap<(u32, u32), u32> = HashMap::default();
            for &(id, _, (a, b), _) in &plans {
                let (from, across) = cut_plane(v, a, b, normal, on_surface);
                planes.insert(id, (from, across));
                for &i in &all[&id] {
                    for k in 0..3 {
                        let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                        let key = (a.min(b), a.max(b));
                        let (p, q) = (v[key.0 as usize], v[key.1 as usize]);
                        let (x, y) = (dot(sub(p, from), across), dot(sub(q, from), across));
                        if x.min(y) < -0.1 * size && x.max(y) > 0.1 * size && !split.contains_key(&key) {
                            let t = (x / (x - y)).clamp(0.05, 0.95);
                            v.push(on_surface(add(mul(p, 1.0 - t), mul(q, t))));
                            split.insert(key, v.len() as u32 - 1);
                        }
                    }
                }
            }
            split_triangles(triangles, labels, patch, &split);
            *sharp = sharp.iter().flat_map(|&(a, b)| match split.get(&(a, b)) {
                Some(&m) => vec![(a, m), (b, m)],
                None => vec![(a, b)],
            }).collect();
        }
        // A side between two border points would leave no way past it, nor out of a tip of one triangle: halved.
        {
            let edges = edges_of(triangles);
            let all = members(patch);
            let mut split: HashMap<(u32, u32), u32> = HashMap::default();
            for (id, _, _, _) in &plans {
                let sides = || all[id].iter().flat_map(|&i| (0..3).map(move |k| (i, k))).map(|(i, k)| {
                    let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                    (a.min(b), a.max(b))
                });
                let inner = |e: &(u32, u32)| edges[e].iter().filter(|&&j| patch[j] == *id).count() == 2;
                let border: HashSet<u32> = sides().filter(|e| !inner(e)).flat_map(|(a, b)| [a, b]).collect();
                for e in sides().filter(|e| inner(e) && border.contains(&e.0) && border.contains(&e.1)) {
                    split.entry(e).or_insert_with(|| {
                        v.push(on_surface(mul(add(v[e.0 as usize], v[e.1 as usize]), 0.5)));
                        v.len() as u32 - 1
                    });
                }
            }
            split_triangles(triangles, labels, patch, &split);
        }
        // Follow each cut along mesh edges inside the patch and part the patch there.
        let edges = edges_of(triangles);
        let layout = Layout::new(v, triangles, &edges, size);
        let all = members(patch);
        for &(id, extra, (a, b), partial) in &plans {
            let faces = &all[&id];
            let mut with: HashMap<(u32, u32), Vec<usize>> = HashMap::default();
            for &i in faces {
                for k in 0..3 {
                    let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                    with.entry((a.min(b), a.max(b))).or_default().push(i);
                }
            }
            let (origin, across) = planes[&id];
            let route = cut_route(v, triangles, faces, a, b, origin, across, size);
            let found = route.is_some();
            let path = route.map_or_else(|| vec![b], |r| r.0);
            let along: HashSet<(u32, u32)> = path.windows(2).map(|w| (w[0].min(w[1]), w[0].max(w[1]))).collect();
            let mut pieces: Vec<Vec<usize>> = Vec::new();
            let mut seen: HashSet<usize> = HashSet::default();
            for &first in faces.iter().filter(|_| found) {
                if !seen.insert(first) {
                    continue;
                }
                let mut piece = vec![first];
                let mut k = 0;
                while k < piece.len() {
                    let t = triangles[piece[k]];
                    for j in 0..3 {
                        let (a, b) = (t[j], t[(j + 1) % 3]);
                        let key = (a.min(b), a.max(b));
                        if !along.contains(&key) {
                            piece.extend(with[&key].iter().copied().filter(|&i| seen.insert(i)));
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
            let mut sound = pieces.len() == 2;
            let mut new = Vec::new();
            let mut sizes = Vec::new();
            for (n, piece) in pieces.iter().enumerate().take(if sound { 2 } else { 0 }) {
                if layout.corner_points(&trial, piece).is_none() {
                    sound = false;
                    break;
                }
                let border = layout.loops(&trial, piece).remove(0);
                let corners: Vec<u32> = border.iter().copied().filter(|a| extra == Some(*a) || corners_of[&id].contains(a) || (bends.contains(a) && turns_at(v, &border, *a, size))).collect();
                sizes.push(corners.len());
                new.push((next + n as u32, corners));
            }
            sizes.sort_unstable();
            sound &= if kinds.get(&id) == Some(&"cut-bend") {
                // What another bend leaves of five corners is cut by the next call.
                sizes.iter().all(|n| (3..=5).contains(n))
            } else {
                sizes == if partial { vec![4, 5] } else { vec![4, 4] }
            };
            if sound {
                if partial {
                    leftover.extend(new.iter().filter(|c| c.1.len() == 5).map(|c| c.0));
                }
                *patch = trial;
                prov::born(next..next + pieces.len() as u32, kinds.get(&id).copied().unwrap_or("cut-second"), id);
                next += pieces.len() as u32;
                corners_of.remove(&id);
                corners_of.extend(new);
                cut_done += 1;
                paths.push(path);
            } else {
                failed += 1;
            }
        }
        if round == 1 {
            break;
        }
        // The patches of five corners that a cut to a side left are cut once more.
        let second = second_cuts(v, triangles, labels, patch, &leftover, &corners_of, size, normal, on_surface, owner);
        second.iter().for_each(|(p, kind)| { kinds.insert(p.0, kind); });
        plans = second.into_iter().map(|p| p.0).collect();
        if plans.is_empty() {
            break;
        }
    }
    // Mesh edges zigzag: each point of a path moves towards the middle of its two neighbours, ends staying, unless that
    // would turn a triangle over.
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
    (corners_of, cut_done, failed)
}

/// The most a patch may bend (degrees between the surface and the patch's mean plane, over all but `BENT_SHARE` of its
/// area) for the searched filler to take it whole: it draws the patch in one plane. 55 was tried: Boat01 crossing 211 -> 377.
pub(super) const FLAT_ANGLE: f64 = 35.0;
/// The least dot of mean normals for a narrow wall to fold into a neighbour (see `GEODE_FOLD_NARROW`).
const NARROW_FACING: f64 = 0.7;
const BENT_SHARE: f64 = 0.02;

/// How far the triangles `faces` turn from their mean plane: the angle (degrees) that all but `BENT_SHARE` of their area
/// stays within.
fn patch_bend(v: &[V3], triangles: &[[u32; 3]], faces: &[usize]) -> f64 {
    let normals: Vec<V3> = faces.iter().map(|&f| {
        let [a, b, c] = triangles[f].map(|i| v[i as usize]);
        cross(sub(b, a), sub(c, a))
    }).collect();
    let mean = unit(normals.iter().fold([0.0; 3], |s, &n| add(s, n)));
    let mut turned: Vec<(f64, f64)> = normals.iter().map(|&n| (dot(unit(n), mean).clamp(-1.0, 1.0).acos().to_degrees(), len(n))).collect();
    turned.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = turned.iter().map(|t| t.1).sum();
    let mut seen = 0.0;
    for (angle, area) in turned {
        seen += area;
        if seen >= (1.0 - BENT_SHARE) * total {
            return angle;
        }
    }
    0.0
}

/// Whether a patch is flat enough for the searched filler (`FLAT_ANGLE`).
fn flat_patch(v: &[V3], triangles: &[[u32; 3]], faces: &[usize]) -> bool {
    patch_bend(v, triangles, faces) <= FLAT_ANGLE
}

/// A cut over more than this share of its length next to the patch border squeezes along it, which leaves a sliver.
const HUGGING: f64 = 0.1;
/// The smallest angle (radians) a cut may make with a border at either end when it is aimed.
const LEAST_ANGLE: f64 = 0.35;
/// Points tried along a side as the end of an aimed cut.
const AIMS_PER_SIDE: usize = 16;

/// A cut that leaves a patch of five corners to be cut again: (patch, the point that becomes a corner besides its own, the
/// cut from point to point, whether it leaves five corners).
type CutPlan = (u32, Option<u32>, (u32, u32), bool);

/// The plane a cut from `a` to `b` follows: a point of it and its normal.
fn cut_plane(v: &[V3], a: u32, b: u32, normal: &dyn Fn(V3) -> V3, on_surface: &dyn Fn(V3) -> V3) -> (V3, V3) {
    let (from, to) = (v[a as usize], v[b as usize]);
    (from, unit(cross(normal(on_surface(mul(add(from, to), 0.5))), sub(to, from))))
}

/// The mesh path of a cut from `a` to `b` through the triangles `faces` of one patch (`b` first, `a` last), the shortest
/// with straying from the plane made dear, never along the border. With the share of its middle that runs next to the
/// border. None when there is no way.
fn cut_route(v: &[V3], triangles: &[[u32; 3]], faces: &[usize], a: u32, b: u32, origin: V3, across: V3, size: f64) -> Option<(Vec<u32>, f64)> {
    let mut with: HashMap<(u32, u32), usize> = HashMap::default();
    for &i in faces {
        for k in 0..3 {
            let (x, y) = (triangles[i][k], triangles[i][(k + 1) % 3]);
            *with.entry((x.min(y), x.max(y))).or_default() += 1;
        }
    }
    let mut beside: HashMap<u32, Vec<u32>> = HashMap::default();
    let mut blocked: HashSet<u32> = HashSet::default();
    for (&(x, y), &count) in &with {
        if count == 2 {
            beside.entry(x).or_default().push(y);
            beside.entry(y).or_default().push(x);
        } else {
            blocked.extend([x, y]);
        }
    }
    beside.values_mut().for_each(|l| l.sort_unstable());
    let off = |x: u32| dot(sub(v[x as usize], origin), across) / (0.5 * size);
    let mut best: HashMap<u32, (f64, u32)> = HashMap::default();
    let mut queue = std::collections::BinaryHeap::from([std::cmp::Reverse((0u64, a))]);
    best.insert(a, (0.0, a));
    while let Some(std::cmp::Reverse((d, x))) = queue.pop() {
        if x == b {
            break;
        }
        if f64::from_bits(d) > best[&x].0 {
            continue;
        }
        for &y in beside.get(&x).into_iter().flatten() {
            if y != b && blocked.contains(&y) {
                continue;
            }
            let there = best[&x].0 + len(sub(v[x as usize], v[y as usize])) * (1.0 + off(x) * off(x) + off(y) * off(y));
            if best.get(&y).is_none_or(|old| there < old.0) {
                best.insert(y, (there, x));
                queue.push(std::cmp::Reverse((there.to_bits(), y)));
            }
        }
    }
    if !best.contains_key(&b) {
        return None;
    }
    let mut path = vec![b];
    while path[path.len() - 1] != a {
        path.push(best[&path[path.len() - 1]].1);
    }
    let reach = 3.0 * size;
    let (start, end) = (v[a as usize], v[b as usize]);
    let middle: Vec<u32> = path.iter().copied().filter(|&x| len(sub(v[x as usize], start)) > reach && len(sub(v[x as usize], end)) > reach).collect();
    let next_to_border = middle.iter().filter(|x| beside.get(x).is_some_and(|l| l.iter().any(|y| blocked.contains(y)))).count();
    Some((path, next_to_border as f64 / middle.len().max(1) as f64))
}

/// Whether the cut from `a` to `b` through `faces` has no way, or squeezes along the border.
fn obstructed(v: &[V3], triangles: &[[u32; 3]], faces: &[usize], a: u32, b: u32, size: f64, normal: &dyn Fn(V3) -> V3, on_surface: &dyn Fn(V3) -> V3) -> bool {
    let (origin, across) = cut_plane(v, a, b, normal, on_surface);
    let r = cut_route(v, triangles, faces, a, b, origin, across, size);
    r.is_none_or(|r| r.1 > HUGGING)
}

/// The least inward turn (degrees) of a bend of a side for `bend_cut`, and the most of the side's length it may take: a
/// long gentle arc is a curved side, not a corner.
const BEND_TURN: f64 = 60.0;
const BEND_SHARE: f64 = 0.3;

/// Where a side of the patch turns inwards with no corner there (a rounded inward corner, as a blend leaves), the cut
/// from the bend that carries one of its two straight runs on into the patch. The inward corner parts into a right angle
/// and a straight line and the far end meets the border square, where a cut from a corner would split a right angle
/// into two wedges. Of all such cuts the shortest that runs through the patch: (bend point, far end, whether the far
/// end is a corner, snapped to within `4 * size`).
#[allow(clippy::too_many_arguments)]
fn bend_cut(v: &[V3], triangles: &[[u32; 3]], faces: &[usize], border: &[u32], sides: &[Vec<u32>], corners: &[u32], size: f64, normal: &dyn Fn(V3) -> V3, on_surface: &dyn Fn(V3) -> V3) -> Option<(u32, u32, bool)> {
    let n = border.len();
    let mut best: Option<((i64, [i64; 3], [i64; 3]), (u32, u32, bool))> = None;
    for side in sides {
        let points: Vec<V3> = side.iter().map(|&a| v[a as usize]).collect();
        let mut along = vec![0.0];
        for w in points.windows(2) {
            along.push(along[along.len() - 1] + len(sub(w[1], w[0])));
        }
        let total = along[along.len() - 1];
        if total < 12.0 * size {
            continue;
        }
        let position = |x: f64| {
            let j = along.partition_point(|&a| a < x).clamp(1, points.len() - 1);
            let t = ((x - along[j - 1]) / (along[j] - along[j - 1]).max(1e-12)).clamp(0.0, 1.0);
            add(mul(points[j - 1], 1.0 - t), mul(points[j], t))
        };
        // The side resampled every `size` or so, its direction there, and how far it has turned (inwards negative).
        let count = (total / size) as usize;
        let samples: Vec<V3> = (0..=count).map(|i| position(i as f64 * total / count as f64)).collect();
        let tangent = |i: usize| unit(sub(samples[(i + 2).min(count)], samples[i.saturating_sub(2)]));
        let mut theta = vec![0.0; count + 1];
        for i in 1..=count {
            let (a, b) = (tangent(i - 1), tangent(i));
            theta[i] = theta[i - 1] + dot(cross(a, b), normal(samples[i])).atan2(dot(a, b));
        }
        let margin = 3;
        let longest = ((BEND_SHARE * count as f64) as usize).max(4);
        let least = BEND_TURN.to_radians();
        let mut i = margin;
        while i + margin < count {
            let Some(mut end) = (i + 1..=(i + longest).min(count - margin)).find(|&j| theta[i] - theta[j] >= least) else {
                i += 1;
                continue;
            };
            let mut start = i;
            while start + 1 < end && theta[start + 1] - theta[end] >= least {
                start += 1;
            }
            // Out to where it stops turning inwards at a quarter of its pace.
            let pace = 0.25 * (theta[start] - theta[end]) / (end - start) as f64;
            while start > margin && theta[start - 1] - theta[start] > pace {
                start -= 1;
            }
            while end + margin < count && theta[end] - theta[end + 1] > pace {
                end += 1;
            }
            let half = 0.5 * (theta[start] + theta[end]);
            let middle = (start..=end).min_by(|&a, &b| (theta[a] - half).abs().total_cmp(&(theta[b] - half).abs())).unwrap();
            let p = *side.iter().min_by(|&&a, &&b| len(sub(v[a as usize], samples[middle])).total_cmp(&len(sub(v[b as usize], samples[middle])))).unwrap();
            let from = v[p as usize];
            // On along the run before the bend, or back along the run after it.
            for d in [tangent(start.saturating_sub(2)), mul(tangent((end + 2).min(count)), -1.0)] {
                let across = unit(cross(normal(from), d));
                let mut hit: Option<(f64, u32)> = None;
                for j in 0..n {
                    let (a, b) = (border[j], border[(j + 1) % n]);
                    let (x, y) = (dot(sub(v[a as usize], from), across), dot(sub(v[b as usize], from), across));
                    if x * y > 0.0 || x == y {
                        continue;
                    }
                    let crossing = add(v[a as usize], mul(sub(v[b as usize], v[a as usize]), x / (x - y)));
                    let ahead = dot(sub(crossing, from), d);
                    if ahead > 4.0 * size && hit.is_none_or(|h| ahead < h.0) {
                        hit = Some((ahead, if x.abs() < y.abs() { a } else { b }));
                    }
                }
                let Some((_, mut q)) = hit else { continue };
                let corner = corners.iter().copied().find(|&c| len(sub(v[c as usize], v[q as usize])) < 4.0 * size);
                if let Some(c) = corner {
                    q = c;
                }
                if obstructed(v, triangles, faces, p, q, size, normal, on_surface) {
                    continue;
                }
                let key = (steps(len(sub(v[q as usize], from)), 0.2 * size), gkey(from, size), gkey(v[q as usize], size));
                if best.as_ref().is_none_or(|b| key < b.0) {
                    best = Some((key, (p, q, corner.is_some())));
                }
            }
            i = end + 1;
        }
    }
    best.map(|b| b.1)
}

/// Whether the loop `border` turns by more than 45 degrees at its point `a`, measured over `4 * size` either way.
fn turns_at(v: &[V3], border: &[u32], a: u32, size: f64) -> bool {
    let n = border.len();
    let Some(i) = border.iter().position(|&b| b == a) else { return false };
    let c = v[a as usize];
    let reach = |step: usize| (1..n).map(|k| v[border[(i + k * step) % n] as usize]).find(|&p| len(sub(p, c)) > 4.0 * size);
    let (Some(before), Some(after)) = (reach(n - 1), reach(1)) else { return false };
    dot(unit(sub(c, before)), unit(sub(after, c))) < std::f64::consts::FRAC_1_SQRT_2
}

/// Of the cuts from corner `i` to a point of side `j` (`ways`; side `j` runs from corner `j` to the next), the one that
/// keeps off the border and meets it at the widest angles at both ends: the corner's index and the point.
fn aimed_best(v: &[V3], triangles: &[[u32; 3]], faces: &[usize], sides: &[Vec<u32>], ways: &[(usize, usize)], size: f64, normal: &dyn Fn(V3) -> V3, on_surface: &dyn Fn(V3) -> V3) -> Option<(usize, u32)> {
    let k = sides.len();
    let reach = 3.0 * size;
    // The first of `line` further than `reach` from `from`.
    let beyond = |line: &mut dyn Iterator<Item = &u32>, from: V3| line.map(|&a| v[a as usize]).find(|&p| len(sub(p, from)) > reach);
    let angle = |a: V3, b: V3| dot(unit(a), unit(b)).clamp(-1.0, 1.0).acos();
    let mut best: Option<(f64, usize, u32)> = None;
    // Scores within a hundredth of a radian tie; the cut's end points then decide.
    let key = |score: f64, i: usize, t: u32| (-steps(score, 0.01), gkey(v[sides[i][0] as usize], size), gkey(v[t as usize], size), i, t);
    for &(i, j) in ways {
        let corner = sides[i][0];
        let tip = v[corner as usize];
        let (Some(after), Some(before)) = (beyond(&mut sides[i].iter(), tip), beyond(&mut sides[(i + k - 1) % k].iter().rev(), tip)) else { continue };
        let side = &sides[j];
        let inner = side.len().saturating_sub(2);
        let step = (inner / AIMS_PER_SIDE).max(1);
        for at in (1 + inner / 10..side.len() - 1 - inner / 10).step_by(step) {
            let target = side[at];
            let end = v[target as usize];
            let (origin, across) = cut_plane(v, corner, target, normal, on_surface);
            let Some((path, hugging)) = cut_route(v, triangles, faces, corner, target, origin, across, size) else { continue };
            if hugging > HUGGING {
                continue;
            }
            let (Some(out), Some(back)) = (beyond(&mut path.iter().rev(), tip), beyond(&mut path.iter(), end)) else { continue };
            let (Some(forward), Some(behind)) = (beyond(&mut side[at..].iter(), end), beyond(&mut side[..=at].iter().rev(), end)) else { continue };
            let (cut_out, cut_back) = (sub(out, tip), sub(back, end));
            let score = [angle(cut_out, sub(after, tip)), angle(cut_out, sub(before, tip)), angle(cut_back, sub(forward, end)), angle(cut_back, sub(behind, end))]
                .into_iter().fold(f64::MAX, f64::min);
            let better = |b: (f64, usize, u32)| key(score, i, target) < key(b.0, b.1, b.2);
            if score >= LEAST_ANGLE && best.is_none_or(better) {
                best = Some((score, i, target));
            }
        }
    }
    best.map(|b| (b.1, b.2))
}

/// GEODE_ISO=0: five- and six-cornered patches are cut to the middle of a side, as before the owner's lines were tried.
fn iso_on() -> bool {
    super::knob("GEODE_ISO", 0.0) > 0.5
}

/// The label most of `faces` carry by (layer, shape): the shape whose frame the patch is cut in.
fn majority_label(labels: &[Label], faces: &[usize]) -> Label {
    let mut count: BTreeMap<(usize, usize), (usize, Label)> = BTreeMap::new();
    for &i in faces {
        let entry = count.entry((labels[i].0, labels[i].1)).or_insert((0, labels[i]));
        entry.0 += 1;
    }
    count.into_values().max_by_key(|c| c.0).map_or((0, usize::MAX, 0, 0), |c| c.1)
}

/// The owner's own lines: of the cuts from corner `i` across to side `j` (`ways`) that run in a plane of the owner's frame
/// through the corner (`local` gives a point's coordinates in that frame), the shortest that keeps off the border and
/// meets it at a fair angle at both ends. Such a cut carries on the line a neighbour's border arrives along at the corner
/// (a slot's wall across the bore it opens into), where a cut to the middle of the far side runs slanted across the
/// owner's grid. The end lands where the plane meets side `j`, kept off that side's own corners. The corner's index
/// and the point.
fn iso_best(v: &[V3], triangles: &[[u32; 3]], faces: &[usize], sides: &[Vec<u32>], ways: &[(usize, usize)], size: f64, local: &dyn Fn(V3) -> Option<V3>, normal: &dyn Fn(V3) -> V3) -> Option<(usize, u32)> {
    let k = sides.len();
    let reach = 3.0 * size;
    let beyond = |line: &mut dyn Iterator<Item = &u32>, from: V3| line.map(|&a| v[a as usize]).find(|&p| len(sub(p, from)) > reach);
    let angle = |a: V3, b: V3| dot(unit(a), unit(b)).clamp(-1.0, 1.0).acos();
    let step = |a: u32, b: u32| len(sub(v[a as usize], v[b as usize]));
    let mut best: Option<(i64, [i64; 3], usize, u32)> = None;
    let debug = std::env::var_os("GEODE_ISO_DEBUG").is_some();
    let mut why: Vec<String> = Vec::new();
    for &(i, j) in ways {
        let corner = sides[i][0];
        let tip = v[corner as usize];
        let Some(here) = local(tip) else { continue };
        let (Some(after), Some(before)) = (beyond(&mut sides[i].iter(), tip), beyond(&mut sides[(i + k - 1) % k].iter().rev(), tip)) else { continue };
        let side = &sides[j];
        let length: f64 = side.windows(2).map(|w| step(w[0], w[1])).sum();
        // Along the side from its start, for keeping the end off its corners.
        let mut gone = vec![0.0; side.len()];
        for t in 1..side.len() {
            gone[t] = gone[t - 1] + step(side[t - 1], side[t]);
        }
        let keep_off = (0.15 * length).max(2.0 * size);
        for axis in 0..3 {
            // The plane where the owner's coordinate `axis` is the corner's: its normal in the world, from the frame.
            let grad: V3 = std::array::from_fn(|d| {
                let mut p = tip;
                p[d] += size;
                local(p).map_or(0.0, |q| (q[axis] - here[axis]) / size)
            });
            if len(grad) < 1e-9 {
                continue;
            }
            let across = unit(grad);
            // A plane that lies along the surface at the corner draws no line through it.
            if dot(across, normal(tip)).abs() > 0.9 {
                continue;
            }
            let off = |a: u32| dot(sub(v[a as usize], tip), across);
            let crossings: Vec<usize> = (1..side.len()).filter(|&t| (off(side[t - 1]) > 0.0) != (off(side[t]) > 0.0))
                .map(|t| if off(side[t - 1]).abs() < off(side[t]).abs() { t - 1 } else { t }).collect();
            let Some(at) = crossings.iter().copied()
                .filter(|&t| gone[t] > keep_off && length - gone[t] > keep_off)
                .min_by(|&a, &b| step(corner, side[a]).total_cmp(&step(corner, side[b])))
            else {
                if debug { why.push(format!("{i}->{j} ax{axis}: {} crossings, none off the corners", crossings.len())); }
                continue
            };
            let target = side[at];
            let end = v[target as usize];
            let Some((path, hugging)) = cut_route(v, triangles, faces, corner, target, tip, across, size) else {
                if debug { why.push(format!("{i}->{j} ax{axis}: no route")); }
                continue
            };
            if hugging > HUGGING {
                if debug { why.push(format!("{i}->{j} ax{axis}: hugging {hugging:.2}")); }
                continue;
            }
            let (Some(out), Some(back)) = (beyond(&mut path.iter().rev(), tip), beyond(&mut path.iter(), end)) else { continue };
            let (Some(forward), Some(behind)) = (beyond(&mut side[at..].iter(), end), beyond(&mut side[..=at].iter().rev(), end)) else { continue };
            let (cut_out, cut_back) = (sub(out, tip), sub(back, end));
            let least = [angle(cut_out, sub(after, tip)), angle(cut_out, sub(before, tip)), angle(cut_back, sub(forward, end)), angle(cut_back, sub(behind, end))]
                .into_iter().fold(f64::MAX, f64::min);
            if least < ISO_ANGLE {
                if debug { why.push(format!("{i}->{j} ax{axis}: angle {:.0}", least.to_degrees())); }
                continue;
            }
            let way: f64 = path.windows(2).map(|w| step(w[0], w[1])).sum();
            // Lengths within half a triangle side tie; then the corner's position.
            let key = (steps(way, 0.5 * size), gkey(tip, size), i, target);
            if best.is_none_or(|b| (key.0, key.1) < (b.0, b.1)) {
                best = Some(key);
            }
        }
    }
    if debug {
        eprintln!("ISO sides={k} at={:.2?} taken={} {}", v[sides[0][0] as usize], best.is_some(), why.join("; "));
    }
    best.map(|b| (b.2, b.3))
}

/// The smallest angle (radians) a cut along the owner's lines may make with the border at either end: 50 degrees.
const ISO_ANGLE: f64 = 0.87;

/// The second cut of each patch in `leftover` (five corners, as `corners_of` has them in order round the border): from a
/// corner to a point of the side across from it.
fn second_cuts(v: &[V3], triangles: &[[u32; 3]], labels: &[Label], patch: &[u32], leftover: &[u32], corners_of: &HashMap<u32, Vec<u32>>, size: f64, normal: &dyn Fn(V3) -> V3, on_surface: &dyn Fn(V3) -> V3, owner: &dyn Fn(Label, V3) -> Option<V3>) -> Vec<(CutPlan, &'static str)> {
    if leftover.is_empty() {
        return Vec::new();
    }
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let mut plans = Vec::new();
    for &id in leftover {
        let Some(corners) = corners_of.get(&id).filter(|c| c.len() == 5) else { continue };
        let faces: Vec<usize> = (0..triangles.len()).filter(|&i| patch[i] == id).collect();
        let border = layout.loops(patch, &faces).remove(0);
        let n = border.len();
        let at: Vec<usize> = (0..n).filter(|&i| corners.contains(&border[i])).collect();
        if at.len() != 5 {
            continue;
        }
        let sides: Vec<Vec<u32>> = (0..5).map(|i| (0..=(at[(i + 1) % 5] + n - at[i]) % n).map(|j| border[(at[i] + j) % n]).collect()).collect();
        let ways: Vec<(usize, usize)> = (0..5).map(|i| (i, (i + 2) % 5)).collect();
        let mine = majority_label(labels, &faces);
        let along = iso_on().then(|| iso_best(v, triangles, &faces, &sides, &ways, size, &|p| owner(mine, p), normal)).flatten();
        let kind = if along.is_some() { "cut-iso" } else { "cut-second" };
        if let Some((i, m)) = along.or_else(|| aimed_best(v, triangles, &faces, &sides, &ways, size, normal, on_surface)) {
            plans.push(((id, Some(m), (border[at[i]], m), false), kind));
        }
    }
    plans
}

/// Splits every triangle with a side in `split` (the new point on that side).
fn split_triangles(triangles: &mut Vec<[u32; 3]>, labels: &mut Vec<Label>, patch: &mut Vec<u32>, split: &HashMap<(u32, u32), u32>) {
    let (mut new_triangles, mut new_labels, mut new_patch) = (Vec::new(), Vec::new(), Vec::new());
    for (i, &t) in triangles.iter().enumerate() {
        let mut pieces = vec![t];
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            let Some(&m) = split.get(&(a.min(b), a.max(b))) else { continue };
            let n = pieces.iter().position(|p| (0..3).any(|j| (p[j], p[(j + 1) % 3]) == (a, b))).unwrap();
            let p = pieces[n];
            let j = (0..3).find(|&j| (p[j], p[(j + 1) % 3]) == (a, b)).unwrap();
            let c = p[(j + 2) % 3];
            pieces[n] = [a, m, c];
            pieces.push([m, b, c]);
        }
        for p in pieces {
            new_triangles.push(p);
            new_labels.push(labels[i]);
            new_patch.push(patch[i]);
        }
    }
    (*triangles, *labels, *patch) = (new_triangles, new_labels, new_patch);
}

/// Per patch named in `of`: how many pieces it is in, its Euler number, and the border points where it pinches.
fn topology(triangles: &[[u32; 3]], patch: &[u32], of: &HashMap<u32, bool>) -> BTreeMap<u32, (usize, i64, usize)> {
    let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    // `of` holds a few patches: a list is quicker to ask than the hash map, once per triangle.
    let ids: Vec<u32> = of.keys().copied().collect();
    patch.iter().enumerate().filter(|(_, p)| ids.contains(p)).for_each(|(i, &p)| members.entry(p).or_default().push(i));
    members.into_iter().map(|(id, faces)| (id, topology_of(triangles, &faces))).collect()
}

/// `topology` of one patch given as its triangles (any order): parts, Euler number, points where it touches itself.
fn topology_of(triangles: &[[u32; 3]], faces: &[usize]) -> (usize, i64, usize) {
    {
        let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::default();
        let mut points: HashSet<u32> = HashSet::default();
        for (n, &i) in faces.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                points.insert(a);
                edges.entry((a.min(b), a.max(b))).or_default().push(n);
            }
        }
        let mut root: Vec<usize> = (0..faces.len()).collect();
        let find = |root: &mut Vec<usize>, mut i: usize| {
            while root[i] != i {
                root[i] = root[root[i]];
                i = root[i];
            }
            i
        };
        let mut border: HashMap<u32, usize> = HashMap::default();
        for (&(a, b), with) in &edges {
            if with.len() == 1 {
                *border.entry(a).or_default() += 1;
                *border.entry(b).or_default() += 1;
            }
            for pair in with.windows(2) {
                let (x, y) = (find(&mut root, pair[0]), find(&mut root, pair[1]));
                root[x] = y;
            }
        }
        let parts = (0..faces.len()).filter(|&n| find(&mut root, n) == n).count();
        let euler = points.len() as i64 - edges.len() as i64 + faces.len() as i64;
        (parts, euler, border.values().filter(|&&n| n > 2).count())
    }
}

/// A split sends whole triangles to one side of its plane or the other, which leaves a saw-tooth border. This cuts the
/// triangles along the plane (`value` is zero on it) and gives each piece to a patch on its own side. `sides` says which
/// side each patch made by the split is on. A point within `clear` of the plane counts as on it, so that no sliver is
/// cut off beside it. Triangles on a point of `keep` are neither cut at that side nor moved, so the border stays
/// saw-toothed just there. A cut that would break a patch apart or pinch it is left saw-toothed.
#[allow(clippy::too_many_arguments)]
fn straighten(v: &mut Vec<V3>, triangles: &mut Vec<[u32; 3]>, labels: &mut Vec<Label>, patch: &mut Vec<u32>, sides: &HashMap<u32, bool>, value: &dyn Fn(V3) -> f64, clear: f64, on_surface: &dyn Fn(V3) -> V3, keep: &HashSet<u32>) -> bool {
    let mut split: HashMap<(u32, u32), u32> = HashMap::default();
    let ids: Vec<u32> = sides.keys().copied().collect();
    for i in (0..triangles.len()).filter(|&i| ids.contains(&patch[i])) {
        for k in 0..3 {
            let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
            let key = (a.min(b), a.max(b));
            if keep.contains(&a) || keep.contains(&b) {
                continue;
            }
            let (x, y) = (value(v[key.0 as usize]), value(v[key.1 as usize]));
            if x.min(y) < -clear && x.max(y) > clear && !split.contains_key(&key) {
                let t = (x / (x - y)).clamp(0.05, 0.95);
                let m = on_surface(add(mul(v[key.0 as usize], 1.0 - t), mul(v[key.1 as usize], t)));
                v.push(m);
                split.insert(key, v.len() as u32 - 1);
            }
        }
    }
    if split.is_empty() {
        return true;
    }
    let was = (topology(triangles, patch, sides), triangles.clone(), labels.clone(), patch.clone());
    split_triangles(triangles, labels, patch, &split);
    let faces: Vec<usize> = (0..patch.len()).filter(|&i| ids.contains(&patch[i])).collect();
    let side: HashMap<usize, bool> = faces.iter().map(|&i| (i, value(mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0)) > 0.0)).collect();
    let mut across: HashMap<(u32, u32), Vec<usize>> = HashMap::default();
    for &i in &faces {
        for k in 0..3 {
            let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
            across.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    // A piece on the wrong side takes the patch of a neighbour that is right, spreading until none can.
    loop {
        let moves: Vec<(usize, u32)> = faces.iter().filter(|&&i| sides[&patch[i]] != side[&i] && triangles[i].iter().all(|a| !keep.contains(a))).filter_map(|&i| {
            (0..3).flat_map(|k| {
                let (a, b) = (triangles[i][k], triangles[i][(k + 1) % 3]);
                &across[&(a.min(b), a.max(b))]
            }).find(|&&j| side[&j] == side[&i] && sides[&patch[j]] == side[&i]).map(|&j| (i, patch[j]))
        }).collect();
        if moves.is_empty() {
            break;
        }
        moves.into_iter().for_each(|(i, p)| patch[i] = p);
    }
    if topology(triangles, patch, sides) != was.0 {
        v.truncate(v.len() - split.len());
        (*triangles, *labels, *patch) = (was.1, was.2, was.3);
        return false;
    }
    true
}

/// The point of the triangle nearest `p`.
pub(super) fn on_triangle(p: V3, a: V3, b: V3, c: V3) -> V3 {
    let normal = unit(cross(sub(b, a), sub(c, a)));
    let flat = sub(p, mul(normal, dot(sub(p, a), normal)));
    let sides = [(a, b), (b, c), (c, a)];
    if sides.iter().all(|&(x, y)| dot(cross(sub(y, x), sub(flat, x)), normal) >= 0.0) {
        return flat;
    }
    sides.map(|(x, y)| {
        let along = sub(y, x);
        add(x, mul(along, (dot(sub(p, x), along) / dot(along, along).max(1e-30)).clamp(0.0, 1.0)))
    }).into_iter().min_by(|x, y| len(sub(*x, p)).total_cmp(&len(sub(*y, p)))).unwrap()
}

/// Runs the whole pipeline on the visible layers of `file`, or the one named `layer`. `on_cut` sees the mesh once it is cut
/// along the patch borders and stops the run (Ok(None)) by returning true; `note` gets the diagnostics.
#[allow(clippy::too_many_arguments)]
pub(super) fn run(file: &SdfFile, layer: &str, o: &Options, on_cut: &mut dyn FnMut(&[V3], &[[u32; 3]], &[Label], f64) -> bool, note: &dyn Fn(&str), progress: &dyn Fn(u32)) -> Result<Option<Patched>, String> {
    use crate::sdf_model::into_frame;
    let cancelled = || if stop() { Err("cancelled".to_string()) } else { Ok(()) };
    cancelled()?;
    prov::reset();
    // Each stage says how long it took, for finding where the time goes.
    let lap_from = std::cell::Cell::new(std::time::Instant::now());
    let lap = |what: &str| {
        note(&format!("  took: {:.2} s {what}", lap_from.get().elapsed().as_secs_f32()));
        lap_from.set(std::time::Instant::now());
    };
    let progress = |p: u32| {
        lap(&format!("up to progress mark {p}"));
        progress(p)
    };
    progress(0);
    // Patches are laid out without chamfers. shortcut: the quads stay on that sharp surface too, until a projection step
    // puts them back on the real one.
    let mut fields: Vec<_> = crate::sdf_model::layer_fields(file).into_iter().filter(|f| if layer.is_empty() { !f.hidden } else { f.name == layer }).map(|f| f.without_chamfers()).collect();
    // A Shell wall thinner than the finest proxy holds would vanish from it (and its layer with it): it is meshed that thick.
    if let Some(least) = crate::sdf_mesh::thinnest_meshable_wall(&fields).map(|w| w.max(knob("GEODE_SHELL_EDGE", 0.0) * o.edge.unwrap_or(0.0))) {
        let thickened: usize = fields.iter_mut().map(|f| f.thicken_shells(least)).sum();
        if thickened > 0 {
            note(&format!("  {thickened} Shell walls thinner than the proxy can hold meshed {least:.4} thick"));
        }
    }
    if fields.is_empty() && !layer.is_empty() {
        let names: Vec<String> = crate::sdf_model::layer_fields(file).into_iter().map(|f| f.name).collect();
        return Err(format!("this .sdf file has no layer called {layer} (its layers: {})", names.join(", ")));
    }
    let resolution = crate::sdf_mesh::resolution_for_sheets(&fields, o.resolution);
    if resolution != o.resolution {
        note(&format!("  proxy resolution {resolution} (not {}) for the thinnest sheet", o.resolution));
    }
    let raw = crate::sdf_mesh::raw_mesh_symmetric(&fields, resolution, &stop)?;
    lap("for the marching cubes proxy");
    cancelled()?;
    // Fewer triangles that keep the sharp edges, for the export experiment.
    let raw = match o.decimate {
        Some(target) => crate::decimate::decimate(&raw, target),
        None => raw,
    };
    cancelled()?;
    progress(50);
    let (mut v, mut ids) = (Vec::new(), HashMap::default());
    let weld: Vec<u32> = raw.positions.iter().map(|&p| *ids.entry(p.map(f32::to_bits)).or_insert_with(|| {
        v.push([p[0] as f64, p[2] as f64, -p[1] as f64]);
        v.len() as u32 - 1
    })).collect();
    let mut triangles: Vec<[u32; 3]> = raw.triangles.iter().map(|t| t.map(|i| weld[i as usize])).filter(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0]).collect();
    let parted = unpinch(&mut v, &mut triangles);
    lap("to weld and part pinches");
    if parted > 0 {
        note(&format!("  {parted} edges where the surface touches itself parted"));
    }
    // Pieces of the surface smaller than one quad (crumbs where a sheet thins out under a cut, below the sampling) cannot
    // hold a quad: they go, or they stay as patches nothing fills.
    if !stage_off("crumbs") {
        let low = v.iter().fold([f64::MAX; 3], |m, p| [0, 1, 2].map(|k| m[k].min(p[k])));
        let high = v.iter().fold([f64::MIN; 3], |m, p| [0, 1, 2].map(|k| m[k].max(p[k])));
        let target = o.edge.unwrap_or_else(|| len(sub(high, low)) / o.quads);
        let before = triangles.len();
        triangles = without_crumbs(&v, triangles, target * target);
        if triangles.len() < before {
            note(&format!("  {} triangles in pieces smaller than a quad dropped", before - triangles.len()));
        }
    }
    let layers: Vec<_> = fields.into_iter().map(|f| {
        let shapes = f.primitives_with_polygons();
        (f, shapes)
    }).collect();
    // Even out the triangles before cutting: slide each vertex along the surface towards its neighbours, then put it
    // back on the surface.
    {
        let distance = |p: V3| layers.iter().filter_map(|l| l.0.distance(p)).reduce(f64::min);
        let size = mean_edge(&v, &triangles.iter().map(|t| t.to_vec()).collect::<Vec<_>>());
        let mut neighbours = vec![Vec::new(); v.len()];
        for t in &triangles {
            for k in 0..3 {
                neighbours[t[k] as usize].push(t[(k + 1) % 3] as usize);
            }
        }
        for _ in 0..o.relax {
            cancelled()?;
            v = (0..v.len()).into_par_iter().map(|i| {
                let (p, near) = (v[i], &neighbours[i]);
                if near.is_empty() {
                    return p;
                }
                let step = sub(mul(near.iter().fold([0.0; 3], |s, &j| add(s, v[j])), 1.0 / near.len() as f64), p);
                let n = unit(gradient(&distance, p, size * 1e-2));
                let q = project_safe(&distance, add(p, mul(sub(step, mul(n, dot(step, n))), 0.5)), size * 1e-2);
                // A projection that ran off to another surface is not taken.
                if len(sub(q, p)) < size { q } else { p }
            }).collect();
        }
    }
    lap("to even out the triangles");
    // (layer, primitive copy, face, side of each of its axis planes)
    let plain_label = |p: V3| -> (usize, usize, u8, u32) {
        let (l, (field, shapes)) = layers.iter().enumerate().min_by(|a, b| {
            let d = |f: &crate::sdf_model::LayerField| f.distance(p).map_or(f64::INFINITY, f64::abs);
            d(&a.1.0).total_cmp(&d(&b.1.0))
        }).unwrap();
        let (best, face, sides) = shape_label(field, shapes, field.to_assembly(p));
        if o.primitives || best == usize::MAX { (l, best, 0, 0) } else { (l, best, face, sides) }
    };
    cancelled()?;
    progress(150);
    let middle_of = |t: &[u32; 3]| mul(add(add(v[t[0] as usize], v[t[1] as usize]), v[t[2] as usize]), 1.0 / 3.0);
    let labels: Vec<_> = triangles.par_iter().map(|t| plain_label(middle_of(t))).collect();
    lap("to label the triangles");
    // Flat faces with holes or footprints of other shapes on them get a ring round each and a grid on the rest.
    let grids = if o.primitives || stage_off("rings") { rings::Grids::default() } else { rings::Grids::of(&v, &triangles, &labels, &layers, mean_edge(&v, &triangles.iter().map(|t| t.to_vec()).collect::<Vec<_>>()), note) };
    lap("for the rings");
    let label = |p: V3| grids.refine(&layers, p, plain_label(p));
    let edges = edges_of(&triangles);
    cancelled()?;
    progress(250);
    // Cut the triangles where the label changes, so that borders run exactly there and not along old triangle sides.
    let distance = |p: V3| layers.iter().filter_map(|l| l.0.distance(p)).reduce(f64::min);
    let size = mean_edge(&v, &triangles.iter().map(|t| t.to_vec()).collect::<Vec<_>>());
    let on_surface = |p: V3| project_safe(&distance, p, size * 1e-2);
    prov::init(&distance, &v);
    prov::proxy(&v, &triangles, size, note);
    let own: Vec<_> = v.par_iter().map(|&p| label(p)).collect();
    lap("to label the vertices");
    let mut at_vertex = own.clone();
    // Where two owners tie (inside a smooth blend) the label flickers from vertex to vertex. A vertex that two thirds of its
    // neighbours disagree with, all on one label, takes that label; straight borders have half their neighbours on a side.
    if !stage_off("despeckle") {
        let mut neighbours: Vec<Vec<u32>> = vec![Vec::new(); v.len()];
        for &(a, b) in edges.keys() {
            neighbours[a as usize].push(b);
            neighbours[b as usize].push(a);
        }
        let mut votes = Vec::new();
        for _ in 0..4 {
            let changed: Vec<(usize, Label)> = (0..v.len()).into_par_iter().filter_map(|i| {
                let near = &neighbours[i];
                let mut count: Vec<(Label, usize)> = Vec::new();
                for &j in near {
                    let l = at_vertex[j as usize];
                    match count.iter_mut().find(|c| c.0 == l) {
                        Some(c) => c.1 += 1,
                        None => count.push((l, 1)),
                    }
                }
                let (l, n) = count.into_iter().max_by_key(|c| c.1)?;
                (l != at_vertex[i] && 3 * n >= 2 * near.len()).then_some((i, l))
            }).collect();
            if changed.is_empty() {
                break;
            }
            votes.push(changed.len());
            changed.into_iter().for_each(|(i, l)| at_vertex[i] = l);
        }
        let differ = (0..v.len()).filter(|&i| at_vertex[i] != own[i]).count();
        note(&format!("  despeckle: {votes:?} vertices changed per round, {differ} of {} left on a label not their own", v.len()));
    }
    // The cut on each side whose ends differ: where the label really changes along it, found by bisection between the
    // ends' own labels (not the voted ones, which their positions may not have). A side whose ends differ only by the
    // vote is cut in the middle.
    let split: Vec<((u32, u32), V3, bool)> = edges.keys().copied().filter(|&(a, b)| at_vertex[a as usize] != at_vertex[b as usize]).collect::<Vec<_>>().par_iter().map(|&(a, b)| {
        let along = |t: f64| on_surface(add(mul(v[a as usize], 1.0 - t), mul(v[b as usize], t)));
        if own[a as usize] == own[b as usize] {
            return ((a, b), along(0.5), false);
        }
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..16 {
            let t = 0.5 * (low + high);
            if label(along(t)) == own[a as usize] { low = t } else { high = t }
        }
        let t = 0.5 * (low + high);
        // Kept off the ends, so no triangle has two corners in one place.
        ((a, b), along(t.clamp(0.02, 0.98)), !(0.02..=0.98).contains(&t))
    }).collect();
    lap("to find where the cuts go");
    note(&format!("  {} sides cut, {} of them at an end", split.len(), split.iter().filter(|s| s.2).count()));
    let mut v = v.clone();
    let cut: HashMap<(u32, u32), u32> = split.into_iter().map(|(e, p, _)| {
        v.push(p);
        (e, v.len() as u32 - 1)
    }).collect();
    // Where the three labels of a triangle meet inside it: the middle of the cells of a fine grid over it whose corners
    // have all three. None when no cell has.
    let corners_of = v.clone();
    let meeting = |t: &[u32; 3], l: [Label; 3]| -> Option<V3> {
        const STEPS: usize = 8;
        let [p, q, r] = t.map(|a| corners_of[a as usize]);
        let at = |i: usize, j: usize| {
            let (x, y) = (i as f64 / STEPS as f64, j as f64 / STEPS as f64);
            add(add(mul(p, 1.0 - x - y), mul(q, x)), mul(r, y))
        };
        let index = |i: usize, j: usize| j * (STEPS + 1) + i;
        let mut grid = vec![None; (STEPS + 1) * (STEPS + 1)];
        for j in 0..=STEPS {
            for i in 0..=STEPS - j {
                grid[index(i, j)] = Some(label(on_surface(at(i, j))));
            }
        }
        let all = |cell: [(usize, usize); 3]| {
            let found = cell.map(|(i, j)| grid[index(i, j)].unwrap());
            l.iter().all(|x| found.contains(x)) && found[0] != found[1] && found[1] != found[2] && found[0] != found[2]
        };
        let (mut sum, mut count) = ([0.0; 3], 0);
        for j in 0..STEPS {
            for i in 0..STEPS - j {
                let mut cells = vec![[(i, j), (i + 1, j), (i, j + 1)]];
                if i + j + 2 <= STEPS {
                    cells.push([(i + 1, j), (i + 1, j + 1), (i, j + 1)]);
                }
                for cell in cells.into_iter().filter(|&c| all(c)) {
                    sum = add(sum, cell.iter().fold([0.0; 3], |m, &(i, j)| add(m, mul(at(i, j), 1.0 / 3.0))));
                    count += 1;
                }
            }
        }
        (count > 0).then(|| on_surface(mul(sum, 1.0 / count as f64)))
    };
    let mut met = [0, 0];
    let (mut pieces, mut labels) = (Vec::new(), Vec::new());
    for t in &triangles {
        let l = t.map(|a| at_vertex[a as usize]);
        let on = [0, 1, 2].map(|k| cut.get(&(t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]))).copied());
        match on {
            [None, None, None] => {
                pieces.push(*t);
                labels.push(l[0]);
            }
            [Some(ab), Some(bc), Some(ca)] => {
                // Three patches meet inside: where the three labels meet, else a point between the three cuts.
                let m = match meeting(t, l) {
                    Some(m) => {
                        met[0] += 1;
                        m
                    }
                    None => {
                        met[1] += 1;
                        on_surface(mul(add(add(v[ab as usize], v[bc as usize]), v[ca as usize]), 1.0 / 3.0))
                    }
                };
                v.push(m);
                let m = v.len() as u32 - 1;
                for (corner, after, before, of) in [(t[0], ab, ca, l[0]), (t[1], bc, ab, l[1]), (t[2], ca, bc, l[2])] {
                    pieces.extend([[corner, after, m], [corner, m, before]]);
                    labels.extend([of, of]);
                }
            }
            _ => {
                // Two sides are cut: `k` is the corner between them.
                let k = (0..3).find(|&k| on[k].is_some() && on[(k + 2) % 3].is_some()).unwrap();
                let (a, b, c) = (t[k], t[(k + 1) % 3], t[(k + 2) % 3]);
                let (ab, ca) = (on[k].unwrap(), on[(k + 2) % 3].unwrap());
                pieces.extend([[a, ab, ca], [ab, b, c], [ab, c, ca]]);
                labels.extend([l[k], l[(k + 1) % 3], l[(k + 1) % 3]]);
            }
        }
    }
    note(&format!("  cut {} triangles into {}; {} with three labels met inside, {} more put between their cuts", triangles.len(), pieces.len(), met[0], met[1]));
    let mut triangles = pieces;
    let edges = edges_of(&triangles);
    lap("to cut the triangles");
    if on_cut(&v, &triangles, &labels, size) {
        return Ok(None);
    }
    cancelled()?;
    progress(350);
    let mut patch = runs(&edges, &labels);
    prov::mirror("runs", &v, &triangles, &labels, &patch, size, None, note);
    // Before anything is cut: a patch of two corners on a flat face is only a seam between shapes, and goes.
    if !stage_off("dissolve") {
        let normal = |p: V3| unit(gradient(&distance, p, size * 1e-2));
        let sharp = curved_borders(&v, &triangles, &patch, size, &normal, &on_surface);
        let (joined, left) = dissolve(&v, &triangles, &labels, &mut patch, size, &sharp);
        note(&format!("  {joined} patches of two corners joined across a flat border, {left} left"));
    }
    prov::mirror("dissolve", &v, &triangles, &labels, &patch, size, None, note);
    cancelled()?;
    // All the cutting comes before any folding, the large cuts first: patches cut into squarer pieces, then the poor ones
    // split, then the strips.
    let low = v.iter().fold([f64::MAX; 3], |m, p| [0, 1, 2].map(|k| m[k].min(p[k])));
    let high = v.iter().fold([f64::MIN; 3], |m, p| [0, 1, 2].map(|k| m[k].max(p[k])));
    let target = o.edge.unwrap_or_else(|| len(sub(high, low)) / o.quads);
    // GEODE_LAYOUT_CHUNK: the side wanted, in quads; 0 leaves the patches as they are.
    if o.chunk > 0.0 {
        let near = |p: V3| distance(p);
        (v, triangles, labels, patch) = chunks(v, triangles, labels, patch, size, target, o.chunk * target, &near, &on_surface, note);
        cancelled()?;
    }
    progress(450);
    let edges = edges_of(&triangles);
    let layout = Layout::new(&v, &triangles, &edges, size);
    let report = |layout: &Layout, patch: &[u32], what: &str| {
        let mut members: HashMap<u32, Vec<usize>> = HashMap::default();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let (mut good, mut area, mut not_disk, mut wrong) = (0, 0, 0, BTreeMap::<usize, usize>::new());
        for faces in members.values() {
            match layout.corners(patch, faces) {
                Some(c) if (3..=6).contains(&c) => {
                    good += 1;
                    area += faces.len();
                }
                Some(c) => *wrong.entry(c).or_default() += 1,
                None => not_disk += 1,
            }
        }
        note(&format!("{what}: {} patches; {good} usable (disk, 3 to 6 corners) covering {:.1}% of the surface; {not_disk} not disks; disks by wrong corner count {wrong:?}", members.len(), 100.0 * area as f64 / patch.len() as f64));
    };
    report(&layout, &patch, "before splitting");
    if o.show_bad {
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        for faces in members.values() {
            let c = layout.corners(&patch, faces);
            if c.is_some_and(|c| (3..=6).contains(&c)) {
                continue;
            }
            let middle = mul(faces.iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / faces.len() as f64);
            let kinds: BTreeSet<_> = faces.iter().map(|&i| (labels[i].1, labels[i].2)).collect();
            let loops: Vec<usize> = layout.loops(&patch, faces).iter().map(Vec::len).collect();
            note(&format!("    bad: corners {c:?}, loops {loops:?}, {} triangles at {middle:.2?}, (shape, face) {:?}", faces.len(), kinds.iter().take(5).collect::<Vec<_>>()));
        }
    }
    // Cut what is not usable by a plane across one of its owner's axes, through a hole or through its middle.
    let centre = |i: usize| mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
    let mut next = patch.iter().copied().max().map_or(0, |m| m + 1);
    let mut queue: Vec<u32> = patch.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
    // (layer, shape, axis, where along it, the side of the plane each patch of the split is on)
    let mut planes: Vec<(usize, usize, usize, f64, HashMap<u32, bool>)> = Vec::new();
    while let Some(id) = queue.pop().filter(|_| !o.no_split && !stage_off("split")) {
        cancelled()?;
        let faces: Vec<usize> = (0..patch.len()).filter(|&i| patch[i] == id).collect();
        if faces.len() < 100 || layout.corners(&patch, &faces).is_some_and(|c| (3..=6).contains(&c)) {
            continue;
        }
        // With neck cuts the planes only part what is no disk or has too few corners; the shape decides the rest.
        if neck::on() && layout.corners(&patch, &faces).is_some_and(|c| c >= 3) {
            continue;
        }
        // A flat patch of seven corners or more goes whole to the searched filler, which cuts it itself when it cannot
        // take it (`Quads::cut`).
        if o.tile_fill && !stage_off("whole7") && layout.corners(&patch, &faces).is_some_and(|c| c >= 7) && flat_patch(&v, &triangles, &faces) {
            continue;
        }
        let (l, n, _, _) = labels[faces[0]];
        let (field, shapes) = &layers[l];
        let local = |p: V3| shapes.get(n).map_or(p, |s| into_frame(&s.frame, sub(field.to_assembly(p), s.centre)));
        let at: Vec<V3> = faces.iter().map(|&i| local(centre(i))).collect();
        let holes: Vec<V3> = layout.loops(&patch, &faces).iter().map(|l| local(mul(l.iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / l.len() as f64))).collect();
        let mut best: Option<((usize, usize, usize), Vec<(usize, u32)>, usize, f64, HashMap<u32, bool>)> = None;
        for k in 0..3 {
            let mut values: Vec<f64> = at.iter().map(|p| p[k]).collect();
            values.sort_by(f64::total_cmp);
            // The middle of an even count is between its two middle values, so that a flipped axis finds the same plane.
            let mut cuts = vec![if values.len() % 2 == 0 { (values[values.len() / 2 - 1] + values[values.len() / 2]) / 2.0 } else { values[values.len() / 2] }];
            if holes.len() > 1 {
                cuts.extend(holes.iter().map(|h| h[k]));
            }
            for cut in cuts {
                let mut trial = patch.clone();
                let side: HashMap<usize, bool> = faces.iter().zip(&at).map(|(&i, p)| (i, p[k] > cut)).collect();
                let pieces = layout.components(&faces, &side);
                if pieces.len() < 2 {
                    continue;
                }
                for (j, piece) in pieces.iter().enumerate() {
                    piece.iter().for_each(|&i| trial[i] = next + j as u32);
                }
                let (mut slivers, mut bad) = (0, 0);
                for piece in &pieces {
                    slivers += (piece.len() < 100) as usize;
                    if !layout.corners(&trial, piece).is_some_and(|c| (3..=6).contains(&c)) {
                        bad += piece.len();
                    }
                }
                let score = (slivers, bad, pieces.len());
                // Equal scores: the cut nearest the shape's middle, then the lower axis.
                let nearer = best.as_ref().is_some_and(|b| score == b.0 && steps(cut.abs(), 0.5 * size) < steps(b.3.abs(), 0.5 * size));
                if best.as_ref().is_none_or(|b| score < b.0) || nearer {
                    let sides = pieces.iter().map(|p| (trial[p[0]], side[&p[0]])).collect();
                    best = Some((score, faces.iter().map(|&i| (i, trial[i])).collect(), k, cut, sides));
                }
            }
        }
        if let Some((score, moves, k, cut, sides)) = best {
            moves.iter().for_each(|&(i, p)| patch[i] = p);
            prov::born(next..next + score.2 as u32, "split", id);
            queue.extend(next..next + score.2 as u32);
            next += score.2 as u32;
            // A patch of an earlier split that is split again: its pieces stay on its side of that plane.
            for plane in &mut planes {
                if let Some(side) = plane.4.remove(&id) {
                    plane.4.extend(sides.keys().map(|&p| (p, side)));
                }
            }
            planes.push((l, n, k, cut, sides));
        }
    }
    report(&layout, &patch, "after splitting");
    lap("to split patches by planes");
    let (mut v, mut triangles, mut labels) = (v, triangles, labels);
    // Where the dense mesh touches itself (an edge on three triangles or more) borders are hard to trace: left alone.
    let pinched: HashSet<u32> = edges_of(&triangles).iter().filter(|(_, faces)| faces.len() > 2).flat_map(|(&(a, b), _)| [a, b]).collect();
    let mut ragged = 0;
    for (l, n, k, cut, sides) in &planes {
        cancelled()?;
        let (field, shapes) = &layers[*l];
        let value = |p: V3| shapes.get(*n).map_or(p, |s| into_frame(&s.frame, sub(field.to_assembly(p), s.centre)))[*k] - cut;
        ragged += !straighten(&mut v, &mut triangles, &mut labels, &mut patch, sides, &value, 0.1 * size, &on_surface, &pinched) as usize;
    }
    note(&format!("  {} of {} split borders straightened", planes.len() - ragged, planes.len()));
    lap("to straighten the split borders");
    if neck::on() {
        let normal = |p: V3| unit(gradient(&distance, p, size * 1e-2));
        neck::neck_cuts(&mut v, &mut triangles, &mut labels, &mut patch, size, target, &normal, &on_surface, note);
        lap("to cut patches at their necks");
    }
    prov::mirror("split", &v, &triangles, &labels, &patch, size, None, note);
    if o.strips && !stage_off("strips") {
        strips(&mut v, &mut triangles, &mut labels, &mut patch, size, &on_surface, note);
        cancelled()?;
    }
    prov::mirror("strips", &v, &triangles, &labels, &patch, size, None, note);
    progress(650);
    // Borders on sharp bends are marked now, and folding leaves them standing.
    let normal = |p: V3| unit(gradient(&distance, p, size * 1e-2));
    let mut curved = curved_borders(&v, &triangles, &patch, size, &normal, &on_surface);
    lap("to mark the curved borders");
    let wide = o.thin * size;
    note(&format!("  fine triangles {size:.5} across: merge narrower {} = {wide:.5} units", o.thin));
    let (folded, left) = if stage_off("fold") { (0, 0) } else { fold(&v, &triangles, Some(&labels), true, &mut patch, wide, &curved, Some(size), None) };
    note(&format!("  {folded} thin patches folded into neighbours, {left} left (only thin neighbours, or sharp borders)"));
    // A wall narrower than half a quad and than the fold width (the side of a shallow relief, a slit between reliefs, when
    // the quads are only a few proxy triangles long) cannot hold a row of quads of its own: it folds into a neighbour
    // across a sharp border and a label change too. Wider walls (a sheet's rim at a large edge) keep their borders, and so
    // does the band along a rounded edge (its two neighbours meet square): the quads keep its loop.
    // Off by default (GEODE_FOLD_NARROW=1 turns it on): it cuts the Outfit's crossings 498 -> 291, but moves Boat01's
    // fills around so that its crossings rise 98 -> 109 even with the facing refusal (night-1208 log).
    if std::env::var("GEODE_FOLD_NARROW").is_ok_and(|s| s == "1") {
        let standing = edge_bands(&v, &triangles, &patch);
        let (narrow, _) = fold(&v, &triangles, None, true, &mut patch, (0.5 * target).min(wide), &standing, Some(size), Some(NARROW_FACING));
        note(&format!("  {narrow} walls narrower than half a quad folded across their sharp borders"));
    }
    // Patches narrower than a share of the quad edge join a neighbour across a label border too (never across a sharp
    // one): a strip that holds only a row of squashed quads.
    let narrow_edges = super::knob("GEODE_FOLD_EDGE", 0.0);
    if narrow_edges > 0.0 && !stage_off("fold") && !stage_off("prefold") {
        let (narrow, left) = fold(&v, &triangles, Some(&labels), super::knob("GEODE_FOLD_STRICT", 0.0) > 0.5, &mut patch, narrow_edges * target, &curved, Some(size), Some(super::knob("GEODE_FOLD_FACING", NARROW_FACING)));
        note(&format!("  {narrow} patches narrower than {narrow_edges} edge folded into neighbours, {left} left"));
    }
    lap("to fold thin patches");
    prov::mirror("fold", &v, &triangles, &labels, &patch, size, None, note);
    cancelled()?;
    let (absorbed, few) = if stage_off("absorb") { (0, 0) } else { absorb(&v, &triangles, &mut patch, size, &curved) };
    note(&format!("  {absorbed} patches of two corners or fewer joined into a neighbour, {few} left"));
    lap("to absorb patches of two corners");
    prov::mirror("absorb", &v, &triangles, &labels, &patch, size, None, note);
    cancelled()?;
    // Off by default (GEODE_RING_CUT=1 turns it on): on the Outfit as saved 2026-12-08 20:18 it closes the 84 open edges
    // but its rings are bands under a fifth of a quad wide where two layers interleave, and the strips fill tangled
    // (crossing 1125 -> 1491, flipped 350 -> 442); 8 patches of 0-1 corners stay unfilled either way.
    if std::env::var("GEODE_RING_CUT").is_ok_and(|s| s == "1") {
        let (rings, joined) = cut_rings(&v, &triangles, &mut patch, size, target);
        if rings + joined > 0 {
            note(&format!("  ring patches: {rings} cut across in two, {joined} narrow round a small island took it in"));
            // Patches of two corners or fewer that only had a ring beside them can join a piece of it now.
            let (absorbed, few) = absorb(&v, &triangles, &mut patch, size, &curved);
            note(&format!("  then {absorbed} patches of two corners or fewer joined into a neighbour, {few} left"));
        }
    }
    if !stage_off("points") {
        let parted = part_pinched_points(&mut v, &mut triangles, &patch, size);
        if parted > 0 {
            note(&format!("  {parted} points where a patch touches itself parted"));
        }
    }
    let twisted = if stage_off("twisted") { 0 } else { dissolve_twisted(&v, &triangles, &mut patch, size, 400) };
    if twisted > 0 {
        note(&format!("  {twisted} small patches that are no disk given to their neighbours"));
    }
    let mut bent = 0;
    // A point in the frame of a label's shape copy, for cuts along the shape's own lines.
    let owner = |l: Label, p: V3| -> Option<V3> {
        let (field, shapes) = layers.get(l.0)?;
        shapes.get(l.1).map(|s| into_frame(&s.frame, sub(field.to_assembly(p), s.centre)))
    };
    let (mut corners_of, mut cut, mut uncut) = four_corners(&mut v, &mut triangles, &mut labels, &mut patch, &mut curved, size, o.tile_fill.then_some(&mut bent), &normal, &on_surface, &owner);
    // Seven corners and more are cut in two, which can leave five or six: cut again until nothing is cut.
    // The cuts can leave strips narrower than the fold allows (a cut from a bend beside a thin bridge): they fold too, and
    // what they join is cut again.
    let mut fresh = cut;
    for _ in 0..3 {
        let mut last = fresh;
        for _ in 0..8 {
            if last == 0 {
                break;
            }
            let again;
            (corners_of, again, uncut) = four_corners(&mut v, &mut triangles, &mut labels, &mut patch, &mut curved, size, o.tile_fill.then_some(&mut bent), &normal, &on_surface, &owner);
            cut += again;
            last = again;
        }
        if narrow_edges <= 0.0 || stage_off("fold") || stage_off("refold") {
            break;
        }
        let (narrow, _) = fold(&v, &triangles, Some(&labels), super::knob("GEODE_FOLD_STRICT", 0.0) > 0.5, &mut patch, narrow_edges * target, &curved, Some(size), Some(super::knob("GEODE_FOLD_FACING", NARROW_FACING)));
        if narrow == 0 {
            break;
        }
        note(&format!("  {narrow} patches the cuts left narrower than {narrow_edges} edge folded into neighbours"));
        let again;
        (corners_of, again, uncut) = four_corners(&mut v, &mut triangles, &mut labels, &mut patch, &mut curved, size, o.tile_fill.then_some(&mut bent), &normal, &on_surface, &owner);
        cut += again;
        fresh = again;
    }
    note(&format!("  {cut} patches with 5 or 6 corners cut in two, {uncut} could not be"));
    lap("to cut patches of five and six corners");
    prov::mirror("final", &v, &triangles, &labels, &patch, size, Some(&corners_of), note);
    prov::borders(&v, &triangles, &labels, &patch, target, note);
    if o.tile_fill {
        note(&format!("TILEFILL_CUT curved_cut={bent}"));
    }
    // Not for `patches_only` (the Composer's preview and its parity tests read the labels as built, before this pass).
    if !o.patches_only {
        let tile_normal = |p: V3| unit(gradient(&distance, p, target * 1e-3));
        let off = |p: V3| distance(p).map_or(0.0, f64::abs) / target;
        let setup = merge::Setup { size, target, tris: o.tris, tile_fill: o.tile_fill, rounds: o.rounds, relax_rounds: o.relax_rounds, project: &on_surface, normal: &tile_normal, off: &off };
        let n = merge::merge_cuts(&v, &triangles, &labels, &mut patch, &curved, &mut corners_of, &setup);
        note(&format!("  {n} patches merged across cuts inside one face ({} patches left)", patch.iter().collect::<BTreeSet<_>>().len()));
        lap("to merge patches");
        prov::mirror("merge", &v, &triangles, &labels, &patch, size, Some(&corners_of), note);
    }
    if o.join {
        let joined = join_poor(&v, &triangles, &mut patch, size, target, &curved, &mut corners_of);
        note(&format!("  {joined} poorly shaped patches joined into a neighbour"));
    }
    curved.sort_unstable();
    if o.diagnose {
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let face = |i: usize| (labels[i].0, labels[i].1, labels[i].2);
        for (&id, faces) in &members {
            let Some(corners) = corners_of.get(&id) else { continue };
            let border = layout.loops(&patch, faces).remove(0);
            let n = border.len();
            let at: Vec<usize> = (0..n).filter(|&i| corners.contains(&border[i])).collect();
            let k = at.len();
            if k == 0 {
                continue;
            }
            let (mut lens, mut real) = (Vec::new(), Vec::new());
            for i in 0..k {
                let (mut length, mut real_length) = (0.0, 0.0);
                for j in at[i]..at[i] + (at[(i + 1) % k] + n - at[i]) % n {
                    let (a, b) = (border[j % n], border[(j + 1) % n]);
                    let step = len(sub(v[a as usize], v[b as usize]));
                    length += step;
                    if let Some(f) = edges.get(&(a.min(b), a.max(b))) {
                        if f.len() != 2 || face(f[0]) != face(f[1]) {
                            real_length += step;
                        }
                    }
                }
                lens.push(length / size);
                real.push(real_length / f64::max(length, 1e-12));
            }
            let middle = mul(faces.iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / faces.len() as f64);
            let kinds: BTreeSet<_> = faces.iter().map(|&i| (labels[i].1, labels[i].2)).collect();
            let outline = Outline::of(&layout, &v, &patch, faces, size);
            eprintln!("DIAG patch={id} sides={k} tris={} lens={:.1?} real={:.1?} at={:.2?} angles={:.0?} bad={:.2} kinds={:?}", faces.len(), lens, real, middle, outline.as_ref().map(|o| o.angles.clone()).unwrap_or_default(), outline.map_or(0.0, |o| o.expected_bad()), kinds.iter().take(4).collect::<Vec<_>>());
        }
    }
    cancelled()?;
    if o.patches_only {
        let patches = patch.iter().collect::<BTreeSet<_>>().len();
        return Ok(Some(Patched { v, triangles, patch, done: HashSet::default(), patches, positions: Vec::new(), faces: Vec::new(), quads: 0, target, corner: 0.0, bad: 0.0, size, curved, corners: corners_of, spans: Vec::new(), face_patch: Vec::new() }));
    }
    let edges = edges_of(&triangles);
    if o.simple > 0 {
        let low = v.iter().fold([f64::MAX; 3], |m, p| [0, 1, 2].map(|k| m[k].min(p[k])));
        let high = v.iter().fold([f64::MIN; 3], |m, p| [0, 1, 2].map(|k| m[k].max(p[k])));
        let target = o.edge.unwrap_or_else(|| len(sub(high, low)) / o.quads);
        let list: Vec<_> = edges.iter().map(|(&e, f)| (e, f.clone())).collect::<BTreeMap<_, _>>().into_iter().collect();
        let layout = Layout::new(&v, &triangles, &edges, size);
        super::simple::merge(&layout, &labels, &mut patch, &list, &v);
        report(&layout, &patch, "after joining our own cuts");
        let shape = |l: Label| layers[l.0].1.get(l.1).cloned();
        let (positions, faces, filled, patch) = super::simple::fill(&v, &triangles, &labels, &patch, size, target, o.simple, &shape, &|l, p| layers[l].0.to_assembly(p), &on_surface, note);
        let (quads, mut faces_all): (usize, Vec<Vec<u32>>) = (faces.iter().filter(|f| f.len() == 4).count(), faces);
        faces_all.sort_by_key(|f| f.len() != 4);
        let (mut off, mut bad) = (0.0, 0);
        for f in &faces_all[..quads] {
            let a = [0, 1, 2, 3].map(|k| {
                let [p, n, b] = [k, k + 1, k + 3].map(|j| positions[f[j % 4] as usize]);
                dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees()
            });
            off += a.iter().map(|x| (x - 90.0).abs()).sum::<f64>() / 4.0;
            bad += a.iter().any(|&x| !(30.0..=150.0).contains(&x)) as usize;
        }
        let patches = patch.iter().collect::<BTreeSet<_>>().len();
        let (corner, bad) = (off / quads.max(1) as f64, 100.0 * bad as f64 / quads.max(1) as f64);
        return Ok(Some(Patched { v: v.clone(), triangles: triangles.clone(), patch, done: filled.into_iter().collect(), patches, positions, faces: faces_all, quads, target, corner, bad, size, curved: Vec::new(), corners: corners_of, spans: Vec::new(), face_patch: Vec::new() }));
    }
    cancelled()?;
    let edges = edges_of(&triangles);
    let layout = Layout::new(&v, &triangles, &edges, size);
    // Quads: borders become arcs between the points where three or more patches meet.
    let members: BTreeMap<u32, Vec<usize>> = members_of(&patch);
    let Traced { arcs, shapes, ids, whole, mut bends } = trace_arcs(&v, &triangles, &layout, &patch, &members, &corners_of, o.tile_fill);
    lap("to trace the arcs of the patches");
    if o.tile_fill {
        bends.sort_by(f64::total_cmp);
        note(&format!("TILEFILL_BEND five_plus={} flat={} bends={bends:.0?}", bends.len(), bends.iter().filter(|&&b| b <= FLAT_ANGLE).count()));
    }
    // While a patch is filled, its new points go to its own triangles, so that none lands on the far side of a thin
    // wall.
    let own: Vec<Vec<usize>> = ids.iter().map(|id| members[id].clone()).collect();
    // The proxy's points by cells one triangle side wide, with the patches they belong to: a point the projection put
    // on a wall is on its own patch's side of a sheet when a point of that patch is within a triangle side.
    let cell = |p: V3| p.map(|x| (x / size).floor() as i64);
    let mut by_cell: HashMap<[i64; 3], Vec<(u32, u32)>> = HashMap::default();
    for (i, t) in triangles.iter().enumerate() {
        for &k in t {
            let list = by_cell.entry(cell(v[k as usize])).or_default();
            if !list.contains(&(k, patch[i])) {
                list.push((k, patch[i]));
            }
        }
    }
    // Points by the border may lie over a neighbour: that is no wall. The far side of a sheet is not a neighbour.
    let mut next_to: HashMap<u32, HashSet<u32>> = HashMap::default();
    for faces in edges.values().filter(|f| f.len() == 2 && patch[f[0]] != patch[f[1]]) {
        next_to.entry(patch[faces[0]]).or_default().insert(patch[faces[1]]);
        next_to.entry(patch[faces[1]]).or_default().insert(patch[faces[0]]);
    }
    // A neighbour can also be the far side (where a sheet's rim was too thin to keep): its points then face away from the
    // patch's own points close by.
    let mut point_normal = vec![[0.0; 3]; v.len()];
    for t in &triangles {
        let n = cross(sub(v[t[1] as usize], v[t[0] as usize]), sub(v[t[2] as usize], v[t[0] as usize]));
        t.iter().for_each(|&k| point_normal[k as usize] = add(point_normal[k as usize], n));
    }
    let near_own = |p: V3, id: u32| {
        let c = cell(p);
        let map = &by_cell;
        let cells = || (0..27).filter_map(move |n| map.get(&[c[0] + n % 3 - 1, c[1] + n / 3 % 3 - 1, c[2] + n / 9 - 1])).flatten();
        let close = |k: u32| len(sub(v[k as usize], p)) < size;
        if cells().any(|&(k, q)| q == id && close(k)) {
            return true;
        }
        let around: Vec<(u32, u32)> = cells().copied().collect();
        let neighbour = |q: u32| next_to.get(&id).is_some_and(|n| n.contains(&q));
        around.iter().filter(|&&(k, q)| neighbour(q) && close(k)).any(|&(k, _)| {
            around.iter().any(|&(o, q)| q == id && dot(unit(point_normal[k as usize]), unit(point_normal[o as usize])) > -0.5)
        })
    };
    let to_patch = |p: V3| {
        let there = on_surface(p);
        // A short way to the surface that ends by the patch's own points has not crossed a wall: next to a sheet thinner
        // than the patch's sag the nearest surface can be the far side, however short the way.
        let Some(faces) = own.get(super::patch_now()).filter(|_| len(sub(there, p)) > 0.1 * target || !near_own(there, ids[super::patch_now()])) else { return there };
        let near = faces.iter().map(|&i| {
            let [a, b, c] = triangles[i].map(|k| v[k as usize]);
            on_triangle(p, a, b, c)
        }).min_by(|x, y| len(sub(*x, p)).total_cmp(&len(sub(*y, p)))).unwrap_or(p);
        let snapped = on_surface(near);
        if len(sub(snapped, near)) < 0.2 * target { snapped } else { near }
    };
    // The dense mesh pinches where parts touch or are thinner than its cells (edges on four triangles), and a patch
    // border through such a place does not walk round.
    if arcs.iter().any(|arc| arc.windows(2).any(|w| !edges.contains_key(&(w[0].min(w[1]), w[0].max(w[1]))))) {
        return Err("shape patches cannot trace the borders between patches on this shape: parts of it touch, or are too thin for the sampling. Use Field-aligned, or thicken or separate those parts (another edge value is unlikely to help)".into());
    }
    if arcs.is_empty() {
        return Err("shape patches found no borders between patches on this shape".into());
    }
    // A border is real where the owning shape or its face changes; the others are only our own cuts.
    let real: Vec<bool> = arcs.iter().map(|arc| arc.windows(2).any(|w| {
        let faces = &edges[&(w[0].min(w[1]), w[0].max(w[1]))];
        let face = |i: usize| (labels[i].0, labels[i].1, labels[i].2);
        faces.len() != 2 || face(faces[0]) != face(faces[1])
    })).collect();
    // Arcs far shorter than a quad would still get two segments each and crowd their neighbours: where two junctions
    // lie that close, they become one point.
    let shortest = (2.0 * size).max(super::knob("GEODE_JOIN_EDGE", 0.0) * target);
    let (fill_arcs, fill_shapes) = if stage_off("junctions") { (arcs.clone(), shapes.clone()) } else { merge_close_junctions(&v, &arcs, &shapes, shortest, note) };
    lap("to check and join the arcs");
    let tile_normal = |p: V3| unit(gradient(&distance, p, target * 1e-3));
    // The borders are placed with no patch (`patch_now`): the smoothing of an earlier run leaves this thread's patch set,
    // and the next run then snapped its border points into that patch (box.sdf at 0.1: 864, 752, 735 quads in one process).
    super::set_patch(usize::MAX);
    // The cap of a mirror plane (most of its triangles lie in the plane) is dropped when the half is mirrored: no quads.
    let skip: Vec<bool> = ids.iter().map(|id| {
        let faces = &members[id];
        let flat = faces.iter().filter(|&&i| o.mirror.iter().any(|&(axis, c)| triangles[i].iter().all(|&a| (v[a as usize][axis] - c).abs() < 0.25 * target))).count();
        !o.mirror.is_empty() && !stage_off("cap") && 2 * flat > faces.len()
    }).collect();
    if skip.iter().any(|&s| s) {
        note(&format!("  {} cap patches of the mirror planes left unfilled", skip.iter().filter(|&&s| s).count()));
    }
    // The searched filler's time and memory grow steeply with the border: a larger flat patch is filled the usual way
    // (Scifi Panel Shapes 02 at 0.1: patches of 200 to 275 border points took minutes each, and one ran out of memory).
    let arc_length = |a: usize| fill_arcs[a].windows(2).map(|w| len(sub(v[w[1] as usize], v[w[0] as usize]))).sum::<f64>();
    let searchable = |shape: &fill::Patch| shape.iter().flatten().map(|&(a, _)| arc_length(a)).sum::<f64>() / target <= SEARCH_MOST;
    let whole: Vec<bool> = whole.iter().zip(&fill_shapes).map(|(&w, shape)| w && (stage_off("search_most") || searchable(shape))).collect();
    let (mut quads, filled) = fill::fill(&v, &fill_arcs, &fill_shapes, target, o.tris, &to_patch, o.tile_fill.then_some(&tile_normal as &(dyn Fn(V3) -> V3 + Sync)), &whole, &skip, &|p| super::set_patch(p), note);
    cancelled()?;
    if let Ok(dir) = std::env::var("GEODE_BANK") {
        // The patch bank (bank.rs): each patch's border as the filler got it, for refilling patches alone.
        let sdf = std::env::var("GEODE_SDF").unwrap_or_default();
        let stem = std::path::Path::new(&sdf).file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned());
        let edge = std::env::var("GEODE_LAYOUT_EDGE").unwrap_or_default();
        let entries = ids.iter().zip(&fill_shapes).enumerate().map(|(i, (&id, patch))| {
            let sides = patch.iter().map(|side| {
                let mut points: Vec<u32> = Vec::new();
                for &(a, back) in side {
                    let mut run = quads.arcs[a].clone();
                    if back {
                        run.reverse();
                    }
                    points.pop();
                    points.extend(run);
                }
                points.iter().map(|&j| quads.positions[j as usize]).collect()
            }).collect();
            let (first, end, way) = quads.spans[i];
            super::bank::Entry { id, whole: whole.get(i).copied().unwrap_or(false), sides, truth_quads: end - first, truth_way: way }
        }).collect();
        super::bank::Bank { sdf, size, target, tris: o.tris, entries }.write(&std::path::Path::new(&dir).join(format!("{stem}_{edge}.bank")));
        if std::env::var_os("GEODE_BANK_STOP").is_some() {
            return Ok(None);
        }
    }
    progress(800);
    {
        // Border spacing: segment length over target, per arc that some patch uses.
        let used: HashSet<usize> = fill_shapes.iter().flatten().flatten().map(|&(a, _)| a).collect();
        let (mut low, mut high, mut sum, mut count, mut odd) = (f64::MAX, 0.0f64, 0.0, 0usize, 0usize);
        let (mut arc_low, mut arc_high) = (f64::MAX, 0.0f64);
        for &a in &used {
            let points = &quads.arcs[a];
            odd += (points.len() % 2 == 0) as usize;
            let lengths: Vec<f64> = points.windows(2).map(|w| len(sub(quads.positions[w[0] as usize], quads.positions[w[1] as usize])) / target).collect();
            let mean = lengths.iter().sum::<f64>() / lengths.len() as f64;
            arc_low = arc_low.min(mean);
            arc_high = arc_high.max(mean);
            for l in lengths {
                low = low.min(l);
                high = high.max(l);
                sum += l;
                count += 1;
            }
        }
        if std::env::var_os("GEODE_DBG_PATCH").is_some() {
            let (mut four, mut matching, mut even_all) = (0, 0, 0);
            for (shape, id) in fill_shapes.iter().zip(&ids) {
                let counts: Vec<usize> = shape.iter().map(|side| side.iter().map(|&(a, _)| quads.arcs[a].len() - 1).sum()).collect();
                let arcs_per_side: Vec<usize> = shape.iter().map(Vec::len).collect();
                if counts.len() != 4 {
                    note(&format!("SIDES patch={id} sides={} counts={counts:?}", counts.len()));
                    continue;
                }
                four += 1;
                let same = counts[0] == counts[2] && counts[1] == counts[3];
                let even = counts.iter().all(|c| c % 2 == 0);
                matching += same as usize;
                even_all += even as usize;
                note(&format!("SIDES patch={id} counts={counts:?} arcs_per_side={arcs_per_side:?} opposite_match={same} all_even={even}"));
            }
            note(&format!("SIDESUM four_sided={four} opposite_match={matching} all_even={even_all}"));
        }
        note(&format!("BORDERS arcs={} even_point_counts={odd} segment/target min={low:.2} mean={:.2} max={high:.2}; per-arc mean min={arc_low:.2} max={arc_high:.2}", used.len(), sum / count.max(1) as f64));
        // How far arcs stray from the wanted spacing (arcs under two edges long are left out: they get two segments
        // whatever their length), and how many four-sided patches have unequal opposite sides.
        let (mut long, mut short, mut squares, mut weighed) = (0, 0, 0.0, 0usize);
        for &a in &used {
            let points = &quads.arcs[a];
            let length: f64 = points.windows(2).map(|w| len(sub(quads.positions[w[0] as usize], quads.positions[w[1] as usize]))).sum::<f64>() / target;
            if length < 2.0 {
                continue;
            }
            let ratio = length / (points.len() - 1) as f64;
            long += (ratio > 1.4) as usize;
            short += (ratio < 0.7) as usize;
            squares += (points.len() - 1) as f64 * ratio.ln().powi(2);
            weighed += points.len() - 1;
        }
        let (mut four, mut unequal) = (0, 0);
        for shape in &fill_shapes {
            if let [a, b, c, d] = shape.iter().map(|side| side.iter().map(|&(x, _)| quads.arcs[x].len() - 1).sum::<usize>()).collect::<Vec<_>>()[..] {
                four += 1;
                unequal += (a != c || b != d) as usize;
            }
        }
        note(&format!("SPACING long_arcs={long} short_arcs={short} log_sd={:.3} four_sided={four} unequal_opposite={unequal}", (squares / weighed.max(1) as f64).sqrt()));
    }
    // Every patch border is kept: the quads are smoothed inside each patch only.
    let pins = |quads: &fill::Quads| {
        let mut pinned = vec![false; quads.positions.len()];
        quads.arcs.iter().flatten().for_each(|&p| pinned[p as usize] = true);
        pinned
    };
    let pinned = pins(&quads);
    note(&format!("  {} of {} arcs are real borders", real.iter().filter(|r| **r).count(), arcs.len()));
    // Corner angles: mean distance from a right angle, and the share of quads with a corner under 30 or over 150.
    let angles = |q: &fill::Quads| {
        let (mut off, mut bad) = (0.0, 0);
        for f in &q.quads {
            let a = [0, 1, 2, 3].map(|k| {
                let [p, n, b] = [k, k + 1, k + 3].map(|j| q.positions[f[j % 4] as usize]);
                dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees()
            });
            off += a.iter().map(|x| (x - 90.0).abs()).sum::<f64>() / 4.0;
            bad += a.iter().any(|&x| !(30.0..=150.0).contains(&x)) as usize;
        }
        let count = q.quads.len().max(1) as f64;
        (off / count, 100.0 * bad as f64 / count)
    };
    let (off, bad) = angles(&quads);
    note(&format!("  before smoothing: {off:.1} degrees from square on average, {bad:.1}% bad quads"));
    let rounds = o.rounds;
    // Border points never move: smoothing only relaxes the inside of each patch.
    lap("to measure the quads before smoothing");
    quads.smooth(&pinned, &[], rounds, false, &|p| unit(gradient(&distance, p, target * 1e-3)), &|p| distance(p).map_or(0.0, f64::abs) / target, &|p| super::set_patch(p));
    lap("to smooth (and repair)");
    note(&format!("  {}", quads.irregular_report()));
    let pinned = pins(&quads);
    let stats = |q: &fill::Quads| {
        // Per patch: mean and worst corner deviation from 90 degrees, and mean and worst edge length ratio of a quad.
        let (mut mean_off, mut max_off, mut mean_ratio, mut max_ratio, mut patches) = (0.0, 0.0f64, 0.0, 0.0f64, 0usize);
        for &(first, end, _) in &q.spans {
            if end <= first {
                continue;
            }
            let (mut sum, mut worst, mut ratio_sum, mut ratio_worst) = (0.0, 0.0f64, 0.0, 0.0f64);
            for f in &q.quads[first..end] {
                let corners = f.map(|j| q.positions[j as usize]);
                for k in 0..4 {
                    let [p, n, b] = [k, k + 1, k + 3].map(|j| corners[j % 4]);
                    let a = dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees();
                    sum += (a - 90.0).abs() / 4.0;
                    worst = worst.max((a - 90.0).abs());
                }
                let lengths = [0, 1, 2, 3].map(|k| len(sub(corners[(k + 1) % 4], corners[k])));
                let ratio = lengths.iter().cloned().fold(0.0, f64::max) / lengths.iter().cloned().fold(f64::MAX, f64::min).max(1e-12);
                ratio_sum += ratio;
                ratio_worst = ratio_worst.max(ratio);
            }
            let count = (end - first) as f64;
            mean_off += sum / count;
            max_off = max_off.max(worst);
            mean_ratio += ratio_sum / count;
            max_ratio = max_ratio.max(ratio_worst);
            patches += 1;
        }
        let patches_f = patches.max(1) as f64;
        // The quads with no border point at all: only they are free to change shape.
        let (mut inner_off, mut inner_ratio, mut inner_count) = (0.0, 0.0, 0usize);
        for f in q.quads.iter().filter(|f| f.iter().all(|&j| !pinned[j as usize])) {
            let corners = f.map(|j| q.positions[j as usize]);
            for k in 0..4 {
                let [p, n, b] = [k, k + 1, k + 3].map(|j| corners[j % 4]);
                inner_off += (dot(unit(sub(n, p)), unit(sub(b, p))).clamp(-1.0, 1.0).acos().to_degrees() - 90.0).abs() / 4.0;
            }
            let lengths = [0, 1, 2, 3].map(|k| len(sub(corners[(k + 1) % 4], corners[k])));
            inner_ratio += lengths.iter().cloned().fold(0.0, f64::max) / lengths.iter().cloned().fold(f64::MAX, f64::min).max(1e-12);
            inner_count += 1;
        }
        let inner = inner_count.max(1) as f64;
        format!("per patch: corner deviation mean {:.2} max {max_off:.1} degrees, edge ratio mean {:.3} max {max_ratio:.2}; {inner_count} quads without a border point: deviation {:.2}, edge ratio {:.3}", mean_off / patches_f, mean_ratio / patches_f, inner_off / inner, inner_ratio / inner)
    };
    note(&format!("  before relaxing the patches: {}", stats(&quads)));
    let relaxed = if o.relax_rounds > 0 { quads.relax_patches(&pinned, o.relax_rounds, &|p| unit(gradient(&distance, p, target * 1e-3)), &|p| distance(p).map_or(0.0, f64::abs) / target, &|p| super::set_patch(p)) } else { 0 };
    lap("to relax the inside of the patches");
    // GEODE_PATCH_SHAPE=file.csv: each patch's shape (area, border length, P²/4πA, corners, turning beyond a full turn)
    // beside how it filled, to see whether the shape tells the patches that fill badly.
    if let Ok(path) = std::env::var("GEODE_PATCH_SHAPE") {
        let mut rows = vec!["patch,sides,quads,area,perimeter,ratio,turning,bad,deviation,way".to_string()];
        for (i, shape) in fill_shapes.iter().enumerate() {
            let Some(&(first, end, way)) = quads.spans.get(i) else { continue };
            let mut ring: Vec<V3> = Vec::new();
            for &(a, back) in shape.iter().flatten() {
                let mut run: Vec<V3> = quads.arcs[a].iter().map(|&j| quads.positions[j as usize]).collect();
                if back {
                    run.reverse();
                }
                run.pop();
                ring.extend(run);
            }
            let n = ring.len();
            if n < 3 {
                continue;
            }
            let perimeter: f64 = (0..n).map(|k| len(sub(ring[(k + 1) % n], ring[k]))).sum();
            let turning: f64 = (0..n).map(|k| {
                let (a, b) = (sub(ring[k], ring[(k + n - 1) % n]), sub(ring[(k + 1) % n], ring[k]));
                dot(unit(a), unit(b)).clamp(-1.0, 1.0).acos()
            }).sum::<f64>().to_degrees() - 360.0;
            let mut area = 0.0;
            let (mut bad, mut deviation) = (0usize, 0.0);
            for f in &quads.quads[first..end] {
                let c = f.map(|j| quads.positions[j as usize]);
                area += 0.5 * (len(cross(sub(c[1], c[0]), sub(c[2], c[0]))) + len(cross(sub(c[2], c[0]), sub(c[3], c[0]))));
                let angles = [0, 1, 2, 3].map(|k| dot(unit(sub(c[(k + 1) % 4], c[k])), unit(sub(c[(k + 3) % 4], c[k]))).clamp(-1.0, 1.0).acos().to_degrees());
                bad += angles.iter().any(|&x| !(30.0..=150.0).contains(&x)) as usize;
                deviation += angles.iter().map(|x| (x - 90.0).abs()).sum::<f64>() / 4.0;
            }
            for (t, tri) in quads.triangles.iter().enumerate() {
                if quads.triangle_patch.get(t) == Some(&i) {
                    let c = tri.map(|j| quads.positions[j as usize]);
                    area += 0.5 * len(cross(sub(c[1], c[0]), sub(c[2], c[0])));
                }
            }
            let count = end - first;
            let ratio = perimeter * perimeter / (4.0 * std::f64::consts::PI * area.max(1e-12));
            rows.push(format!("{},{},{count},{area:.6},{perimeter:.6},{ratio:.3},{turning:.1},{bad},{:.2},{}", ids.get(i).copied().unwrap_or(u32::MAX), shape.len(), deviation / count.max(1) as f64, way.map_or(-1, |w| w as i64)));
        }
        if let Err(e) = std::fs::write(&path, rows.join("
")) {
            note(&format!("  could not write {path}: {e}"));
        }
    }
    note(&format!("  relaxed the inside of every patch in {relaxed} rounds: {}", stats(&quads)));
    // The relaxation above leaves squarer quads and straighter lines than straightening does, which only runs without it.
    let moves = quads.straighten(&pinned, if o.relax_rounds > 0 { 0 } else { 100 }, &|p| unit(gradient(&distance, p, target * 1e-3)), &|p| distance(p).map_or(0.0, f64::abs) / target, &|p| super::set_patch(p));
    lap("to straighten");
    note(&format!("  straightening moved points {moves} times: {}", stats(&quads)));
    let (off, bad) = angles(&quads);
    note(&format!("  after {rounds} rounds: {off:.1} degrees from square on average, {bad:.1}% bad quads"));
    // A cancelled smoothing stops where it is.
    cancelled()?;
    let mut done: HashSet<u32> = ids.iter().zip(&filled).filter(|(_, f)| **f).map(|(&p, _)| p).collect();
    let mut by_sides = BTreeMap::<usize, (usize, usize)>::new();
    shapes.iter().zip(&filled).for_each(|(s, &f)| {
        let e = by_sides.entry(s.len()).or_default();
        e.0 += f as usize;
        e.1 += 1;
    });
    let covered = patch.iter().filter(|p| done.contains(p)).count();
    let capped: HashSet<u32> = ids.iter().zip(&skip).filter(|(_, s)| **s).map(|(&id, _)| id).collect();
    let capped_triangles = patch.iter().filter(|p| capped.contains(p)).count();
    note(&format!("  filled {} of {} patches ({:.1}% of triangles) with {} quads, {} cap patches left out; filled/all by sides {by_sides:?}; {} arcs", done.len(), members.len() - capped.len(), 100.0 * covered as f64 / (patch.len() - capped_triangles).max(1) as f64, quads.quads.len(), capped.len(), arcs.len()));
    for (id, faces) in members.iter().filter(|(id, _)| !done.contains(id) && !capped.contains(id)) {
        let middle = mul(faces.iter().fold([0.0; 3], |m, &i| add(m, v[triangles[i][0] as usize])), 1.0 / faces.len() as f64);
        let kinds: BTreeSet<_> = faces.iter().map(|&i| labels[i]).collect();
        note(&format!("UNFILLED patch={id} tris={} corners={:?} loops={:?} at={middle:.3?} labels={kinds:?}", faces.len(), layout.corners(&patch, faces), layout.loops(&patch, faces).iter().map(Vec::len).collect::<Vec<_>>()));
    }
    let count = quads.quads.len();
    let spans: Vec<(u32, usize, usize, usize, Option<usize>)> = ids.iter().zip(&shapes).zip(&quads.spans).map(|((&id, sides), &(a, b, way))| (id, sides.len(), a, b, way)).collect();
    let faces: Vec<Vec<u32>> = quads.quads.iter().map(|q| q.to_vec()).chain(quads.triangles.iter().map(|t| t.to_vec())).collect();
    let patches = members.len();
    let mut face_patch = vec![u32::MAX; faces.len()];
    for &(id, _, first, end, _) in &spans {
        face_patch[first..end].fill(id);
    }
    for (t, triangle) in quads.triangles.iter().enumerate() {
        // A triangle takes the patch whose fill made it (`fill::Quads::triangle_patch`), else the one owning one of its points.
        let owner = quads.triangle_patch.get(t).copied().or_else(|| triangle.iter().filter_map(|&j| quads.owner.get(j as usize).copied()).find(|&o| o != usize::MAX));
        face_patch[count + t] = owner.and_then(|o| ids.get(o).copied()).unwrap_or(u32::MAX);
    }
    // A cap patch is its border as one face, for the mirroring to find and drop (`shape_patches_file_mirrored`).
    let (mut faces, mut face_patch) = (faces, face_patch);
    for (i, &id) in ids.iter().enumerate().filter(|&(i, _)| skip[i]) {
        let mut ring: Vec<u32> = Vec::new();
        for &(a, back) in fill_shapes[i].iter().flatten() {
            let mut run = quads.arcs[a].clone();
            if back {
                run.reverse();
            }
            ring.pop();
            ring.extend(run);
        }
        if ring.len() > 2 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() >= 3 {
            faces.push(ring);
            face_patch.push(id);
            done.insert(id);
        }
    }
    let positions = std::mem::take(&mut quads.positions);
    progress(1000);
    lap("after the last mark (borders, quads copied out)");
    Ok(Some(Patched { v, triangles, patch, done, patches, positions, faces, quads: count, target, corner: off, bad, size, curved: Vec::new(), corners: corners_of, spans, face_patch }))
}

/// Joins the two ends of every arc shorter than `shortest` into one point, so that no arc is forced to two segments over
/// a stretch that holds none. An arc is left alone when it is a whole side of a patch, or when joining would make a
/// patch touch itself. Returns the arcs with their ends moved to the joined points, and the patches' sides without the
/// dropped arcs; the arcs keep their numbers.
fn merge_close_junctions(v: &[V3], arcs: &[Vec<u32>], shapes: &[fill::Patch], shortest: f64, note: &dyn Fn(&str)) -> (Vec<Vec<u32>>, Vec<fill::Patch>) {
    fn find(rep: &mut HashMap<u32, u32>, a: u32) -> u32 {
        let mut r = a;
        while let Some(&n) = rep.get(&r) {
            r = n;
        }
        r
    }
    let length = |a: usize| arcs[a].windows(2).map(|w| len(sub(v[w[0] as usize], v[w[1] as usize]))).sum::<f64>();
    let ends = |a: usize| (arcs[a][0], arcs[a][arcs[a].len() - 1]);
    let mut order: Vec<usize> = (0..arcs.len()).filter(|&a| length(a) < shortest).collect();
    order.sort_by(|&a, &b| length(a).total_cmp(&length(b)));
    let mut rep: HashMap<u32, u32> = HashMap::default();
    let mut dropped: HashSet<usize> = HashSet::default();
    let mut whole = 0;
    let mut touching = 0;
    for a in order {
        let (x, y) = ends(a);
        let (x, y) = (find(&mut rep, x), find(&mut rep, y));
        // An arc that is all that is left of a side stays, also when its ends are joined already: a side with no arc
        // leaves the patch without a border to fill (DemoCharacterOutfit01 as saved 2026-12-08 20:18 panicked in merge).
        let uses = |patch: &fill::Patch| patch.iter().flatten().any(|&(b, _)| b == a);
        if shapes.iter().any(|patch| uses(patch) && patch.iter().any(|side| side.iter().all(|&(b, _)| b == a || dropped.contains(&b)))) {
            whole += 1;
            continue;
        }
        if x == y {
            dropped.insert(a);
            continue;
        }
        let mut blocked = false;
        for patch in shapes {
            if !uses(patch) {
                let nodes: HashSet<u32> = patch.iter().flatten().flat_map(|&(b, _)| [ends(b).0, ends(b).1]).map(|n| find(&mut rep, n)).collect();
                if nodes.contains(&x) && nodes.contains(&y) {
                    touching += 1;
                    blocked = true;
                    break;
                }
            }
        }
        if !blocked {
            rep.insert(y, x);
            dropped.insert(a);
        }
    }
    let new_arcs: Vec<Vec<u32>> = arcs.iter().enumerate().map(|(a, arc)| {
        let mut arc = arc.clone();
        let last = arc.len() - 1;
        arc[0] = find(&mut rep, arc[0]);
        arc[last] = find(&mut rep, arc[last]);
        if dropped.contains(&a) {
            arc.truncate(1);
            arc.push(arc[0]);
        }
        arc
    }).collect();
    let new_shapes: Vec<fill::Patch> = shapes.iter().map(|patch| patch.iter().map(|side| side.iter().copied().filter(|(a, _)| !dropped.contains(a)).collect()).collect()).collect();
    note(&format!("  joined junctions: {} short arcs dropped, {whole} kept as whole sides, {touching} kept to keep patches from touching themselves", dropped.len()));
    (new_arcs, new_shapes)
}

/// The lines that show a patch layout: every border between two patches, and every side of the triangles of a patch the
/// filler cannot do well (not a disk with 3 or 4 corners, or touching itself at a point). Returns them as faces of two
/// points, with the number of such patches.
fn layout_lines(v: &[V3], triangles: &[[u32; 3]], patch: &[u32], size: f64, curved: &[(u32, u32)], corners: &HashMap<u32, Vec<u32>>, whole: bool) -> (Vec<Vec<u32>>, usize) {
    let edges = edges_of(triangles);
    let layout = Layout::new(v, triangles, &edges, size);
    let all: HashMap<u32, bool> = patch.iter().map(|&p| (p, false)).collect();
    let shapes = topology(triangles, patch, &all);
    let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    patch.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
    let poor: HashSet<u32> = members.iter()
        .filter(|&(id, faces)| shapes[id].2 > 0 || !corners.get(id).map(Vec::len).or_else(|| layout.corners(patch, faces)).is_some_and(|k| (3..=4).contains(&k) || (whole && k >= 5)))
        .map(|(&id, _)| id)
        .collect();
    let mut lines: Vec<Vec<u32>> = edges.iter()
        .filter(|(_, faces)| faces.iter().any(|&i| patch[i] != patch[faces[0]] || poor.contains(&patch[i])))
        .map(|(&(a, b), _)| vec![a, b])
        .collect();
    let marked: HashSet<(u32, u32)> = curved.iter().copied().collect();
    lines.retain(|l| !marked.contains(&(l[0], l[1])));
    lines.sort_unstable();
    lines.extend(curved.iter().map(|&(a, b)| vec![a, b, u32::MAX]));
    (lines, poor.len())
}

/// "Shape patches" stopped before any quads: the cut triangle mesh, and the lines of `layout_lines` to draw on it.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn shape_layout_file(file: &SdfFile, edge: f64, layer: &str, strips: bool, thin: f64, relax_rounds: usize, tile_fill: bool, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<(RawMesh, Vec<Vec<u32>>), String> {
    shape_layout_file_mirrored(file, edge, layer, strips, thin, relax_rounds, tile_fill, &[], log, progress)
}

/// `shape_layout_file` of a file cut to the positive side of `planes` (axis, coordinate): the layout is mirrored.
#[allow(clippy::too_many_arguments)]
pub fn shape_layout_file_mirrored(file: &SdfFile, edge: f64, layer: &str, strips: bool, thin: f64, relax_rounds: usize, tile_fill: bool, planes: &[(usize, f64)], log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<(RawMesh, Vec<Vec<u32>>), String> {
    let edge = edge.max(1e-4);
    log(&format!("shape patch layout, edge {edge:.4}"));
    let options = Options { edge: Some(edge), patches_only: true, strips, thin, relax_rounds, tile_fill, ..Default::default() };
    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(file, layer, &options, &mut |_, _, _, _| false, &|_| {}, progress)))
        .map_err(|_| "shape patches failed on this shape before it had patches (an internal error)".to_string())??
        .ok_or("shape patches made nothing")?;
    let (lines, poor) = layout_lines(&made.v, &made.triangles, &made.patch, made.size, &made.curved, &made.corners, tile_fill);
    log(&format!("  {} patches, {poor} of them shaded: not a disk with 3 or 4 corners, or touching itself; {} border edges on sharp bends (blue)", made.patches, made.curved.len()));
    let mut out = RawMesh::default();
    out.positions = made.v.iter().map(|p| p.map(|x| x as f32)).collect();
    out.triangles = made.triangles;
    let mut lines = lines;
    if !planes.is_empty() {
        let mut cut = crate::symmetry::PolyCut {
            positions: made.v.clone(),
            faces: out.triangles.iter().map(|t| t.to_vec()).collect(),
            edges: lines.iter().filter(|l| l.len() == 2).map(|l| (l[0], l[1])).collect(),
            merge_twins: false,
        };
        // The proxy's triangles are much smaller than the quads: the tolerance follows them.
        let proxy_edge = crate::symmetry::mean_edge(&cut.positions, &cut.faces);
        let done = crate::symmetry::mirror_close(&mut cut, planes, proxy_edge);
        log(&format!("symmetry: {} cap triangles dropped, {} points welded on the planes", done.removed, done.welded));
        out.positions = cut.positions.iter().map(|p| p.map(|x| x as f32)).collect();
        out.triangles = cut.faces.iter().map(|f| [f[0], f[1], f[2]]).collect();
        lines = cut.edges.iter().map(|&(a, b)| vec![a, b]).collect();
    }
    Ok((out, lines))
}

/// The Quad Mesh node's "Shape patches": quads of side `edge` (file units), a few triangles among them. The mesh comes
/// as triangles with the faces they were split from; anything but a closed manifold is an error.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn shape_patches_file(file: &SdfFile, edge: f64, layer: &str, strips: bool, thin: f64, relax_rounds: usize, tile_fill: bool, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<(RawMesh, Vec<Vec<u32>>, Vec<(u32, u32)>), String> {
    shape_patches_file_mirrored(file, edge, layer, strips, thin, relax_rounds, tile_fill, &[], log, progress)
}

/// `shape_patches_file` of a file cut to the positive side of `planes` (axis, coordinate): the half is closed, then its cap is
/// dropped and the quads mirrored, so the border arcs on a plane are shared by the two sides.
#[allow(clippy::too_many_arguments)]
pub fn shape_patches_file_mirrored(file: &SdfFile, edge: f64, layer: &str, strips: bool, thin: f64, relax_rounds: usize, tile_fill: bool, planes: &[(usize, f64)], log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<(RawMesh, Vec<Vec<u32>>, Vec<(u32, u32)>), String> {
    let edge = edge.max(1e-4);
    let expected = crate::sdf_mesh::raw_mesh_from_file(file, 48)?.surface_area() as f64 / (edge * edge);
    if expected > MOST_QUADS {
        return Err(format!("an edge of {edge} is too short for this shape (over {MOST_QUADS:.0} quads): use a longer edge"));
    }
    // "meshing" is what makes the progress bar follow `progress`.
    // No count: area over edge squared is off by 2 times at 20k quads and by 14 at a coarse edge.
    log(&format!("meshing shape patch quads, edge {edge:.4}"));
    let options = Options { edge: Some(edge), strips, thin, relax_rounds, tile_fill, mirror: planes.to_vec(), ..Default::default() };
    // shortcut: the pipeline is a spike that indexes and unwraps freely; a shape it cannot take is reported, not fixed.
    // Only the timings of the stages reach the log; the pipeline's other notes are for the tests.
    let timings = std::sync::Mutex::new(Vec::<String>::new());
    let note = |line: &str| {
        // GEODE_NOTES=1: every note, for comparing layouts.
        if line.contains("took:") || std::env::var_os("GEODE_NOTES").is_some() {
            timings.lock().unwrap().push(line.to_string());
        }
    };
    let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(file, layer, &options, &mut |_, _, _, _| false, &note, progress)))
        .map_err(|_| "shape patches failed on this shape (an internal error): use Field-aligned".to_string())??
        .ok_or("shape patches made nothing")?;
    for line in timings.lock().unwrap().iter() {
        log(line);
    }
    let (open, many, one_way) = edge_defects(&made.faces);
    let unfilled = made.patches - made.done.len();
    let pinched = made.faces.iter().filter(|f| (0..f.len()).any(|k| f[k + 1..].contains(&f[k]))).count();
    // A few patches the filler could not take leave holes: the mesh comes out with them and a warning, rather than
    // nothing (the user's re-saved DemoCharacterOutfit01 has rings of two layers interleaving at the waist). Anything
    // else that is not a closed manifold, or holes in a mirrored half, is still an error.
    let holes_only = unfilled > 0 && many + one_way + pinched == 0 && planes.is_empty() && !made.faces.is_empty();
    if holes_only {
        log(&format!("  warning: {unfilled} of {} patches could not be filled; the mesh has holes there ({open} open edges)", made.patches));
    } else if made.faces.is_empty() || unfilled + open + many + one_way + pinched > 0 {
        return Err(format!("shape patches could not close this shape ({unfilled} of {} patches unfilled, {open} open edges, {many} edges on 3 or more faces, {one_way} wound the wrong way, {pinched} faces with a point twice): try another edge length, or Field-aligned", made.patches));
    }
    log(&format!("  {} patches, {} quads and {} triangles, {:.1}% bad quads", made.patches, made.quads, made.faces.len() - made.quads, made.bad));
    let mut mesh = Polygons { positions: made.positions, faces: made.faces };
    let mut borders = border_edges(&mesh.faces, &made.face_patch);
    if !planes.is_empty() {
        let half = mesh.faces.len();
        let mut cut = crate::symmetry::PolyCut { positions: mesh.positions.clone(), faces: mesh.faces.clone(), edges: borders.clone(), merge_twins: false };
        // The cap of a plane is the patches that lie in it (most of their faces do): the cutting box's own surface.
        let caps: Vec<Vec<bool>> = planes
            .iter()
            .map(|&(axis, c)| {
                let flat = |f: &Vec<u32>| f.iter().all(|&i| (mesh.positions[i as usize][axis] - c).abs() < 0.25 * edge);
                let mut tally: HashMap<u32, (usize, usize)> = HashMap::default();
                for (index, f) in mesh.faces.iter().enumerate() {
                    let patch = made.face_patch.get(index).copied().unwrap_or(u32::MAX);
                    if patch != u32::MAX {
                        let entry = tally.entry(patch).or_default();
                        entry.0 += flat(f) as usize;
                        entry.1 += 1;
                    }
                }
                mesh.faces
                    .iter()
                    .enumerate()
                    .map(|(index, f)| match made.face_patch.get(index).copied().unwrap_or(u32::MAX) {
                        u32::MAX => flat(f),
                        patch => tally.get(&patch).is_some_and(|&(flat_faces, all)| 2 * flat_faces > all),
                    })
                    .collect()
            })
            .collect();
        let done = crate::symmetry::mirror_close_with_caps(&mut cut, planes, edge, &caps);
        (mesh.positions, mesh.faces, borders) = (cut.positions, cut.faces, cut.edges);
        let (open, many, one_way) = edge_defects(&mesh.faces);
        log(&format!("symmetry: meshed {half} faces, {} cap faces dropped, {} points welded on the planes, {} faces in all", done.removed, done.welded, mesh.faces.len()));
        if open + many + one_way > 0 {
            return Err(format!("shape patches with symmetry did not close ({open} open edges, {many} edges on 3 or more faces, {one_way} wound the wrong way): is the shape symmetric about the plane? Try another edge length or Symmetry None"));
        }
    }
    let faces = mesh.faces.clone();
    let mut out = RawMesh::default();
    triangulate(&mut mesh, &mut out);
    out.positions = mesh.positions.iter().map(|p| p.map(|v| v as f32)).collect();
    Ok((out, faces, borders))
}

#[cfg(test)]
mod split_tests {
    use super::*;

    #[test]
    fn a_flat_patch_is_whole_for_the_searched_filler_and_a_half_cylinder_is_not() {
        // Strips of two triangles across, flat or bent round a half circle.
        let strip = |bent: bool| {
            let mut v = Vec::new();
            for i in 0..=20 {
                let a = std::f64::consts::PI * i as f64 / 20.0;
                let (x, z) = if bent { (a.cos(), a.sin()) } else { (1.0 - 2.0 * i as f64 / 20.0, 0.0) };
                v.extend([[x, 0.0, z], [x, 1.0, z]]);
            }
            let triangles: Vec<[u32; 3]> = (0..20u32).flat_map(|i| [[2 * i, 2 * i + 2, 2 * i + 1], [2 * i + 1, 2 * i + 2, 2 * i + 3]]).collect();
            (v, triangles)
        };
        let (v, triangles) = strip(false);
        assert!(flat_patch(&v, &triangles, &(0..triangles.len()).collect::<Vec<_>>()));
        let (v, triangles) = strip(true);
        let faces: Vec<usize> = (0..triangles.len()).collect();
        assert!(!flat_patch(&v, &triangles, &faces), "bend {}", patch_bend(&v, &triangles, &faces));
    }

    #[test]
    fn a_deboss_floor_is_cut_where_its_hosts_cap_and_side_are() {
        // A slot debossed across a rounded cylinder's cap and out through its side, deeper than the cap plane lies under
        // the cap: the floor under the cap is cap, the floor down the side is side, and they are different patches.
        let spec = serde_json::json!({"shapes": [
            {"brush": "cylinder", "size": [1.0, 1.0, 1.0], "round": 0.17},
            {"brush": "cube", "at": [0.4, 0.5, 0.0], "size": [1.0, 0.6, 0.2], "mode": "deboss", "blend_strength": 0.06}]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let options = Options { edge: Some(0.1), resolution: 200, patches_only: true, ..Default::default() };
        let seen = std::sync::Mutex::new(None);
        let made = run(&file, "", &options, &mut |v, triangles, labels, _| {
            *seen.lock().unwrap() = Some((v.to_vec(), triangles.to_vec(), labels.to_vec()));
            false
        }, &|_| {}, &|_| {}).unwrap().unwrap();
        let (cut_v, cut_triangles, labels) = seen.into_inner().unwrap().unwrap();
        let middle = |v: &[V3], t: &[u32; 3]| mul(t.iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
        let faces_where = |inside: &dyn Fn(V3) -> bool| cut_triangles.iter().zip(&labels).filter(|(t, _)| inside(middle(&cut_v, t))).map(|(_, l)| (l.1, l.2)).collect::<BTreeSet<_>>();
        // The floor lies 0.06 under the cap (y = 0.44) and 0.06 inside the side (radius 0.44).
        let under_cap = faces_where(&|p| (0.05..0.3).contains(&p[0]) && p[2].abs() < 0.05 && (0.42..0.46).contains(&p[1]));
        assert_eq!(under_cap, BTreeSet::from([(0, 2)]), "the floor under the cap");
        let down_side = faces_where(&|p| p[0] > 0.4 && p[2].abs() < 0.05 && (0.25..0.35).contains(&p[1]));
        assert_eq!(down_side, BTreeSet::from([(0, 0)]), "the floor down the side");
        let Patched { v, triangles, patch, size, .. } = made;
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let patch_at = |p: V3| (0..triangles.len()).filter(|&i| len(sub(middle(&v, &triangles[i]), p)) < 0.03).map(|i| patch[i]).collect::<BTreeSet<u32>>();
        let (cap_floor, side_floor) = (patch_at([0.2, 0.44, 0.05]), patch_at([0.44, 0.3, 0.05]));
        assert!(cap_floor.len() == 1 && side_floor.len() == 1 && cap_floor.is_disjoint(&side_floor), "{cap_floor:?} {side_floor:?}");
        for id in cap_floor.iter().chain(&side_floor) {
            let all: Vec<usize> = (0..patch.len()).filter(|&i| patch[i] == *id).collect();
            assert!(layout.corners(&patch, &all).is_some_and(|c| (3..=4).contains(&c)), "patch {id}");
        }
    }

    fn primitive(kind: crate::sdf_model::PrimitiveKind, half: V3, round: f64, scale: f64) -> crate::sdf_model::Primitive {
        crate::sdf_model::Primitive {
            path: vec![0], copy: 0, kind, mode: crate::sdf_model::Mode::Add, centre: [0.0; 3],
            frame: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], half, blend: 0.0,
            strength: 0.0, segments: Vec::new(), complicated: false, polygon: [6.0, 1.0, round, round],
            round, edge_round: if kind == crate::sdf_model::PrimitiveKind::Box { round } else { 0.0 }, scale,
        }
    }

    #[test]
    fn the_cap_plane_runs_half_the_round_width_inside_the_cap_but_never_less_than_the_margin() {
        use crate::sdf_model::PrimitiveKind::Cylinder;
        let rounded = primitive(Cylinder, [1.0, 2.0, 1.0], 0.4, 1.0);
        assert!((rounded.cap_offset(1) - 0.2).abs() < 1e-12);
        assert!(rounded.is_on_cap([0.5, 1.85, 0.0]).is_some());
        assert!(rounded.is_on_cap([0.5, 1.75, 0.0]).is_none());
        assert!(rounded.is_on_cap([0.5, -1.85, 0.0]).is_some());
        // No rounding: the margin alone, and it grows with the group scale.
        assert!((primitive(Cylinder, [1.0, 2.0, 1.0], 0.0, 1.0).cap_offset(1) - 0.01).abs() < 1e-12);
        assert!((primitive(Cylinder, [1.0, 2.0, 1.0], 0.0, 3.0).cap_offset(1) - 0.03).abs() < 1e-12);
        // A very thin disc keeps the plane inside it.
        assert!((primitive(Cylinder, [1.0, 0.01, 1.0], 0.0, 1.0).cap_offset(1) - 0.005).abs() < 1e-12);
    }

    #[test]
    fn a_box_rounded_right_across_an_axis_has_only_the_faces_across_it() {
        use crate::sdf_model::PrimitiveKind::Box;
        // A pill (thin along y, round 0.98 of its thickness): its rounded rim and ends are the top's and the bottom's,
        // cut by its middle planes; nothing is an x or z face.
        let pill = primitive(Box, [0.6, 0.2, 0.5], 0.196, 1.0);
        assert_eq!(pill.fully_rounded_at(0.0), 0b010);
        let r = 0.196;
        for (q, face) in [([0.2, 0.2, 0.1], 3), ([0.2, -0.2, 0.1], 2), ([0.6, 0.001, 0.1], 3), ([0.6, -0.001, 0.1], 2), ([0.3, 0.05, 0.5], 3)] {
            assert_eq!(face_and_axis_sides(&pill, q).0, face, "at {q:?}");
        }
        // Round edges short of filling the axis keep every face.
        let rounded = primitive(Box, [0.6, 0.2, 0.5], 0.5 * r, 1.0);
        assert_eq!(rounded.fully_rounded_at(0.0), 0);
        assert_eq!(face_and_axis_sides(&rounded, [0.6, 0.0, 0.1]).0, 1);
    }

    #[test]
    fn a_cap_is_everything_beyond_the_plane_and_the_side_ends_there() {
        use crate::sdf_model::PrimitiveKind::{Cylinder, Polygon, Prism};
        // Wall points above the cap plane belong to the cap, whatever the surface does at the round edge.
        for kind in [Cylinder, Polygon] {
            let shape = primitive(kind, [1.0, 1.0, 1.0], 0.2, 1.0);
            let (wall_face, _) = face_and_axis_sides(&shape, [0.0, 0.85, 1.0]);
            let rim = face_and_axis_sides(&shape, [0.3, 0.95, 0.9]);
            let cap = face_and_axis_sides(&shape, [0.3, 1.0, 0.3]);
            assert_ne!(wall_face, rim.0, "{kind:?}");
            assert_eq!(rim, cap, "{kind:?}: the rim and the flat cap are one patch");
            assert_eq!(cap.1 & 2, 0, "{kind:?}: the cap is not cut across its own axis");
        }
        let prism = primitive(Prism, [1.0, 1.0, 1.0], 0.0, 1.0);
        assert_eq!(face_and_axis_sides(&prism, [0.0, 0.0, 0.995]).0, 2);
        assert_eq!(face_and_axis_sides(&prism, [0.0, 0.0, -0.995]).0, 1);
        assert!(face_and_axis_sides(&prism, [0.0, -1.0, 0.5]).0 >= 3);
        assert_ne!(face_and_axis_sides(&prism, [0.9, -0.5, 0.0]).0, face_and_axis_sides(&prism, [-0.9, -0.5, 0.0]).0);
    }

    #[test]
    fn a_stretched_box_is_capped_at_its_long_ends_and_cut_into_tiles_about_as_long_as_it_is_wide() {
        use crate::sdf_model::{stretch_of, PrimitiveKind::Box};
        // Longest over second longest, rounded to the nearest whole number, at least 1.
        assert_eq!(stretch_of([1.0, 1.0, 4.0]), (2, 4));
        // The long axis is cut into n equal tiles, n + 1 for an odd n so the middle plane stays a cut; 2 is the middle only.
        assert_eq!([1, 2, 3, 4, 5, 6].map(crate::sdf_model::stretch_tiles), [2, 2, 4, 4, 6, 6]);
        assert_eq!(stretch_of([4.0, 4.0, 1.0]).1, 1);
        assert_eq!(stretch_of([1.0, 1.0, 1.0]).1, 1);
        assert_eq!(stretch_of([1.0, 1.4, 1.0]).1, 1);
        assert_eq!(stretch_of([1.0, 1.5, 1.0]).1, 2);
        assert_eq!(stretch_of([3.0, 1.0, 1.2]), (0, 3));
        assert_eq!(stretch_of([1.0, 2.5, 1.0]), (1, 3));
        // A flat box is not a checkerboard: the second longest extent counts, not the smallest.
        assert_eq!(stretch_of([4.0, 0.1, 3.5]).1, 1);
        let tall = primitive(Box, [1.0, 1.0, 4.0], 0.2, 1.0);
        let tile = |z: f64| face_and_axis_sides(&tall, [0.5, 0.0, z]).1 >> 3;
        // 4 tiles along Z, 2 long each (as long as the box is wide), and the middle plane (z = 0) is one of the cuts.
        let tiles: BTreeSet<u32> = (0..4).map(|k| tile(-4.0 + 1.0 + 2.0 * k as f64)).collect();
        assert_eq!(tiles.len(), 4);
        assert_ne!(tile(-0.01), tile(0.01));
        // The faces at the ends are perpendicular to the long axis, which does not cut them.
        let (end_face, end_sides) = face_and_axis_sides(&tall, [0.5, 0.2, 3.95]);
        assert_eq!(end_face, 2 * 2 + 1);
        assert_eq!(end_sides >> 3, 0);
        // A cube has no caps and no tiles.
        let cube = primitive(Box, [1.0, 1.0, 1.0], 0.2, 1.0);
        assert!(cube.cap_axis().is_none());
        assert_eq!(face_and_axis_sides(&cube, [0.5, 0.2, 0.99]).1 >> 3, 0);
    }

    #[test]
    fn a_polygon_is_cut_across_its_extrusion_axis_on_every_side_face() {
        let hexagon = crate::sdf_model::Primitive {
            path: vec![0], copy: 0, kind: crate::sdf_model::PrimitiveKind::Polygon, mode: crate::sdf_model::Mode::Add, centre: [0.0; 3],
            frame: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], half: [1.0, 0.5, 1.0], blend: 0.0,
            strength: 0.0, segments: Vec::new(), complicated: false, polygon: [6.0, 1.0, 0.0, 0.0],
            round: 0.0, edge_round: 0.0, scale: 1.0,
        };
        for k in 0..6 {
            let angle = (60.0 * k as f64 + 30.0).to_radians();
            let at = |y: f64| [0.87 * angle.sin(), y, 0.87 * angle.cos()];
            let (upper_face, upper) = face_and_axis_sides(&hexagon, at(0.2));
            let (lower_face, lower) = face_and_axis_sides(&hexagon, at(-0.2));
            assert_eq!(upper_face, lower_face);
            assert_eq!(upper_face, 3 + k as u8);
            assert_ne!(upper & 2, lower & 2, "face {k} is not cut across the Y axis");
        }
        // The end faces are perpendicular to Y, which does not cut them.
        assert_eq!(face_and_axis_sides(&hexagon, [0.1, 0.5, 0.1]).1 & 2, 0);
    }

    #[test]
    fn a_shape_patches_box_has_border_edges_that_are_quad_edges() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf");
        let file = SdfFile::load(std::path::Path::new(path)).unwrap();
        let (_, faces, borders) = shape_patches_file(&file, 0.1, "", true, 2.5, 60, false, &mut |_| {}, &|_| {}).unwrap();
        let edges: BTreeSet<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
        assert!(!borders.is_empty() && borders.len() < edges.len());
        assert!(borders.iter().all(|e| edges.contains(e)));
    }

    #[test]
    fn border_edges_lie_between_patches_or_on_one_face() {
        // Two quads side by side, one patch each, and a triangle on the right quad with no patch.
        let faces = vec![vec![0, 1, 4, 3], vec![1, 2, 5, 4], vec![2, 6, 5]];
        let all = vec![(0, 1), (0, 3), (1, 2), (1, 4), (2, 6), (3, 4), (4, 5), (5, 6)];
        assert_eq!(border_edges(&faces, &[0, 1, u32::MAX]), all);
        // Closed: a tetrahedron of two patches has four border edges where they meet.
        let tetrahedron = vec![vec![0, 2, 1], vec![0, 1, 3], vec![1, 2, 3], vec![2, 0, 3]];
        assert_eq!(border_edges(&tetrahedron, &[0, 0, 1, 1]), vec![(0, 2), (0, 3), (1, 2), (1, 3)]);
        // One patch has no border at all.
        assert!(border_edges(&tetrahedron, &[7, 7, 7, 7]).is_empty());
    }

    #[test]
    fn the_layout_lines_are_the_borders_and_the_sides_of_poor_patches() {
        // A square of two triangles, one patch each: each is a disk, but with no corner where three patches meet.
        let v: Vec<V3> = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let (lines, poor) = layout_lines(&v, &[[0, 1, 2], [0, 2, 3]], &[0, 1], 1.0, &[], &Default::default(), false);
        assert_eq!((poor, lines.len()), (2, 5));
    }

    #[test]
    fn a_split_between_rows_of_a_grid_gets_a_straight_border() {
        // 4 by 4 points one apart, two triangles a cell; the plane x = 1.6 runs between the cells' two triangles.
        let mut v: Vec<V3> = (0..16).map(|i| [(i % 4) as f64, (i / 4) as f64, 0.0]).collect();
        let mut triangles: Vec<[u32; 3]> = (0..11).filter(|a| a % 4 < 3).flat_map(|a| [[a, a + 1, a + 5], [a, a + 5, a + 4]]).collect();
        let value = |p: V3| p[0] - 1.6;
        let mut patch: Vec<u32> = triangles.iter().map(|t| (t.iter().map(|&a| value(v[a as usize])).sum::<f64>() > 0.0) as u32).collect();
        let mut labels = vec![(0, 0, 0, 0); triangles.len()];
        assert!(straighten(&mut v, &mut triangles, &mut labels, &mut patch, &[(0, false), (1, true)].into_iter().collect(), &value, 0.1, &|p| p, &Default::default()));
        for (t, p) in triangles.iter().zip(&patch) {
            let x = t.map(|a| value(v[a as usize]));
            assert!(x.iter().all(|&x| if *p == 1 { x > -1e-9 } else { x < 1e-9 }), "{p} {x:?}");
        }
        let area: f64 = triangles.iter().map(|t| {
            let [a, b, c] = t.map(|i| v[i as usize]);
            len(cross(sub(b, a), sub(c, a))) / 2.0
        }).sum();
        assert!((area - 9.0).abs() < 1e-9 && labels.len() == triangles.len());
    }

    /// 41 by 7 points: the strip (patch 0) is the cells 2 to 4 high. Two patches meet below it at x = 20; above it
    /// is one patch, or two meeting at x = `above`. Returns how many patches the strip is in afterwards, and that every
    /// one of them stays on its own side of the cut.
    fn cut_strip(above: Option<f64>) -> usize {
        let mut v: Vec<V3> = (0..41 * 7).map(|i| [(i % 41) as f64, (i / 41) as f64, 0.0]).collect();
        let mut triangles: Vec<[u32; 3]> = (0..41 * 6).filter(|a| a % 41 < 40).flat_map(|a| [[a, a + 1, a + 42], [a, a + 42, a + 41]]).collect();
        let mut patch: Vec<u32> = triangles.iter().map(|t| {
            let c = t.iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])).map(|x| x / 3.0);
            if c[1] < 2.0 { 1 + (c[0] > 20.0) as u32 } else if c[1] < 4.0 { 0 } else { 3 + above.is_some_and(|x| c[0] > x) as u32 }
        }).collect();
        let mut labels = vec![(0, 0, 0, 0); triangles.len()];
        strips(&mut v, &mut triangles, &mut labels, &mut patch, 1.0, &|p| p, &|_| {});
        let inside = |t: &[u32; 3]| t.iter().all(|&a| (2.0 - 1e-9..=4.0 + 1e-9).contains(&v[a as usize][1]));
        let strip: BTreeSet<u32> = triangles.iter().zip(&patch).filter(|(t, _)| inside(t)).map(|(_, &p)| p).collect();
        for &p in &strip {
            let x: Vec<f64> = triangles.iter().zip(&patch).filter(|(_, q)| **q == p).map(|(t, _)| t.iter().fold(0.0, |s, &a| s + v[a as usize][0]) / 3.0).collect();
            assert!(strip.len() == 1 || x.iter().all(|&x| x < 22.0) || x.iter().all(|&x| x > 19.0), "a piece spans the cut");
        }
        strip.len()
    }

    #[test]
    fn a_thin_strip_is_cut_only_from_junction_to_junction() {
        assert_eq!(cut_strip(Some(21.0)), 2);
        assert_eq!(cut_strip(None), 1);
    }

    #[test]
    fn a_border_is_curved_where_the_surface_bends_across_it() {
        // 5 by 5 points, a patch each side of y = 2.
        let v: Vec<V3> = (0..25).map(|i| [(i % 5) as f64, (i / 5) as f64, 0.0]).collect();
        let triangles: Vec<[u32; 3]> = (0..20).filter(|a| a % 5 < 4).flat_map(|a| [[a, a + 1, a + 6], [a, a + 6, a + 5]]).collect();
        let patch: Vec<u32> = triangles.iter().map(|t| (t.iter().map(|&a| v[a as usize][1]).sum::<f64>() > 6.0) as u32).collect();
        let flat = |_: V3| [0.0, 0.0, 1.0];
        let ridge = |p: V3| if p[1] > 2.0 { [0.0, 1.0, 0.0] } else { [0.0, 0.0, 1.0] };
        assert!(curved_borders(&v, &triangles, &patch, 0.5, &flat, &|p| p).is_empty());
        assert_eq!(curved_borders(&v, &triangles, &patch, 0.5, &ridge, &|p| p).len(), 4);
        // Bent along three of its four edges: all of it. Along one: none.
        let most = |p: V3| if p[0] < 3.0 { ridge(p) } else { flat(p) };
        let little = |p: V3| if p[0] < 1.0 { ridge(p) } else { flat(p) };
        assert_eq!(curved_borders(&v, &triangles, &patch, 0.5, &most, &|p| p).len(), 4);
        assert!(curved_borders(&v, &triangles, &patch, 0.5, &little, &|p| p).is_empty());
    }

    #[test]
    fn crumbs_smaller_than_a_quad_are_dropped() {
        // A unit square of two triangles and a tiny one apart from it.
        let v = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [5.0, 0.0, 0.0], [5.1, 0.0, 0.0], [5.0, 0.1, 0.0]];
        let kept = without_crumbs(&v, vec![[0, 1, 2], [0, 2, 3], [4, 5, 6]], 0.5);
        assert_eq!(kept, vec![[0, 1, 2], [0, 2, 3]]);
    }

    #[test]
    fn folding_leaves_sharp_borders_standing() {
        // A strip of four unit squares: wide, narrow, narrow, wide, the narrow ones squeezed in x.
        let x = [0.0, 4.0, 4.2, 4.4, 8.4];
        let v: Vec<V3> = (0..10).map(|i| [x[i % 5], (i / 5) as f64 * 4.0, 0.0]).collect();
        let triangles: Vec<[u32; 3]> = (0..4).flat_map(|a| [[a, a + 1, a + 6], [a, a + 6, a + 5]]).collect();
        let start = [0, 0, 1, 1, 2, 2, 3, 3];
        let mut patch = start;
        assert_eq!(fold(&v, &triangles, None, true, &mut patch, 1.0, &[], None, None), (2, 0));
        assert_eq!(patch, [0, 0, 0, 0, 3, 3, 3, 3]);
        // The border between the first two is sharp: the second may not join the first, and has no other wide neighbour.
        let mut patch = start;
        assert_eq!(fold(&v, &triangles, None, true, &mut patch, 1.0, &[(1, 6)], None, None), (2, 0));
        assert_eq!(patch, [0, 0, 3, 3, 3, 3, 3, 3]);
    }

    #[test]
    fn five_and_six_cornered_patches_are_cut_and_three_are_not() {
        // A flat regular k-gon of rings, ringed by one patch per side, so that its corners are where patches meet.
        let regular = |k: usize| (0..k).map(|s| {
            let a = std::f64::consts::TAU * s as f64 / k as f64;
            [a.cos(), a.sin()]
        }).collect::<Vec<_>>();
        // An L, its inward corner the fourth.
        let ell = vec![[-0.5, -0.5], [1.5, -0.5], [1.5, 0.5], [0.5, 0.5], [0.5, 1.5], [-0.5, 1.5]];
        for points in [regular(3), regular(5), regular(6), ell.clone()] {
            let k = points.len();
            let (across, rings) = (12usize, 8usize);
            let n = k * across;
            let outline = |i: usize| {
                let (side, t) = (i / across, (i % across) as f64 / across as f64);
                let (p, q) = (points[side], points[(side + 1) % k]);
                [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]
            };
            let mut v: Vec<V3> = vec![[0.0, 0.0, 0.0]];
            // The last ring lies outside the k-gon.
            for r in 1..=rings + 1 {
                let s = r as f64 / rings as f64;
                v.extend((0..n).map(|i| [outline(i)[0] * s, outline(i)[1] * s, 0.0]));
            }
            let id = |r: usize, i: usize| (1 + (r - 1) * n + i % n) as u32;
            let (mut triangles, mut patch) = (Vec::new(), Vec::new());
            for i in 0..n {
                triangles.push([0, id(1, i), id(1, i + 1)]);
                patch.push(0u32);
                for r in 1..=rings {
                    triangles.extend([[id(r, i), id(r + 1, i), id(r + 1, i + 1)], [id(r, i), id(r + 1, i + 1), id(r, i + 1)]]);
                    patch.extend([if r < rings { 0 } else { 1 + (i / across) as u32 }; 2]);
                }
            }
            let mut labels = vec![(0, 0, 0, 0); triangles.len()];
            let flat = |p: V3| [p[0], p[1], 0.0];
            let (corners, cut, uncut) = four_corners(&mut v, &mut triangles, &mut labels, &mut patch, &mut Vec::new(), 1.0 / rings as f64, None, &|_| [0.0, 0.0, 1.0], &flat, &|_, _| None);
            // The surrounding patches have corners of their own and may be left as they are; the k-gon is what is tried.
            let inside: BTreeSet<u32> = patch.iter().copied().filter(|&p| p == 0 || p > k as u32).collect();
            if k == 3 {
                assert_eq!((inside.len(), corners[&0].len()), (1, 3), "three corners: left alone");
                continue;
            }
            assert!(!inside.contains(&0), "{k} corners: not cut ({cut} cut, {uncut} not)");
            assert_eq!(inside.len(), 2, "{k} corners");
            assert!(inside.iter().all(|p| corners[p].len() == 4), "{k} corners");
            if points == ell {
                // The cut runs from the inward corner to the one opposite.
                assert!(inside.iter().all(|p| [3, 0].iter().all(|&c| corners[p].contains(&id(rings, c * across)))), "L: {corners:?}");
            }
        }
    }

    #[test]
    fn a_two_cornered_patch_joins_across_its_flat_border() {
        // Two halves of a 5 by 5 grid, and between them a patch of the two squares above the middle of their border.
        let v: Vec<V3> = (0..25).map(|i| [(i % 5) as f64, (i / 5) as f64, 0.0]).collect();
        let triangles: Vec<[u32; 3]> = (0..20).filter(|a| a % 5 < 4).flat_map(|a| [[a, a + 1, a + 6], [a, a + 6, a + 5]]).collect();
        let start: Vec<u32> = (0..32).map(|i| match i {
            18..22 => 2,
            _ => (i >= 16) as u32,
        }).collect();
        // Only its border with the lower half is flat: the two become one, and the upper half stays.
        let sharp: Vec<(u32, u32)> = edges_of(&triangles).into_iter().filter(|(_, f)| f.len() == 2 && (start[f[0]] == 1 || start[f[1]] == 1) && start[f[0]] != start[f[1]]).map(|(e, _)| e).collect();
        let mut patch = start.clone();
        assert_eq!(dissolve(&v, &triangles, &[(0, 0, 0, 0); 32], &mut patch, 1.0, &sharp).0, 1);
        assert!((0..32).all(|i| (patch[i] == 1) == (start[i] == 1) && (start[i] == 1 || patch[i] == patch[0])), "{patch:?}");
        // Sharp all round: it stays.
        let all: Vec<(u32, u32)> = edges_of(&triangles).into_keys().collect();
        let mut patch = start.clone();
        assert_eq!(dissolve(&v, &triangles, &[(0, 0, 0, 0); 32], &mut patch, 1.0, &all).0, 0);
    }

    /// GEODE_SDF, GEODE_LAYOUT_EDGE: what the Quad Mesh node's Shape patches gives for the file (a mesh or its error).
    #[test]
    #[ignore = "reads a file named by GEODE_SDF"]
    fn the_node_on_a_file() {
        let Ok(path) = std::env::var("GEODE_SDF") else { return };
        let edge = std::env::var("GEODE_LAYOUT_EDGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.05);
        let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
        let result = shape_patches_file(&file, edge, "", true, 2.5, 60, true, &mut |l| if !l.contains("took:") { eprintln!("{l}") }, &|_| {});
        eprintln!("NODE {}", match result { Ok((mesh, faces, _)) => format!("ok: {} faces, {} triangles", faces.len(), mesh.triangles.len()), Err(e) => format!("error: {e}") });
    }

    #[test]
    fn a_ring_patch_is_cut_into_two_disks() {
        // A flat ring, 16 steps round and 3 across, as one patch.
        let (round, across) = (16u32, 4u32);
        let v: Vec<V3> = (0..round * across).map(|i| {
            let (a, r) = ((i % round) as f64 * std::f64::consts::TAU / round as f64, 1.0 + 0.3 * (i / round) as f64);
            [r * a.cos(), r * a.sin(), 0.0]
        }).collect();
        let at = |k: u32, j: u32| j * round + k % round;
        let triangles: Vec<[u32; 3]> = (0..round).flat_map(|k| (0..across - 1).flat_map(move |j| [[at(k, j), at(k + 1, j), at(k + 1, j + 1)], [at(k, j), at(k + 1, j + 1), at(k, j + 1)]])).collect();
        let mut patch = vec![0; triangles.len()];
        assert_eq!(cut_rings(&v, &triangles, &mut patch, 0.3, 0.3), (1, 0));
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, 0.3);
        let members = members_of(&patch);
        assert_eq!(members.len(), 2);
        assert!(members.values().all(|faces| layout.corners(&patch, faces).is_some()), "{patch:?}");
    }

    #[test]
    fn a_side_of_one_short_arc_keeps_it_when_its_ends_are_joined() {
        // Arc 0 (0 to 1, 0.1 long) goes first and joins 1 into 0; arc 1 (1 to 0, about 0.14) then has both ends at 0, but it
        // is a whole side and must stay.
        let v: Vec<V3> = vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [5.0, 0.0, 0.0], [0.05, 0.05, 0.0]];
        let arcs = vec![vec![0, 1], vec![1, 3, 0], vec![1, 2], vec![2, 0]];
        let shapes: Vec<fill::Patch> = vec![vec![vec![(1, false)], vec![(0, false), (2, false)], vec![(3, false)]]];
        let (_, kept) = merge_close_junctions(&v, &arcs, &shapes, 1.0, &|_| ());
        assert!(kept[0].iter().all(|side| !side.is_empty()), "{kept:?}");
    }

    #[test]
    fn sheets_that_touch_at_a_point_are_parted() {
        // Two tetrahedra on one shared point 0, on opposite sides of it.
        let mut v: Vec<V3> = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]];
        let solid = |a: u32, b: u32, c: u32| [[0, b, a], [0, c, b], [0, a, c], [a, b, c]];
        let mut triangles: Vec<[u32; 3]> = solid(1, 2, 3).into_iter().chain(solid(4, 5, 6)).collect();
        // One patch that is no disk: the point is parted. As two patches, each a closed surface, it is not theirs alone.
        assert_eq!(part_pinched_points(&mut v.clone(), &mut triangles.clone(), &[0, 0, 0, 0, 1, 1, 1, 1], 1.0), 0);
        assert_eq!(part_pinched_points(&mut v, &mut triangles, &[0; 8], 1.0), 1);
        assert_eq!(v.len(), 8);
        let used = |faces: &[[u32; 3]]| faces.iter().flatten().copied().collect::<HashSet<u32>>();
        assert!(used(&triangles[..4]).is_disjoint(&used(&triangles[4..])), "{triangles:?}");
    }

    #[test]
    fn sheets_that_touch_along_an_edge_are_parted() {
        // Two tetrahedra on one shared edge, 0 to 1, on opposite sides of it.
        let mut v: Vec<V3> = vec![[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]];
        let solid = |a: u32, b: u32| [[0, b, a], [0, a, 1], [1, b, 0], [a, b, 1]];
        let mut triangles: Vec<[u32; 3]> = solid(2, 3).into_iter().chain(solid(4, 5)).collect();
        assert_eq!(unpinch(&mut v, &mut triangles), 1);
        let edges = edges_of(&triangles);
        assert!(edges.values().all(|f| f.len() == 2), "{edges:?}");
        // Apart altogether: no point of one is used by the other.
        let patch = runs(&edges, &vec![0u8; triangles.len()]);
        let used = |p: u32| patch.iter().enumerate().filter(|(_, q)| **q == p).flat_map(|(i, _)| triangles[i]).collect::<HashSet<u32>>();
        let parts: Vec<u32> = patch.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
        assert_eq!(parts.len(), 2);
        assert!(used(parts[0]).is_disjoint(&used(parts[1])), "{triangles:?}");
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::*;

    /// Two runs on one thread make the same quads: nothing of the first (the thread's patch, `patch_now`) leaks into the
    /// second. Before the fix box.sdf at 0.1 gave 864, then 752 quads.
    #[test]
    fn a_second_run_on_the_same_thread_makes_the_same_quads() {
        let file = SdfFile::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/box.sdf"))).unwrap();
        let p = crate::sdf_quads::QuadMeshParams::default();
        let options = Options { edge: Some(0.1), strips: p.cut_strips, thin: p.fold_narrow as f64, ..Default::default() };
        let once = || run(&file, &p.layer, &options, &mut |_, _, _, _| false, &|_| {}, &|_| {}).unwrap().unwrap();
        let (first, second) = (once(), once());
        assert_eq!(first.faces, second.faces);
        assert_eq!(first.positions, second.positions);
    }
}
