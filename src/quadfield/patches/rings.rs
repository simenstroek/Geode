//! Rings and grids on flat faces that other shapes cut into or stand on (docs/topotests-plan.md, step 4).
//!
//! A flat face with a hole through it, or with the footprint of a boss or a recess on it, is not a disk, and the plane
//! split would chop it into a fan of diagonal pieces between the footprints. Instead the face's label is refined:
//! - **Rings.** The part of the face within a width of a footprint's rim is that footprint's ring. The width is a share
//!   of the footprint's half width, or of the gap to the nearest other footprint or to the face's outer border,
//!   whichever is smaller (geometry only: the quad edge plays no part). The ring is cut into pieces by the cutter's own
//!   walls: each piece is the outward continuation of one of the cutter's wall patches (its face and axis sides at the
//!   point, taken at the cutter's middle along the axis nearest the face normal), so a round hole gets four pieces cut
//!   by its own axis lines and a hexagon or a box one piece per wall patch, each four-sided.
//! - **Grid.** The rest of the face is cut by straight lines along the face's own axes: the host's own axis planes and
//!   stretch tiles where they cross the face, and a line through each ringed footprint's centre. Footprint lines whose
//!   ring extents overlap along the axis are merged (to the host's own line when one is among them, else their mean), so
//!   no line grazes a ring it does not run through. Rings are above the grid: a line ends where it meets a ring.
//! - **Bars.** A footprint with no room for a ring (too near an edge or a neighbour, or with a rim of several cutters)
//!   gets no ring and no centre line: instead every border of its neighbours' own patches that reaches its rim (a wall
//!   patch's end, a box's corner, a middle plane) is continued straight across the face, along both axes where the rim
//!   turns and across it where the rim runs straight. The same is done for notches: stretches of the face's outline along
//!   other shapes, between the host's own faces (on faces that have footprints inside). So the bars between neighbouring
//!   footprints, and between a footprint and an edge, are cut where the walls beside them are, into four-sided pieces.
//!   Lines closer than a share of the smallest footprint are one (a real border point, never a mean), and a footprint's
//!   own middle gives way to a host line across that footprint.
//!
//! Planar faces (a box, prism or polygon face, a cylinder cap) count as flat when half their area lies flat: rounded
//! edges meeting at a sharp angle take much of it (TopoTest04's prism walls are 72% flat).
//!
//! The Composer's patch preview has no footprints (it would need every face's rims), so it does not show the rings or
//! the grid; it still shows the host's own axis and tile cuts, which the grid keeps.

use super::*;

const RING: u32 = 1 << 31;
const CELL: u32 = 1 << 30;
/// The ring's width as a share of the footprint's half width (its smaller extent).
const RING_SHARE: f64 = 0.5;
/// ... and at most this share of the gap to the nearest other footprint or to the face's outer border, so two rings
/// never touch.
const GAP_SHARE: f64 = 0.3;
/// A footprint whose half width is under this many proxy triangle sides is a speck, not a hole.
const LEAST_FOOTPRINT: f64 = 4.0;
/// A ring narrower than this many proxy triangle sides is not made (the footprint still gets its grid lines).
const LEAST_RING: f64 = 2.0;
/// A ring squeezed under this share of the footprint's half width (by a near edge or neighbour) is not made either.
const THINNEST_RING: f64 = 0.15;
/// A face is flat when this share of its area faces within `FLAT_DEGREES` of its mean normal.
const FLAT_SHARE: f64 = 0.8;
const FLAT_DEGREES: f64 = 10.0;
/// A face that is a plane by construction (a box, prism or polygon face, a cylinder's cap) only needs this share: its
/// rounded edges can take a third of it where they meet at a sharp angle.
const PLANAR_FLAT_SHARE: f64 = 0.5;
/// A ring continues one cutter's walls: a footprint whose rim is less than this share one shape copy's gets lines
/// instead.
const ONE_CUTTER: f64 = 0.9;
/// Label runs along a rim shorter than this many proxy triangle sides are noise, not a neighbour's patch.
const LEAST_RUN: f64 = 3.0;
/// A line continued from a rim within this share of the smallest footprint's half width of another line is that line.
const LINE_SNAP: f64 = 0.25;
/// ... and lines closer than this many proxy triangle sides are one whatever the footprints: the triangles place a
/// border no closer than that (the two ends of a narrow slot's middle plane come out a triangle apart).
const LEAST_LINE_GAP: f64 = 2.0;
/// Stretches of a face's outline along other shapes are notches only when they make up less than this share of it.
const NOTCHED_SHARE: f64 = 0.5;
/// Faces of fewer triangles than this are left alone.
const LEAST_FACE: usize = 100;

type Layers = [(crate::sdf_model::LayerField, Vec<crate::sdf_model::Primitive>)];

struct Footprint {
    /// The rim in the face's (u, v), closed.
    rim: Vec<[f64; 2]>,
    low: [f64; 2],
    high: [f64; 2],
    width: f64,
    /// The shape copy that owns most of the rim, and its axis nearest the face normal.
    cutter: usize,
    across: usize,
    /// The index of its loop among the face's.
    rim_loop: usize,
    /// Whether one shape copy owns (nearly) all of the rim.
    single: bool,
}

/// Whether a face of a primitive of `kind` is a plane by construction (the face numbers of `face_and_axis_sides`).
fn planar_face(kind: crate::sdf_model::PrimitiveKind, face: u8) -> bool {
    use crate::sdf_model::PrimitiveKind;
    match kind {
        PrimitiveKind::Box | PrimitiveKind::Prism | PrimitiveKind::Polygon => true,
        PrimitiveKind::Cylinder => face != 0,
        _ => false,
    }
}

/// `rounds` rounds of smoothing of a closed polyline, which take the triangle steps out of a rim.
fn smoothed(rim: &[[f64; 2]], rounds: usize) -> Vec<[f64; 2]> {
    let mut rim = rim.to_vec();
    for _ in 0..rounds {
        let m = rim.len();
        rim = (0..m).map(|k| {
            let (a, b, c) = (rim[(k + m - 1) % m], rim[k], rim[(k + 1) % m]);
            [0.25 * a[0] + 0.5 * b[0] + 0.25 * c[0], 0.25 * a[1] + 0.5 * b[1] + 0.25 * c[1]]
        }).collect();
    }
    rim
}

/// Where the label beside a closed rim changes (None: the face's own host), with runs shorter than `least` along the
/// rim taken into their longer neighbour: the points between the two vertices and the rim's direction there. Changes
/// to or from None are left out.
fn label_changes(rim: &[[f64; 2]], beside: &[Option<Label>], least: f64) -> Vec<([f64; 2], [f64; 2])> {
    let m = rim.len();
    if m < 8 {
        return Vec::new();
    }
    let step = |k: usize| (rim[(k + 1) % m][0] - rim[k][0]).hypot(rim[(k + 1) % m][1] - rim[k][1]);
    let mut beside = beside.to_vec();
    loop {
        let Some(first) = (0..m).find(|&k| beside[k] != beside[(k + m - 1) % m]) else { break };
        // Runs as (start, count, length).
        let mut found: Vec<(usize, usize, f64)> = Vec::new();
        let mut k = first;
        let mut seen = 0;
        while seen < m {
            let start = k;
            let (mut count, mut length) = (0, 0.0);
            while count == 0 || (beside[k] == beside[start] && seen + count < m) {
                length += step(k);
                count += 1;
                k = (k + 1) % m;
            }
            seen += count;
            found.push((start, count, length));
        }
        if found.len() < 2 {
            break;
        }
        let Some(short) = (0..found.len()).filter(|&r| found[r].2 < least && beside[found[r].0].is_some()).min_by(|&a, &b| found[a].2.total_cmp(&found[b].2)) else { break };
        let (before, after) = (found[(short + found.len() - 1) % found.len()], found[(short + 1) % found.len()]);
        let into = if before.2 >= after.2 { beside[before.0] } else { beside[after.0] };
        let (start, count, _) = found[short];
        (0..count).for_each(|j| beside[(start + j) % m] = into);
    }
    (0..m).filter(|&k| beside[k].is_some() && beside[(k + 1) % m].is_some() && beside[k] != beside[(k + 1) % m]).map(|k| {
        let (a, b) = (rim[k], rim[(k + 1) % m]);
        let (p, q) = (rim[(k + m - 2) % m], rim[(k + 3) % m]);
        let t = [q[0] - p[0], q[1] - p[1]];
        let l = t[0].hypot(t[1]).max(1e-30);
        ([0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])], [t[0] / l, t[1] / l])
    }).collect()
}

/// Lines continued from rims (`extra`: where, and an extent in which a base line takes its place) join `base`: one
/// within `snap` of a base line, or with a base line inside its extent, is that line, and a run of them within `snap`
/// of each other is the one of them nearest the run's mean (a real border point, never a mean).
fn snap_lines(base: &[f64], extra: &[(f64, [f64; 2])], snap: f64) -> Vec<f64> {
    let mut extra: Vec<f64> = extra.iter().filter(|(_, within)| !base.iter().any(|&b| within[0] < b && b < within[1])).map(|e| e.0).collect();
    extra.sort_by(f64::total_cmp);
    let mut out = base.to_vec();
    let mut k = 0;
    while k < extra.len() {
        let mut end = k + 1;
        while end < extra.len() && extra[end] - extra[end - 1] < snap {
            end += 1;
        }
        let run = &extra[k..end];
        if !run.iter().any(|x| base.iter().any(|b| (x - b).abs() < snap)) {
            let mean = run.iter().sum::<f64>() / run.len() as f64;
            out.push(*run.iter().min_by(|a, b| (*a - mean).abs().total_cmp(&(*b - mean).abs())).unwrap());
        }
        k = end;
    }
    out.sort_by(f64::total_cmp);
    out
}

struct FaceGrid {
    /// The face's own axes in the host's frame.
    u: V3,
    v: V3,
    /// The lines along u (at these u) and along v.
    lines: [Vec<f64>; 2],
    prints: Vec<Footprint>,
}

#[derive(Default)]
pub(super) struct Grids {
    faces: BTreeMap<(usize, usize, u8), FaceGrid>,
}

/// The distance from `p` to a closed polyline.
fn rim_distance(rim: &[[f64; 2]], p: [f64; 2]) -> f64 {
    let n = rim.len();
    (0..n).map(|k| {
        let (a, b) = (rim[k], rim[(k + 1) % n]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy).max(1e-30)).clamp(0.0, 1.0);
        (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
    }).fold(f64::INFINITY, f64::min)
}

fn least_gap(a: &[[f64; 2]], b: &[[f64; 2]]) -> f64 {
    a.iter().flat_map(|p| b.iter().map(move |q| (p[0] - q[0]).hypot(p[1] - q[1]))).fold(f64::INFINITY, f64::min)
}

/// Line positions along one axis: the host's own (`fixed`) and one per footprint (centre, reach of its ring). Footprint
/// lines whose reaches overlap are one line: the host's own if one lies in the run, else the mean of the centres.
fn merge_lines(fixed: &[f64], prints: &[(f64, f64)]) -> Vec<f64> {
    let mut all: Vec<(f64, f64, bool)> = fixed.iter().map(|&x| (x, 0.0, true)).chain(prints.iter().map(|&(x, r)| (x, r, false))).collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut run: Vec<(f64, f64, bool)> = Vec::new();
    let mut flush = |run: &mut Vec<(f64, f64, bool)>| {
        let own: Vec<f64> = run.iter().filter(|c| c.2).map(|c| c.0).collect();
        if own.is_empty() {
            if !run.is_empty() {
                out.push(run.iter().map(|c| c.0).sum::<f64>() / run.len() as f64);
            }
        } else {
            out.extend(own);
        }
        run.clear();
    };
    for c in all {
        let reach = run.iter().map(|r| r.0 + r.1).fold(f64::NEG_INFINITY, f64::max);
        if run.is_empty() || c.0 - c.1 < reach || (c.1 > 0.0 && run.iter().any(|r| (c.0 - r.0).abs() < c.1 + r.1)) {
            run.push(c);
        } else {
            flush(&mut run);
            run.push(c);
        }
    }
    flush(&mut run);
    out.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    out
}

impl Grids {
    pub(super) fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// The flat faces of `labels` (triangles labelled by centre) with footprints inside them, and their rings and grids.
    pub(super) fn of(v: &[V3], triangles: &[[u32; 3]], labels: &[Label], layers: &Layers, size: f64, note: &dyn Fn(&str)) -> Grids {
        use crate::sdf_model::{PrimitiveKind, into_frame};
        let edges = edges_of(triangles);
        let keys: Vec<(usize, usize, u8)> = labels.iter().map(|l| (l.0, l.1, l.2)).collect();
        let whole = runs(&edges, &keys);
        let layout = Layout::new(v, triangles, &edges, size);
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        whole.iter().enumerate().for_each(|(i, &p)| members.entry(p).or_default().push(i));
        let mut grids = Grids::default();
        for faces in members.values().filter(|f| f.len() >= LEAST_FACE) {
            let key = keys[faces[0]];
            let (l, host, _) = key;
            let (field, shapes) = &layers[l];
            let Some(h) = shapes.get(host).filter(|h| !matches!(h.kind, PrimitiveKind::Tube | PrimitiveKind::Sphere)) else { continue };
            let local = |p: V3| into_frame(&h.frame, sub(field.to_assembly(p), h.centre));
            // The mean normal and how much of the face lies flat along it, in the host's frame.
            let normals: Vec<(V3, f64)> = faces.iter().map(|&i| {
                let [a, b, c] = triangles[i].map(|k| local(v[k as usize]));
                let n = cross(sub(b, a), sub(c, a));
                (n, len(n) / 2.0)
            }).collect();
            let n = unit(normals.iter().fold([0.0; 3], |s, (m, _)| add(s, *m)));
            let area: f64 = normals.iter().map(|x| x.1).sum();
            let flat: f64 = normals.iter().filter(|(m, a)| *a > 0.0 && dot(unit(*m), n) > FLAT_DEGREES.to_radians().cos()).map(|x| x.1).sum();
            let least = if planar_face(h.kind, key.2) { PLANAR_FLAT_SHARE } else { FLAT_SHARE };
            if std::env::var_os("GEODE_RINGS_DEBUG").is_some() {
                note(&format!("RINGS_FACE {key:?} triangles={} flat={:.2} normal={:.2}", faces.len(), flat / area.max(1e-30), len(n)));
            }
            if len(n) < 0.5 || flat < least * area {
                continue;
            }
            let k = (0..3).min_by(|&i, &j| n[i].abs().total_cmp(&n[j].abs())).unwrap();
            let axis = std::array::from_fn::<f64, 3, _>(|j| (j == k) as u8 as f64);
            let u = unit(sub(axis, mul(n, n[k])));
            let w = cross(n, u);
            let flat_of = |p: V3| {
                let q = local(p);
                [dot(q, u), dot(q, w)]
            };
            let depth = faces.iter().map(|&i| dot(local(v[triangles[i][0] as usize]), n)).sum::<f64>() / faces.len() as f64;
            let loops = layout.loops(&whole, faces);
            let flat_loops: Vec<Vec<[f64; 2]>> = loops.iter().map(|l| l.iter().map(|&a| flat_of(v[a as usize])).collect()).collect();
            let bounds = |r: &[[f64; 2]]| r.iter().fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), p| ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])]));
            let Some(outer) = (0..loops.len()).max_by(|&i, &j| {
                let box_area = |r: &[[f64; 2]]| {
                    let (lo, hi) = bounds(r);
                    (hi[0] - lo[0]) * (hi[1] - lo[1])
                };
                box_area(&flat_loops[i]).total_cmp(&box_area(&flat_loops[j]))
            }) else { continue };
            // The label beside each rim vertex outside this face: the most common other shape's (None where only the
            // host's own other faces are).
            let beside: Vec<Vec<Option<Label>>> = loops.iter().map(|lp| lp.iter().map(|&a| {
                let mut count: Vec<(Label, usize)> = Vec::new();
                for &t in layout.around(a) {
                    let b = labels[t];
                    if b.0 == l && b.1 != host && b.1 != usize::MAX {
                        match count.iter_mut().find(|c| c.0 == b) {
                            Some(c) => c.1 += 1,
                            None => count.push((b, 1)),
                        }
                    }
                }
                count.into_iter().max_by_key(|c| c.1).map(|c| c.0)
            }).collect()).collect();
            let mut prints = Vec::new();
            let half_width = |low: [f64; 2], high: [f64; 2]| 0.5 * (high[0] - low[0]).min(high[1] - low[1]);
            for (i, rim) in flat_loops.iter().enumerate().filter(|&(i, _)| i != outer) {
                let (low, high) = bounds(rim);
                // The shape that owns most of the triangles round the rim, other than the host.
                let mut owners: BTreeMap<usize, usize> = BTreeMap::new();
                beside[i].iter().flatten().for_each(|b| *owners.entry(b.1).or_default() += 1);
                if std::env::var_os("GEODE_RINGS_DEBUG").is_some() {
                    note(&format!("RINGS_LOOP {key:?} half={:.3} owners={owners:?} size={size:.4}", half_width(low, high)));
                }
                let Some((&cutter, &most)) = owners.iter().max_by_key(|e| *e.1) else { continue };
                let single = most as f64 >= ONE_CUTTER * owners.values().sum::<usize>() as f64;
                let c = &shapes[cutter];
                let normal: V3 = std::array::from_fn(|r| (0..3).map(|j| h.frame[r][j] * n[j]).sum());
                let mine = into_frame(&c.frame, normal);
                let across = (0..3).max_by(|&i, &j| mine[i].abs().total_cmp(&mine[j].abs())).unwrap();
                prints.push(Footprint { rim: smoothed(rim, 4), low, high, width: 0.0, cutter, across, rim_loop: i, single });
            }
            // The copies of one cutter (a repeat's) are alike: a footprint is a speck only when every copy of its cutter
            // on this face is one, so two rows of the same slots, measured a hair apart on the triangles, are not
            // treated differently.
            let path_of = |p: &Footprint| &shapes[p.cutter].path;
            let widest: Vec<f64> = prints.iter().map(|p| prints.iter().filter(|o| path_of(o) == path_of(p)).map(|o| half_width(o.low, o.high)).fold(0.0, f64::max)).collect();
            let mut kept = widest.iter().map(|&w| w >= LEAST_FOOTPRINT * size);
            prints.retain(|_| kept.next().unwrap());
            // Notches: stretches of the outer border along other shapes, with the host's own other faces at both ends (a
            // face whose whole outline runs along other shapes, like a cutter's wall, has none). Specks and thin bands
            // (a blend along an edge) are not notches.
            let mut notched = beside[outer].clone();
            let mut notches: Vec<f64> = Vec::new();
            let rim_length = |filter: &dyn Fn(usize) -> bool| {
                let r = &flat_loops[outer];
                (0..r.len()).filter(|&k| filter(k)).map(|k| (r[(k + 1) % r.len()][0] - r[k][0]).hypot(r[(k + 1) % r.len()][1] - r[k][1])).sum::<f64>()
            };
            // A face mostly outlined by other shapes is their cutter's (or a boss's) wall, not a notched face.
            let mostly_own = rim_length(&|k| notched[k].is_some()) < NOTCHED_SHARE * rim_length(&|_| true);
            if let Some(start) = (0..notched.len()).find(|&k| notched[k].is_none()).filter(|_| mostly_own) {
                let m = notched.len();
                let mut k = 0;
                while k < m {
                    let at = (start + k) % m;
                    if notched[at].is_none() {
                        k += 1;
                        continue;
                    }
                    let run: Vec<usize> = (k..m).map(|j| (start + j) % m).take_while(|&j| notched[j].is_some()).collect();
                    let (low, high) = bounds(&run.iter().map(|&j| flat_loops[outer][j]).collect::<Vec<_>>());
                    let half = 0.5 * (high[0] - low[0]).min(high[1] - low[1]);
                    if half < LEAST_FOOTPRINT * size {
                        run.iter().for_each(|&j| notched[j] = None);
                    } else {
                        notches.push(half);
                    }
                    k += run.len();
                }
            } else {
                notched.iter_mut().for_each(|b| *b = None);
            }
            // Only faces with footprints inside: a face with notches alone is left to the plain label (tried: a large
            // cutter scooping a corner, as on TopoTest01, then cut its faces into thin bands along their rounded edges).
            if prints.is_empty() {
                continue;
            }
            for i in 0..prints.len() {
                let others = (0..prints.len()).filter(|&j| j != i).map(|j| least_gap(&prints[i].rim, &prints[j].rim)).fold(f64::INFINITY, f64::min);
                let edge = least_gap(&prints[i].rim, &flat_loops[outer]);
                let half = 0.5 * (prints[i].high[0] - prints[i].low[0]).min(prints[i].high[1] - prints[i].low[1]);
                let width = (RING_SHARE * half).min(GAP_SHARE * others).min(GAP_SHARE * edge);
                prints[i].width = if !prints[i].single || width < LEAST_RING * size || width < THINNEST_RING * half { 0.0 } else { width };
            }
            // Every copy of a cutter gets a ring, or none does.
            let ringless: Vec<bool> = prints.iter().map(|p| prints.iter().any(|o| path_of(o) == path_of(p) && o.width <= 0.0)).collect();
            prints.iter_mut().zip(&ringless).filter(|(_, r)| **r).for_each(|(p, _)| p.width = 0.0);
            for i in 0..prints.len() {
                let others = (0..prints.len()).filter(|&j| j != i).map(|j| least_gap(&prints[i].rim, &prints[j].rim)).fold(f64::INFINITY, f64::min);
                let edge = least_gap(&prints[i].rim, &flat_loops[outer]);
                let p = &prints[i];
                note(&format!("FOOTPRINT face={key:?} cutter={} kind={:?} one_cutter={} centre=[{:.3}, {:.3}] half=[{:.3}, {:.3}] gap={others:.3} edge={edge:.3} ring={:.3}",
                    p.cutter, shapes[p.cutter].kind, p.single, 0.5 * (p.low[0] + p.high[0]), 0.5 * (p.low[1] + p.high[1]), 0.5 * (p.high[0] - p.low[0]), 0.5 * (p.high[1] - p.low[1]), p.width));
            }
            // The host's own lines on this face: its middle planes and stretch tiles, where they cross it straight
            // along one of the face's axes.
            let mut fixed: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
            for j in 0..3 {
                if n[j].abs() > 0.99 {
                    continue;
                }
                let mut planes = vec![0.0];
                let (along, tiles) = h.stretch();
                if tiles >= 2 && along == j {
                    let count = crate::sdf_model::stretch_tiles(tiles);
                    planes.extend((1..count).map(|t| -h.half[j] + 2.0 * h.half[j] * t as f64 / count as f64));
                }
                for c in planes {
                    if w[j].abs() < 1e-3 && u[j].abs() > 1e-3 {
                        fixed[0].push((c - depth * n[j]) / u[j]);
                    } else if u[j].abs() < 1e-3 && w[j].abs() > 1e-3 {
                        fixed[1].push((c - depth * n[j]) / w[j]);
                    }
                }
            }
            // Footprints without a ring, and the stretches of the outer border along other shapes (footprints that
            // break through the face's edge): the borders of the neighbours' own patches are continued across the face,
            // so the bars between footprints and edges are cut where the walls beside them are. A border where the rim
            // turns (a box's corner) is continued along both axes, one on a straight stretch only across it.
            // A border on a straight stretch of a footprint's rim (its own middle plane, say) gives way to a host line
            // that crosses the same footprint, as a ring's middle line does: (where, and the extent it gives way in).
            let mut continued: [Vec<(f64, [f64; 2])>; 2] = [Vec::new(), Vec::new()];
            let open: Vec<(usize, &[Option<Label>], Option<([f64; 2], [f64; 2])>)> = prints.iter().filter(|p| p.width <= 0.0).map(|p| (p.rim_loop, beside[p.rim_loop].as_slice(), Some((p.low, p.high))))
                .chain([(outer, notched.as_slice(), None)]).collect();
            for &(i, labels_beside, extent) in &open {
                for (p, t) in label_changes(&smoothed(&flat_loops[i], 4), labels_beside, LEAST_RUN * size) {
                    let turn = t[0].abs() >= 0.5 && t[1].abs() >= 0.5;
                    for a in 0..2 {
                        if t[a].abs() >= 0.5 {
                            let within = extent.filter(|_| !turn).map_or([p[a]; 2], |(low, high)| [low[a], high[a]]);
                            continued[a].push((p[a], within));
                        }
                    }
                }
            }
            let snap = (LINE_SNAP * prints.iter().map(|p| 0.5 * (p.high[0] - p.low[0]).min(p.high[1] - p.low[1])).chain(notches.iter().copied()).fold(f64::INFINITY, f64::min)).max(LEAST_LINE_GAP * size);
            let lines = [0, 1].map(|a| {
                let centres: Vec<(f64, f64)> = prints.iter().filter(|p| p.width > 0.0).map(|p| (0.5 * (p.low[a] + p.high[a]), 0.5 * (p.high[a] - p.low[a]) + p.width)).collect();
                snap_lines(&merge_lines(&fixed[a], &centres), &continued[a], snap)
            });
            note(&format!("RINGS face={key:?} footprints={} notches={} rings={} lines u={:.3?} v={:.3?}", prints.len(), notches.len(), prints.iter().filter(|p| p.width > 0.0).count(), lines[0], lines[1]));
            if std::env::var_os("GEODE_RINGS_DEBUG").is_some() {
                note(&format!("RINGS_CONTINUED u={:.3?} v={:.3?} snap={snap:.4}", continued[0], continued[1]));
            }
            if let Some(old) = grids.faces.get_mut(&key) {
                // A second piece of the same face: its footprints join the first's, the lines are the first's.
                old.prints.extend(prints);
            } else {
                grids.faces.insert(key, FaceGrid { u, v: w, lines, prints });
            }
        }
        grids
    }

    /// The label at `p` with its face's ring or grid cell, for a face that has footprints.
    pub(super) fn refine(&self, layers: &Layers, p: V3, label: Label) -> Label {
        use crate::sdf_model::into_frame;
        let Some(g) = self.faces.get(&(label.0, label.1, label.2)) else { return label };
        let (field, shapes) = &layers[label.0];
        let h = &shapes[label.1];
        let a = field.to_assembly(p);
        let q = into_frame(&h.frame, sub(a, h.centre));
        let at = [dot(q, g.u), dot(q, g.v)];
        let mut best: Option<(f64, usize)> = None;
        for (i, f) in g.prints.iter().enumerate() {
            if f.width <= 0.0 || (0..2).any(|k| at[k] < f.low[k] - f.width || at[k] > f.high[k] + f.width) {
                continue;
            }
            let d = rim_distance(&f.rim, at);
            if d < f.width && best.is_none_or(|b| d < b.0) {
                best = Some((d, i));
            }
        }
        if let Some((_, i)) = best {
            let f = &g.prints[i];
            let c = &shapes[f.cutter];
            let mut qc = into_frame(&c.frame, sub(a, c.centre));
            qc[f.across] = 0.0;
            let (face, sides) = face_and_axis_sides(c, qc);
            return (label.0, label.1, label.2, RING | (i as u32 & 0x7f) << 24 | (face as u32) << 16 | (sides & 0xffff));
        }
        let column = g.lines[0].iter().filter(|&&x| x < at[0]).count() as u32;
        let row = g.lines[1].iter().filter(|&&x| x < at[1]).count() as u32;
        (label.0, label.1, label.2, CELL | row.min(1023) << 20 | column.min(2047) << 9 | (label.3 & 0x1ff))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_lines_merge_when_their_rings_overlap_and_snap_to_the_hosts_own() {
        // Two footprints whose rings overlap become one line between them; one apart keeps its own.
        assert_eq!(merge_lines(&[], &[(0.0, 0.3), (0.4, 0.3), (2.0, 0.3)]), vec![0.2, 2.0]);
        // A footprint near the host's middle plane takes that plane.
        assert_eq!(merge_lines(&[0.0], &[(0.1, 0.3), (2.0, 0.3)]), vec![0.0, 2.0]);
        // Far from it, both stay.
        assert_eq!(merge_lines(&[0.0], &[(1.0, 0.3)]), vec![0.0, 1.0]);
    }

    #[test]
    fn rim_lines_snap_to_real_points_and_short_label_runs_are_noise() {
        // Near a base line: dropped. A close pair: the one nearer their mean, never the mean itself.
        assert_eq!(snap_lines(&[0.0], &[0.05, 1.0, 1.04, 2.0].map(|x| (x, [x; 2])), 0.1), vec![0.0, 1.0, 2.0]);
        // A footprint's own middle gives way to a base line across the footprint.
        assert_eq!(snap_lines(&[0.0], &[(0.3, [-0.1, 0.6]), (2.0, [1.5, 2.5])], 0.1), vec![0.0, 2.0]);
        // A square rim with the label changing at two of its corners and a one-vertex speck on a side.
        let mut rim = Vec::new();
        for k in 0..40 {
            let t = k as f64 / 10.0;
            rim.push(match k / 10 {
                0 => [t, 0.0],
                1 => [1.0, t - 1.0],
                2 => [3.0 - t, 1.0],
                _ => [0.0, 4.0 - t],
            });
        }
        let (a, b): (Label, Label) = ((0, 1, 0, 0), (0, 1, 1, 0));
        let mut beside: Vec<Option<Label>> = (0..40).map(|k| Some(if k < 20 { a } else { b })).collect();
        beside[5] = Some(b);
        let changes = label_changes(&rim, &beside, 0.3);
        assert_eq!(changes.len(), 2, "{changes:?}");
        // At a corner the rim runs diagonally, so the change is continued along both axes.
        assert!(changes.iter().all(|(_, t)| t[0].abs() >= 0.5 && t[1].abs() >= 0.5), "{changes:?}");
    }

    #[test]
    fn a_field_of_rounded_slots_is_cut_alike_and_each_slot_in_four() {
        // A slab with a 2 x 2 repeat of narrow slots rounded right across their width (a half-round floor), as on
        // TopoChallenge's slot field: every copy is a footprint, all alike, and each slot's inside is four patches.
        let spec = serde_json::json!({"shapes": [
            {"brush": "cube", "size": [2.4, 0.6, 1.6]},
            {"brush": "cube", "at": [0.0, 0.3, 0.0], "size": [0.36, 0.3, 0.12], "round": 0.98, "blend": 0.03, "mode": "sub",
             "repeat": {"linear": [2, 1, 2], "steps": [0.9, 1.0, 0.35]}}]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let options = Options { edge: Some(0.1), resolution: 300, patches_only: true, ..Default::default() };
        let notes = std::sync::Mutex::new(Vec::new());
        let made = run(&file, "", &options, &mut |_, _, _, _| false, &|line| notes.lock().unwrap().push(line.to_string()), &|_| {}).unwrap().unwrap();
        let notes = notes.into_inner().unwrap();
        let top: Vec<&String> = notes.iter().filter(|l| l.starts_with("RINGS") && l.contains("footprints=4")).collect();
        assert_eq!(top.len(), 1, "{notes:#?}");
        assert!(top[0].contains("rings=0") || top[0].contains("rings=4"), "{top:?}");
        let Patched { v, triangles, patch, size, .. } = made;
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let middle = |i: usize| mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
        for (x, z) in [(-0.45, -0.175), (-0.45, 0.175), (0.45, -0.175), (0.45, 0.175)] {
            // The inside: below the top, within the slot's outline.
            let inside: BTreeSet<u32> = (0..triangles.len()).filter(|&i| {
                let m = middle(i);
                m[1] < 0.3 - 0.02 && m[1] > 0.1 && (m[0] - x).abs() < 0.2 && (m[2] - z).abs() < 0.06
            }).map(|i| patch[i]).collect();
            assert_eq!(inside.len(), 4, "the slot at ({x}, {z}): {inside:?}");
            for id in inside {
                let all: Vec<usize> = (0..patch.len()).filter(|&i| patch[i] == id).collect();
                assert!(layout.corners(&patch, &all).is_some_and(|c| (3..=5).contains(&c)), "patch {id} of the slot at ({x}, {z})");
            }
        }
    }

    #[test]
    fn a_notch_through_a_faces_edge_continues_its_walls_across_the_bars() {
        // A slab with a slot too near its long edge for a ring, and a notch through its short edge: the slot's and the
        // notch's walls carry on across the face, so the bars beside them are four-sided pieces.
        let spec = serde_json::json!({"shapes": [
            {"brush": "cube", "size": [2.0, 0.5, 1.0]},
            {"brush": "cube", "at": [-0.4, 0.0, 0.15], "size": [0.6, 1.0, 0.5], "mode": "sub"},
            {"brush": "cube", "at": [1.0, 0.0, 0.0], "size": [0.6, 1.0, 0.4], "mode": "sub"}]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let options = Options { edge: Some(0.1), resolution: 200, patches_only: true, ..Default::default() };
        let notes = std::sync::Mutex::new(Vec::new());
        let made = run(&file, "", &options, &mut |_, _, _, _| false, &|line| notes.lock().unwrap().push(line.to_string()), &|_| {}).unwrap().unwrap();
        let notes = notes.into_inner().unwrap();
        // The top and the bottom: the slot is a footprint without a ring, the notch a notch. The cutters' own walls are
        // outlined by the slab, so they are not notched faces.
        let rings: Vec<&String> = notes.iter().filter(|l| l.starts_with("RINGS")).collect();
        for face in ["(0, 0, 2)", "(0, 0, 3)"] {
            assert!(rings.iter().any(|l| l.contains(face) && l.contains("footprints=1 notches=1 rings=0")), "{face}: {rings:#?}");
        }
        assert!(rings.iter().all(|l| l.contains("face=(0, 0,")), "{rings:#?}");
        let Patched { v, triangles, patch, size, .. } = made;
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let middle = |i: usize| mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
        let top: Vec<usize> = (0..triangles.len()).filter(|&i| middle(i)[1] > 0.24).collect();
        let patch_at = |x: f64, z: f64| top.iter().copied().filter(|&i| (middle(i)[0] - x).hypot(middle(i)[2] - z) < 0.03).map(|i| patch[i]).collect::<BTreeSet<u32>>();
        let corners_of = |id: u32| {
            let all: Vec<usize> = (0..patch.len()).filter(|&i| patch[i] == id).collect();
            layout.corners(&patch, &all)
        };
        // The bar between the slot and the long edge (cut also by the slot's own middle plane, at x = -0.4), and the
        // two bars beside the notch: each a four-sided piece that ends where the walls beside it end.
        for (x, z) in [(-0.25, 0.45), (0.85, 0.35), (0.85, -0.35)] {
            let here = patch_at(x, z);
            assert_eq!(here.len(), 1, "at ({x}, {z}): {here:?}");
            let id = *here.first().unwrap();
            assert_eq!(corners_of(id), Some(4), "the bar at ({x}, {z})");
            let beyond = patch_at(x + if x < 0.0 { 0.35 } else { -0.3 }, z);
            assert!(beyond.is_disjoint(&here), "the bar at ({x}, {z}) runs on past the wall beside it");
        }
    }

    #[test]
    fn a_box_with_two_holes_gets_ring_patches_and_a_grid() {
        let spec = serde_json::json!({"shapes": [
            {"brush": "cube", "size": [2.0, 0.5, 1.0]},
            {"brush": "cylinder", "at": [-0.5, 0.0, 0.0], "size": [0.3, 1.0, 0.3], "mode": "sub"},
            {"brush": "cylinder", "at": [0.5, 0.0, 0.0], "size": [0.3, 1.0, 0.3], "mode": "sub"}]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let options = Options { edge: Some(0.1), resolution: 200, patches_only: true, ..Default::default() };
        let notes = std::sync::Mutex::new(Vec::new());
        let made = run(&file, "", &options, &mut |_, _, _, _| false, &|line| notes.lock().unwrap().push(line.to_string()), &|_| {}).unwrap().unwrap();
        let notes = notes.into_inner().unwrap();
        // The top and the bottom face each get two rings, and lines through both holes and the box's own middle.
        let rings: Vec<&String> = notes.iter().filter(|l| l.starts_with("RINGS")).collect();
        assert_eq!(rings.len(), 2, "{notes:#?}");
        assert!(rings.iter().all(|l| l.contains("footprints=2 notches=0 rings=2") && (l.contains("=[-0.50") && l.contains("0.000, 0.50") || l.contains("-0.000, 0.50"))), "{rings:#?}");
        let Patched { v, triangles, patch, size, .. } = made;
        let edges = edges_of(&triangles);
        let layout = Layout::new(&v, &triangles, &edges, size);
        let middle = |i: usize| mul(triangles[i].iter().fold([0.0; 3], |s, &a| add(s, v[a as usize])), 1.0 / 3.0);
        // The ring of each hole on the top: within a little of its rim, four patches, none of them on the rest.
        let top: Vec<usize> = (0..triangles.len()).filter(|&i| middle(i)[1] > 0.24).collect();
        for x in [-0.5, 0.5] {
            let near = |i: usize| (middle(i)[0] - x).hypot(middle(i)[2]);
            let ring: BTreeSet<u32> = top.iter().filter(|&&i| (0.16..0.2).contains(&near(i))).map(|&i| patch[i]).collect();
            assert_eq!(ring.len(), 4, "ring round the hole at x = {x}: {ring:?}");
            let outside: BTreeSet<u32> = top.iter().filter(|&&i| near(i) > 0.3).map(|&i| patch[i]).collect();
            assert!(ring.is_disjoint(&outside));
        }
        // Every patch on the top is a disk with three to six corners.
        let mut members: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        top.iter().for_each(|&i| members.entry(patch[i]).or_default().push(i));
        for (id, faces) in &members {
            let all: Vec<usize> = (0..patch.len()).filter(|&i| patch[i] == *id).collect();
            if all.len() > faces.len() + faces.len() / 4 {
                continue;
            }
            let corners = layout.corners(&patch, &all);
            assert!(corners.is_some_and(|c| (3..=6).contains(&c)), "patch {id}: corners {corners:?}");
        }
    }

    #[test]
    fn the_rim_distance_is_to_the_nearest_side() {
        let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        assert!((rim_distance(&square, [0.5, -0.25]) - 0.25).abs() < 1e-12);
        assert!((rim_distance(&square, [2.0, 2.0]) - 2f64.sqrt()).abs() < 1e-12);
    }
}
