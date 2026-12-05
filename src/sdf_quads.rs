//! A spike of quad meshing for an SDF Modeler assembly: every box, cylinder and ellipsoid is covered with an even grid of
//! quads, each grid vertex is moved onto the shape's own surface, and a quad is kept when its four corners lie on the
//! combined surface (so not inside another shape, and not in a subtracted hole). The kept corners are then moved onto the
//! combined surface. What is left unmeshed is the band along every join, about as wide as the blend there.

#![allow(dead_code)] // a spike: only its tests use it so far

use crate::sdf_model::{LayerField, Mode, Primitive, PrimitiveKind, Segment, V3};
use std::collections::HashMap;

/// The quads of every primitive's grid in one pool of vertices.
pub struct Patches {
    pub positions: Vec<V3>,
    /// Three or four corners each, running counter-clockwise seen from outside.
    pub faces: Vec<Vec<u32>>,
    /// The primitive each quad came from, as an index into the list `LayerField::primitives` gave.
    pub owner: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct QuadSettings {
    /// The edge length of the quads, in the assembly's units.
    pub edge: f64,
    /// A corner counts as on the surface when the combined distance there is at most this fraction of `edge`.
    pub tolerance: f64,
}

impl Default for QuadSettings {
    fn default() -> Self {
        QuadSettings { edge: 0.15, tolerance: 0.05 }
    }
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// A point of the primitive's own frame in the assembly's.
fn to_world(shape: &Primitive, local: V3) -> V3 {
    let f = &shape.frame;
    [0, 1, 2].map(|i| shape.centre[i] + f[i][0] * local[0] + f[i][1] * local[1] + f[i][2] * local[2])
}

/// The gradient of `distance` by central differences.
pub(crate) fn gradient(distance: &dyn Fn(V3) -> Option<f64>, p: V3, step: f64) -> V3 {
    let mut g = [0.0; 3];
    for a in 0..3 {
        let (mut hi, mut lo) = (p, p);
        hi[a] += step;
        lo[a] -= step;
        g[a] = (distance(hi).unwrap_or(0.0) - distance(lo).unwrap_or(0.0)) / (2.0 * step);
    }
    g
}

/// Moves `p` onto the nearest surface in small steps: each step is the distance read at the point, along the unit gradient (the
/// plain Newton step divides by the gradient's length, which is not 1 in a blend and can overshoot to the next surface over).
pub(crate) fn project_safe(distance: &dyn Fn(V3) -> Option<f64>, p: V3, step: f64) -> V3 {
    let mut p = p;
    for _ in 0..60 {
        let Some(d) = distance(p) else { break };
        if d.abs() < 1e-9 {
            break;
        }
        let g = gradient(distance, p, step);
        let l = length(g);
        if l < 1e-9 {
            break;
        }
        for a in 0..3 {
            p[a] -= d * g[a] / l;
        }
    }
    p
}

/// Moves `p` onto the surface where `distance` is zero, along the gradient.
fn project(distance: &dyn Fn(V3) -> Option<f64>, p: V3, step: f64) -> V3 {
    if auto() {
        return project_safe(distance, p, step);
    }
    let mut p = p;
    for _ in 0..8 {
        let Some(d) = distance(p) else { break };
        if d.abs() < 1e-10 {
            break;
        }
        let g = gradient(distance, p, step);
        let l2 = dot(g, g);
        if l2 < 1e-12 {
            break;
        }
        for a in 0..3 {
            p[a] -= d * g[a] / l2;
        }
    }
    p
}

/// A closed ring of points around an axis: their ids and the angle of each (ascending, one turn in all).
struct Ring {
    ids: Vec<u32>,
    angles: Vec<f64>,
}

/// `count` points at equal angles, `at(angle)` each; one point makes a pole.
fn ring(points: &mut Vec<V3>, count: usize, at: &dyn Fn(f64) -> V3) -> Ring {
    let mut out = Ring { ids: Vec::new(), angles: Vec::new() };
    for k in 0..count {
        let phi = std::f64::consts::TAU * k as f64 / count as f64;
        out.ids.push(points.len() as u32);
        out.angles.push(phi);
        points.push(at(phi));
    }
    out
}

/// The faces between two neighbouring rings: a quad where the two have a point at about the same angle, a triangle where
/// one has a point and the other does not. Equal counts at equal angles give only quads.
fn zip_rings(a: &Ring, b: &Ring, faces: &mut Vec<Vec<u32>>) {
    let (na, nb) = (a.ids.len(), b.ids.len());
    if na == 1 || nb == 1 {
        let (one, many) = if na == 1 { (a.ids[0], &b.ids) } else { (b.ids[0], &a.ids) };
        if many.len() == 1 {
            return;
        }
        for k in 0..many.len() {
            faces.push(vec![one, many[k], many[(k + 1) % many.len()]]);
        }
        return;
    }
    // The shorter ring's points each take a stretch of the longer one: a quad for the first point of the stretch, a
    // triangle for each further one, so only the extra points cost triangles.
    let (small, large) = if na <= nb { (a, b) } else { (b, a) };
    let (ns, nl) = (small.ids.len(), large.ids.len());
    let mut j = 0;
    for i in 0..ns {
        let next = if i + 1 == ns { nl } else { ((i + 1) * nl + ns / 2) / ns };
        let (s0, s1) = (small.ids[i], small.ids[(i + 1) % ns]);
        faces.push(vec![s0, s1, large.ids[(j + 1) % nl], large.ids[j % nl]]);
        for extra in 1..next.saturating_sub(j).max(1) {
            faces.push(vec![s1, large.ids[(j + extra + 1) % nl], large.ids[(j + extra) % nl]]);
        }
        j = next;
    }
}

/// The area vector of a polygon (its corners in order): its normal times twice its area.
fn newell(corners: &[V3]) -> V3 {
    let mut n = [0.0; 3];
    for k in 0..corners.len() {
        let c = cross(corners[k], corners[(k + 1) % corners.len()]);
        for a in 0..3 {
            n[a] += c[a];
        }
    }
    n
}

/// A loop of corners that runs once round an axis in a plane at a constant radius.
struct RingFit {
    centre: V3,
    axis: V3,
    radius: f64,
}

fn fit_ring(positions: &[V3], ids: &[u32], edge: f64) -> Option<RingFit> {
    if ids.len() < 6 {
        return None;
    }
    let points: Vec<V3> = ids.iter().map(|&i| positions[i as usize]).collect();
    let centre = [0, 1, 2].map(|a| points.iter().map(|p| p[a]).sum::<f64>() / points.len() as f64);
    let moved: Vec<V3> = points.iter().map(|p| sub(*p, centre)).collect();
    let normal = newell(&moved);
    let size = length(normal);
    if size < 1e-12 {
        return None;
    }
    let axis = normal.map(|v| v / size);
    let radii: Vec<f64> = moved.iter().map(|p| length(sub(*p, axis.map(|v| v * dot(*p, axis))))).collect();
    let radius = radii.iter().sum::<f64>() / radii.len() as f64;
    let flat = moved.iter().all(|p| dot(*p, axis).abs() < 0.15 * edge);
    let round = radii.iter().all(|r| (r - radius).abs() < 0.15 * edge);
    // The loop must go once round the axis, not back and forth over an arc.
    let helper = if axis[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let e1 = {
        let c = cross(axis, helper);
        let l = length(c);
        c.map(|v| v / l)
    };
    let e2 = cross(axis, e1);
    let turn: f64 = (0..moved.len()).map(|k| wrap(dot(moved[(k + 1) % moved.len()], e2).atan2(dot(moved[(k + 1) % moved.len()], e1)) - dot(moved[k], e2).atan2(dot(moved[k], e1)))).sum();
    let once = (turn.abs() - std::f64::consts::TAU).abs() < 0.3;
    (flat && round && once && radius > 0.5 * edge).then_some(RingFit { centre, axis, radius })
}

/// The angle of `p` about the axis through `centre`, measured from `e1` towards `e2`.
fn angle_about(centre: V3, e1: V3, e2: V3, p: V3) -> f64 {
    let d = sub(p, centre);
    dot(d, e2).atan2(dot(d, e1))
}

/// `a` wrapped into the range from -pi (included) to pi.
fn wrap(a: f64) -> f64 {
    let tau = std::f64::consts::TAU;
    a - tau * ((a + std::f64::consts::PI) / tau).floor()
}

/// The ring's points in order starting at the one nearest `origin`, with their angles from `origin` ascending.
fn ring_from(positions: &[V3], ids: &[u32], centre: V3, e1: V3, e2: V3, origin: f64, reverse: bool) -> Ring {
    let mut ids: Vec<u32> = ids.to_vec();
    if reverse {
        ids.reverse();
    }
    let raw: Vec<f64> = ids.iter().map(|&i| wrap(angle_about(centre, e1, e2, positions[i as usize]) - origin)).collect();
    let start = (0..ids.len()).min_by(|&x, &y| raw[x].abs().total_cmp(&raw[y].abs())).unwrap_or(0);
    let n = ids.len();
    let mut out = Ring { ids: Vec::new(), angles: Vec::new() };
    let mut previous = raw[start];
    let mut angle = raw[start];
    for k in 0..n {
        let i = (start + k) % n;
        if k > 0 {
            angle += wrap(raw[i] - previous).abs();
            previous = raw[i];
        }
        out.ids.push(ids[i]);
        out.angles.push(angle);
    }
    out
}

/// The point on a closed ring of `points` (their angles ascending) at `phi`.
fn sample_ring(points: &[V3], angles: &[f64], phi: f64) -> V3 {
    let tau = std::f64::consts::TAU;
    let n = points.len();
    let mut x = phi;
    while x < angles[0] {
        x += tau;
    }
    while x >= angles[0] + tau {
        x -= tau;
    }
    let mut i = 0;
    while i + 1 < n && angles[i + 1] <= x {
        i += 1;
    }
    let next_angle = if i + 1 < n { angles[i + 1] } else { angles[0] + tau };
    let t = ((x - angles[i]) / (next_angle - angles[i]).max(1e-12)).clamp(0.0, 1.0);
    let (p, q) = (points[i], points[(i + 1) % n]);
    [0, 1, 2].map(|a| p[a] + (q[a] - p[a]) * t)
}

/// The point (x, y, z, radius) of a Bezier segment at `t`, and its direction of travel.
fn bezier(segment: &Segment, t: f64) -> ([f64; 4], V3) {
    let u = 1.0 - t;
    let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    let slopes = [3.0 * u * u, 6.0 * u * t, 3.0 * t * t];
    let point = [0, 1, 2, 3].map(|a| (0..4).map(|k| weights[k] * segment[k][a]).sum::<f64>());
    let direction = [0, 1, 2].map(|a| (0..3).map(|k| slopes[k] * (segment[k + 1][a] - segment[k][a])).sum::<f64>());
    (point, direction)
}

/// A tube along Bezier segments: rings around the curve (their counts follow the radius) with hemispherical ends.
fn tube_grid(segments: &[Segment], edge: f64, points: &mut Vec<V3>, faces: &mut Vec<Vec<u32>>) {
    // Samples along the curve with their arc length so far.
    let mut samples: Vec<([f64; 4], V3, f64)> = Vec::new();
    let mut travelled = 0.0;
    for segment in segments {
        for k in 0..=48 {
            if k == 0 && !samples.is_empty() {
                continue;
            }
            let (p, d) = bezier(segment, k as f64 / 48.0);
            if let Some((last, _, _)) = samples.last() {
                travelled += length(sub([p[0], p[1], p[2]], [last[0], last[1], last[2]]));
            }
            samples.push((p, d, travelled));
        }
    }
    if samples.len() < 2 || travelled < 1e-9 {
        return;
    }
    let rows = cells(travelled, edge).max(2);
    // The rows' centres and radii along the curve, then each row's direction from its neighbours (the curve's own
    // derivative is zero where control points are repeated).
    let mut centres: Vec<(V3, f64)> = Vec::new();
    for i in 0..=rows {
        let wanted = travelled * i as f64 / rows as f64;
        let at = samples.iter().position(|s| s.2 >= wanted).unwrap_or(samples.len() - 1).max(1);
        let (a, b) = (&samples[at - 1], &samples[at]);
        let f = ((wanted - a.2) / (b.2 - a.2).max(1e-12)).clamp(0.0, 1.0);
        let mix = |x: f64, y: f64| x + (y - x) * f;
        centres.push(([mix(a.0[0], b.0[0]), mix(a.0[1], b.0[1]), mix(a.0[2], b.0[2])], mix(a.0[3], b.0[3]).max(0.01)));
    }
    let unit = |v: V3| {
        let l = length(v).max(1e-30);
        v.map(|x| x / l)
    };
    let mut axis_rings: Vec<(V3, V3, V3, V3, f64)> = Vec::new();
    let mut normal = [0.0; 3];
    for i in 0..=rows {
        let tangent = unit(sub(centres[(i + 1).min(rows)].0, centres[i.saturating_sub(1)].0));
        if i == 0 {
            let helper = if tangent[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
            normal = unit(cross(tangent, helper));
        } else {
            normal = unit(sub(normal, tangent.map(|x| x * dot(normal, tangent))));
        }
        axis_rings.push((centres[i].0, tangent, normal, cross(tangent, normal), centres[i].1));
    }
    let around = |radius: f64| ((std::f64::consts::TAU * radius / edge).round() as usize).max(5);
    let make = |points: &mut Vec<V3>, centre: V3, n: V3, b: V3, radius: f64, count: usize| {
        ring(points, count, &|phi: f64| [0, 1, 2].map(|a| centre[a] + radius * (phi.cos() * n[a] + phi.sin() * b[a])))
    };
    let body: Vec<Ring> = axis_rings.iter().map(|(c, _, n, b, r)| make(points, *c, *n, *b, *r, around(*r))).collect();
    for pair in body.windows(2) {
        zip_rings(&pair[0], &pair[1], faces);
    }
    // The ends: rings shrinking to a point, as on a sphere.
    for (end, sign) in [(0usize, -1.0), (axis_rings.len() - 1, 1.0)] {
        let (c, t, n, b, r) = axis_rings[end];
        let steps = cells(std::f64::consts::FRAC_PI_2 * r, edge).max(2);
        let mut previous = Ring { ids: body[end].ids.clone(), angles: body[end].angles.clone() };
        for k in 1..=steps {
            let theta = std::f64::consts::FRAC_PI_2 * k as f64 / steps as f64;
            let centre = [0, 1, 2].map(|a| c[a] + sign * t[a] * r * theta.sin());
            let radius = r * theta.cos();
            let count = if k == steps { 1 } else { around(radius).min(previous.ids.len()) };
            let next = make(points, centre, n, b, radius, count);
            zip_rings(&previous, &next, faces);
            previous = next;
        }
    }
}

/// A grid of `nu` x `nv` cells over `at(u, v)`, u and v in 0 to 1: its points and its quads (indices into the points).
fn grid(nu: usize, nv: usize, at: &dyn Fn(f64, f64) -> V3, points: &mut Vec<V3>, quads: &mut Vec<Vec<u32>>) {
    let base = points.len() as u32;
    for j in 0..=nv {
        for i in 0..=nu {
            points.push(at(i as f64 / nu as f64, j as f64 / nv as f64));
        }
    }
    let index = |i: usize, j: usize| base + (j * (nu + 1) + i) as u32;
    for j in 0..nv {
        for i in 0..nu {
            quads.push(vec![index(i, j), index(i + 1, j), index(i + 1, j + 1), index(i, j + 1)]);
        }
    }
}

fn cells(length: f64, edge: f64) -> usize {
    ((length / edge).round() as usize).max(1)
}

/// The even grids that cover the primitive's plain surface, in the primitive's own frame.
fn local_grids(kind: PrimitiveKind, half: V3, edge: f64, pole: Option<usize>, segments: &[Segment]) -> (Vec<V3>, Vec<Vec<u32>>) {
    let (mut points, mut quads) = (Vec::new(), Vec::new());
    match kind {
        PrimitiveKind::Tube => tube_grid(segments, edge, &mut points, &mut quads),
        PrimitiveKind::Polygon => {} // `primitives` lists none
        PrimitiveKind::Box => {
            for axis in 0..3 {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                for side in [-1.0, 1.0] {
                    let at = |a: f64, b: f64| {
                        let mut p = [0.0; 3];
                        p[axis] = side * half[axis];
                        p[u] = (2.0 * a - 1.0) * half[u];
                        p[v] = (2.0 * b - 1.0) * half[v];
                        p
                    };
                    grid(cells(2.0 * half[u], edge), cells(2.0 * half[v], edge), &at, &mut points, &mut quads);
                }
            }
        }
        PrimitiveKind::Sphere => match pole {
            Some(axis) => {
                // Rings around the pole axis, so a cut across it (where a cylinder on that axis meets the sphere) is a ring.
                let (b, c) = ((axis + 1) % 3, (axis + 2) % 3);
                let across = 0.5 * (half[b] + half[c]);
                let rows = cells(std::f64::consts::PI * half[0].max(half[1]).max(half[2]), edge).max(4);
                let mut rings: Vec<Ring> = Vec::new();
                for j in 0..=rows {
                    let theta = std::f64::consts::PI * j as f64 / rows as f64;
                    let count = if j == 0 || j == rows { 1 } else { ((std::f64::consts::TAU * across * theta.sin() / edge).round() as usize).max(3) };
                    let at = |phi: f64| {
                        let mut p = [0.0; 3];
                        p[axis] = half[axis] * theta.cos();
                        p[b] = half[b] * theta.sin() * phi.cos();
                        p[c] = half[c] * theta.sin() * phi.sin();
                        p
                    };
                    rings.push(ring(&mut points, count, &at));
                }
                for pair in rings.windows(2) {
                    zip_rings(&pair[0], &pair[1], &mut quads);
                }
            }
            None => {
                let n = cells(std::f64::consts::FRAC_PI_2 * half[0].max(half[1]).max(half[2]), edge).max(2);
                for axis in 0..3 {
                    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                    for side in [-1.0, 1.0] {
                        let at = |a: f64, b: f64| {
                            // The cube face, then pushed out onto the unit sphere.
                            let mut c = [0.0; 3];
                            c[axis] = side;
                            c[u] = 2.0 * a - 1.0;
                            c[v] = 2.0 * b - 1.0;
                            // Tangent warp so the cells stay about equal in size.
                            let warp = |t: f64| (t * std::f64::consts::FRAC_PI_4).tan();
                            c[u] = warp(c[u]);
                            c[v] = warp(c[v]);
                            let l = length(c);
                            [0, 1, 2].map(|k| c[k] / l * half[k])
                        };
                        grid(n, n, &at, &mut points, &mut quads);
                    }
                }
            }
        },
        PrimitiveKind::Cylinder => {
            // Rings around the Y axis: the side is rows of equal rings, each cap is rings shrinking to its middle.
            let across = 0.5 * (half[0] + half[2]);
            let around = ((std::f64::consts::TAU * across / edge).round() as usize).max(6);
            let ring_at = |y: f64, scale: f64, count: usize, points: &mut Vec<V3>| ring(points, count, &|phi: f64| [half[0] * scale * phi.cos(), y, half[2] * scale * phi.sin()]);
            let rows = cells(2.0 * half[1], edge);
            let side: Vec<Ring> = (0..=rows).map(|r| ring_at(-half[1] + 2.0 * half[1] * r as f64 / rows as f64, 1.0, around, &mut points)).collect();
            for pair in side.windows(2) {
                zip_rings(&pair[0], &pair[1], &mut quads);
            }
            let steps = cells(across, edge);
            for y in [-half[1], half[1]] {
                let mut rings = vec![ring_at(y, 1.0, around, &mut points)];
                for k in 1..=steps {
                    let scale = 1.0 - k as f64 / steps as f64;
                    let count = if k == steps { 1 } else { ((around as f64 * scale).round() as usize).max(3) };
                    rings.push(ring_at(y, scale, count, &mut points));
                }
                for pair in rings.windows(2) {
                    zip_rings(&pair[0], &pair[1], &mut quads);
                }
            }
        }
    }
    (points, quads)
}

/// Covers the shapes of `field` with faces of about `settings.edge`, and keeps those that lie on the whole's surface.
/// A smooth blend moves the whole's surface away from the shapes' own by up to a quarter of its width, so a corner counts
/// as on it within that much; a face near a join then fits more than one shape, and goes to the shape whose own surface is
/// the closest to it there, which puts the seam between two shapes where their surfaces are equally far.
pub fn patches(field: &LayerField, shapes: &[Primitive], settings: QuadSettings) -> Patches {
    let total = |p: V3| field.assembly_distance(p);
    let base_tolerance = settings.tolerance * settings.edge;
    // The shapes once each (a repeat or mirror has copies that share a path).
    let mut distinct: Vec<usize> = Vec::new();
    for (i, shape) in shapes.iter().enumerate() {
        if !distinct.iter().any(|&j| shapes[j].path == shape.path) {
            distinct.push(i);
        }
    }
    // How far the whole's surface can be from a shape's own at `p`: a blend moves it by up to a quarter of its width and an
    // emboss or deboss by its depth, but only within reach of that shape's surface.
    let blend_share: f64 = std::env::var("GEODE_QUAD_BLEND_SHARE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.26);
    let tolerance_at = |p: V3| -> f64 {
        let widest = distinct
            .iter()
            .filter_map(|&j| {
                let d = field.node_distance(&shapes[j].path, p)?.abs();
                let reach = shapes[j].blend + shapes[j].strength;
                (d < reach + base_tolerance).then_some(blend_share * shapes[j].blend + shapes[j].strength)
            })
            .fold(0.0, f64::max);
        base_tolerance + widest
    };
    let step = settings.edge * 1e-3;
    let poles = sphere_poles(shapes, settings.edge);
    let active: Vec<usize> = (0..shapes.len()).filter(|&i| !shapes[i].complicated && matches!(shapes[i].mode, Mode::Add | Mode::Sub | Mode::Intersect)).collect();
    let own = |shape: usize, p: V3| field.node_distance(&shapes[shape].path, p);
    // Trim every grid along the curve where its shape's surface meets the others', instead of dropping the cells near it.
    let clip = clip_on();
    // How far a point of shape `index`'s surface is on the visible side: above zero where it is not buried, zero on the curve.
    // At each level of the tree the siblings combine in order, so a node only hides or cuts what came before it: an added node is
    // seen outside the added ones before it and outside what comes after it (added and subtracted) and inside what intersects
    // after it; a subtracted or intersecting node is seen inside the material that the ones before it make, as well as clear of
    // what comes after it. A group is one node at its own level (its children combine inside it), and applies from there.
    let modes: HashMap<Vec<usize>, Mode> = field.node_modes().into_iter().collect();
    let mut kids: HashMap<Vec<usize>, Vec<usize>> = HashMap::new();
    for path in modes.keys() {
        kids.entry(path[..path.len() - 1].to_vec()).or_default().push(path[path.len() - 1]);
    }
    let margin = |index: usize, p: V3| -> f64 {
        let path = &shapes[index].path;
        let mut m = f64::INFINITY;
        for depth in 0..path.len() {
            let parent = &path[..depth];
            let mine = path[depth];
            let my_mode = modes.get(&path[..=depth]).copied().unwrap_or(Mode::Add);
            let siblings: Vec<usize> = kids.get(parent).map(|v| v.iter().copied().filter(|&k| k != mine).collect()).unwrap_or_default();
            let first = !siblings.iter().any(|&k| k < mine);
            let cutter = !first && matches!(my_mode, Mode::Sub | Mode::Intersect);
            // The material the earlier siblings make (sharp, in order); the node is seen outside it (added) or inside it (cutting).
            let mut before = f64::INFINITY;
            let mut later_limit = f64::INFINITY;
            let mut ordered = siblings;
            ordered.sort_unstable();
            for k in ordered {
                let sibling = [parent, &[k]].concat();
                let (Some(&mode), Some(d)) = (modes.get(&sibling), field.node_distance(&sibling, p)) else { continue };
                if k < mine {
                    before = match mode {
                        Mode::Add => before.min(d),
                        Mode::Sub => before.max(-d),
                        Mode::Intersect => before.max(d),
                        _ => before,
                    };
                } else if matches!(mode, Mode::Add | Mode::Sub) {
                    later_limit = later_limit.min(d);
                } else if mode == Mode::Intersect {
                    later_limit = later_limit.min(-d);
                }
            }
            m = m.min(later_limit);
            if before.is_finite() {
                m = m.min(if cutter { -before } else { before });
            } else if cutter {
                m = f64::NEG_INFINITY;
            }
        }
        m
    };
    let mut candidates: Vec<(usize, Vec<V3>)> = Vec::new();
    for &index in &active {
        if stop() {
            break;
        }
        let shape = &shapes[index];
        let (local, faces) = local_grids(shape.kind, shape.half, settings.edge, poles[index], &shape.segments);
        let on_shape: Vec<V3> = local.iter().map(|p| project(&|q| own(index, q), to_world(shape, *p), step)).collect();
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() && shape.kind == PrimitiveKind::Tube {
            let on_total = on_shape.iter().filter(|p| total(**p).is_some_and(|d| d.abs() <= tolerance_at(**p))).count();
            let moved = local.iter().zip(&on_shape).map(|(a, b)| length(sub(*a, *b))).fold(0.0, f64::max);
            eprintln!("  tube: {} points, {} faces, {on_total} on the surface, moved at most {moved:.3}; first {:?} -> {:?}", local.len(), faces.len(), local.first(), on_shape.first());
            let mut order: Vec<usize> = (0..local.len()).collect();
            order.sort_by(|&x, &y| length(sub(local[y], on_shape[y])).total_cmp(&length(sub(local[x], on_shape[x]))));
            for &k in order.iter().take(3) {
                eprintln!("    point {k}: {:.3?} -> {:.3?}, own before {:?}", local[k], on_shape[k], own(index, local[k]));
            }
            eprintln!("    segments: {:?}", shape.segments.iter().map(|s| s.map(|r| r.map(|v| (v * 1000.0).round() / 1000.0))).collect::<Vec<_>>());
        }
        if clip {
            let n = on_shape.len();
            let valid: Vec<bool> = on_shape.iter().map(|p| total(*p).is_some_and(|d| d.abs() <= tolerance_at(*p))).collect();
            let m: Vec<f64> = on_shape.iter().map(|p| margin(index, *p)).collect();
            let mut inside: Vec<bool> = (0..n).map(|c| valid[c] && m[c] >= 0.0).collect();
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() && shape.kind == PrimitiveKind::Tube {
                let mut who: std::collections::BTreeMap<usize, usize> = Default::default();
                for c in 0..n {
                    if m[c] < 0.0 {
                        let j = active.iter().copied().filter(|&j| shapes[j].path != shape.path).min_by(|&x, &y| own(x, on_shape[c]).unwrap_or(f64::INFINITY).total_cmp(&own(y, on_shape[c]).unwrap_or(f64::INFINITY))).unwrap();
                        *who.entry(j).or_default() += 1;
                    }
                }
                eprintln!("  tube corners buried by shape: {who:?}");
                let c = (0..n).find(|&c| m[c] < 0.0).unwrap();
                eprintln!("  e.g. corner {:?} margin {} own of the buriers: {:?}", on_shape[c], m[c], who.keys().map(|&j| (j, own(j, on_shape[c]), shapes[j].kind)).collect::<Vec<_>>());
            }
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                eprintln!("  shape {index} ({:?}, {:?}): {n} corners, {} off the whole's surface, {} buried, {} faces", shape.kind, shape.mode, valid.iter().filter(|v| !**v).count(), (0..n).filter(|&c| valid[c] && m[c] < 0.0).count(), faces.len());
            }
            // Where the edge from the visible corner `u` to the buried corner `w` meets the curve: how far along, and where.
            let crossing = |u: usize, w: usize| -> (f64, V3) {
                let at = |t: f64| project(&|q| own(index, q), [0, 1, 2].map(|a| on_shape[u][a] + t * (on_shape[w][a] - on_shape[u][a])), step);
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..16 {
                    let mid = 0.5 * (lo + hi);
                    if margin(index, at(mid)) >= 0.0 { lo = mid } else { hi = mid }
                }
                (lo, at(lo))
            };
            let mut edges: HashMap<(usize, usize), (f64, V3)> = HashMap::new();
            for face in &faces {
                for k in 0..face.len() {
                    let (a, b) = (face[k] as usize, face[(k + 1) % face.len()] as usize);
                    if inside[a] != inside[b] {
                        let (u, w) = if inside[a] { (a, b) } else { (b, a) };
                        if valid[w] {
                            edges.entry((u, w)).or_insert_with(|| crossing(u, w));
                        }
                    }
                }
            }
            // A crossing close to a corner moves that corner onto the curve instead of cutting a sliver.
            let mut pos = on_shape.clone();
            let mut on_curve: std::collections::HashSet<usize> = Default::default();
            let mut best: HashMap<usize, (f64, V3, bool)> = HashMap::new();
            for (&(u, w), &(t, q)) in &edges {
                for (corner, distance, pulled) in [(u, t, false), (w, 1.0 - t, true)] {
                    if distance < 0.2 && best.get(&corner).is_none_or(|b| distance < b.0) {
                        best.insert(corner, (distance, q, pulled));
                    }
                }
            }
            for (corner, (_, q, pulled)) in best {
                pos[corner] = q;
                on_curve.insert(corner);
                if pulled {
                    inside[corner] = true;
                }
            }
            for face in faces {
                let mut polygon: Vec<V3> = Vec::new();
                let mut whole = true;
                for k in 0..face.len() {
                    let (a, b) = (face[k] as usize, face[(k + 1) % face.len()] as usize);
                    if inside[a] {
                        polygon.push(pos[a]);
                    }
                    if inside[a] != inside[b] {
                        let (u, w) = if inside[a] { (a, b) } else { (b, a) };
                        if on_curve.contains(&u) {
                            continue;
                        }
                        match edges.get(&(u, w)) {
                            Some(&(_, q)) => polygon.push(q),
                            None => {
                                whole = false;
                                break;
                            }
                        }
                    }
                }
                polygon.dedup_by(|x, y| length(sub(*x, *y)) < 1e-9);
                if std::env::var_os("GEODE_QUAD_RING").is_some() && polygon.iter().any(|p| (p[1] - 0.03).abs() < 0.03 && ((p[0] * p[0] + p[2] * p[2]).sqrt() - 0.455).abs() < 0.03) {
                    eprintln!("  ring face of shape {index} ({:?}, {:?}), whole {whole}, {} corners, y {:.3?}", shape.kind, shape.mode, polygon.len(), polygon.iter().map(|p| p[1]).collect::<Vec<_>>());
                }
                if whole && polygon.len() >= 3 && polygon.first().zip(polygon.last()).is_none_or(|(x, y)| length(sub(*x, *y)) > 1e-9) {
                    candidates.push((index, polygon));
                }
            }
            continue;
        }
        // A corner is kept when it is on the whole's surface and this shape's own surface is the closest to it there.
        let keep: Vec<bool> = on_shape
            .iter()
            .map(|p| {
                if !total(*p).is_some_and(|d| d.abs() <= tolerance_at(*p)) {
                    return false;
                }
                let on_hull = project(&total, *p, step);
                let mine = own(index, on_hull).map_or(f64::INFINITY, f64::abs);
                active.iter().all(|&other| {
                    other == index || shapes[other].path == shapes[index].path || {
                        let theirs = own(other, on_hull).map_or(f64::INFINITY, f64::abs);
                        mine < theirs - 1e-9 || (mine <= theirs + 1e-9 && index < other)
                    }
                })
            })
            .collect();
        for face in faces {
            if face.iter().all(|&c| keep[c as usize]) {
                candidates.push((index, face.iter().map(|&c| on_shape[c as usize]).collect()));
            }
        }
    }
    let mut pool = Patches { positions: Vec::new(), faces: Vec::new(), owner: Vec::new() };
    let mut weld: HashMap<[i64; 3], u32> = HashMap::new();
    let quantum = settings.edge * 1e-4;
    let mut before: Vec<V3> = Vec::new();
    let mut shape_of: Vec<usize> = Vec::new();
    for (index, corners) in candidates {
        let ids: Vec<u32> = corners
            .iter()
            .map(|p| {
                let key = p.map(|v| (v / quantum).round() as i64);
                *weld.entry(key).or_insert_with(|| {
                    pool.positions.push(*p);
                    before.push(*p);
                    shape_of.push(index);
                    (pool.positions.len() - 1) as u32
                })
            })
            .collect();
        if (0..ids.len()).any(|a| (a + 1..ids.len()).any(|b| ids[a] == ids[b])) {
            continue;
        }
        pool.faces.push(ids);
        pool.owner.push(index as u32);
    }
    // The kept corners onto the combined surface, then each face turned to face out of the shape.
    let total_distance = |p: V3| field.assembly_distance(p);
    // With trimmed grids a corner that cannot be moved onto the surface nearby is not moved, and the faces on it are left to the
    // fill: moving it all the way would jump it to another wall (next to a thin shell the surface has two sides).
    let mut stuck = vec![false; pool.positions.len()];
    for (i, p) in pool.positions.iter_mut().enumerate() {
        if clip && std::env::var_os("GEODE_BOTH").is_some() {
            // Along the shape's own normal, both ways, to the closer surface.
            let index = shape_of[i];
            let g = gradient(&|q| own(index, q), *p, step);
            let n = g.map(|v| v / length(g).max(1e-30));
            let limit = 2.0 * tolerance_at(*p).max(settings.edge);
            match project_both_ways(&total_distance, *p, n, limit, 0.25 * settings.edge) {
                Some(q) => *p = q,
                None => stuck[i] = true,
            }
        } else if clip {
            let limit = 2.0 * tolerance_at(*p).max(settings.edge);
            // The plain projection is what the nearest-surface step gives; small steps find the surface nearby when it jumps.
            let plain = project(&total_distance, *p, step);
            match project_near(&total_distance, *p, step, 0.25 * settings.edge, limit) {
                Some(near) if length(sub(near, plain)) > (0.3 * settings.edge).max(0.05) => *p = near,
                Some(_) => *p = plain,
                None => stuck[i] = true,
            }
        } else {
            *p = project(&total_distance, *p, step);
        }
    }
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        let mut where_: Vec<V3> = pool.positions.iter().zip(&stuck).filter(|(_, s)| **s).map(|(p, _)| *p).collect();
        where_.sort_by(|a, b| a[1].total_cmp(&b[1]));
        eprintln!("  {} of {} corners could not be moved onto the surface nearby; first {:.3?}", where_.len(), stuck.len(), where_.iter().take(4).collect::<Vec<_>>());
    }
    // A face the move onto the surface folds or crushes is dropped, and the fill takes its place.
    let edge_stretch: f64 = std::env::var("GEODE_EDGE_STRETCH").ok().and_then(|v| v.parse().ok()).unwrap_or(if auto() { 3.0 } else { 1e9 });
    let mut kept = Vec::new();
    for (mut face, owner) in std::mem::take(&mut pool.faces).into_iter().zip(std::mem::take(&mut pool.owner)) {
        if face.iter().any(|&i| stuck[i as usize]) {
            continue;
        }
        let c: Vec<V3> = face.iter().map(|&i| pool.positions[i as usize]).collect();
        let was: Vec<V3> = face.iter().map(|&i| before[i as usize]).collect();
        let (now, then) = (newell(&c), newell(&was));
        if dot(now, then) < 0.5 * length(now) * length(then) || length(now) < 0.25 * length(then) {
            continue;
        }
        // A corner that the projection landed closer to another shape's own surface than to this shape's own (a wall corner next
        // to a thin neighbour, thrown onto it) makes the face that neighbour's, not this shape's: the fill covers the place.
        if clip && std::env::var_os("GEODE_SNAP_DROP").is_some() {
            let me = owner as usize;
            let snapped = (0..c.len()).any(|k| {
                length(sub(c[k], was[k])) > 0.3 * settings.edge && {
                    let mine = own(me, c[k]).map_or(f64::INFINITY, f64::abs);
                    active.iter().any(|&j| j != me && shapes[j].path != shapes[me].path && shapes[j].mode == Mode::Add && own(j, c[k]).is_some_and(|d| d.abs() < mine.min(0.25 * settings.edge)))
                }
            });
            if snapped {
                continue;
            }
        }
        // One corner thrown onto a thin neighbour's surface stretches an edge of the face: that is not this shape's surface.
        if clip && (0..c.len()).any(|k| {
            let k2 = (k + 1) % c.len();
            length(sub(c[k], c[k2])) > edge_stretch * length(sub(was[k], was[k2])).max(0.5 * settings.edge)
        }) {
            continue;
        }
        let centre = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
        let outward = gradient(&total_distance, centre, step);
        if dot(now, outward) < 0.0 {
            face.reverse();
        }
        kept.push((face, owner));
    }
    for (face, owner) in kept {
        pool.faces.push(face);
        pool.owner.push(owner);
    }
    pool
}

/// For each shape, the local axis a sphere's rings should run around: that of a cylinder on the same axis (so a cut
/// where the cylinder meets the sphere is a clean ring), when the sphere is round about it.
fn sphere_poles(shapes: &[Primitive], edge: f64) -> Vec<Option<usize>> {
    shapes
        .iter()
        .map(|sphere| {
            if sphere.kind != PrimitiveKind::Sphere || sphere.complicated {
                return None;
            }
            let column = |shape: &Primitive, a: usize| [shape.frame[0][a], shape.frame[1][a], shape.frame[2][a]];
            shapes.iter().filter(|c| c.kind == PrimitiveKind::Cylinder && !c.complicated).find_map(|cylinder| {
                let axis = column(cylinder, 1);
                let offset = sub(sphere.centre, cylinder.centre);
                let aside = length(sub(offset, axis.map(|v| v * dot(offset, axis))));
                if aside > 0.01 * edge {
                    return None;
                }
                let local = (0..3).find(|&a| dot(column(sphere, a), axis).abs() > 0.999)?;
                let (b, c) = ((local + 1) % 3, (local + 2) % 3);
                ((sphere.half[b] - sphere.half[c]).abs() < 1e-9).then_some(local)
            })
        })
        .collect()
}

/// The patches with their gaps filled: polygons (quads where the filling pairs up well, else triangles) in one pool.
pub struct Hull {
    pub positions: Vec<V3>,
    pub faces: Vec<Vec<u32>>,
    pub report: FillReport,
}

#[derive(Debug, Default)]
pub struct FillReport {
    /// Borders of the patches, the groups of them that make one gap, and the gaps filled and left alone.
    pub loops: usize,
    pub gaps: usize,
    pub filled: usize,
    pub skipped: usize,
    /// Gaps closed by ring strips.
    pub strips: usize,
    /// The filler's triangles before refining.
    pub filler_triangles: usize,
    /// Faces turned round to agree with their neighbours, and thin triangles collapsed.
    pub turned: usize,
    pub collapsed: usize,
}

fn centroid3(a: V3, b: V3, c: V3) -> V3 {
    [0, 1, 2].map(|i| (a[i] + b[i] + c[i]) / 3.0)
}

/// Directed edges the patches use only in one direction, chained into loops. Each loop runs with its quads on the left,
/// so the unmeshed surface is on the right.
fn border_loops(faces: &[Vec<u32>]) -> Vec<Vec<u32>> {
    let mut directed: HashMap<(u32, u32), bool> = HashMap::new();
    for face in faces {
        for k in 0..face.len() {
            directed.insert((face[k], face[(k + 1) % face.len()]), true);
        }
    }
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(a, b) in directed.keys() {
        if !directed.contains_key(&(b, a)) {
            next.entry(a).or_default().push(b);
        }
    }
    // The same loops every run: where a corner has several ways out, the lowest corner is taken first.
    for outs in next.values_mut() {
        outs.sort_unstable_by(|x, y| y.cmp(x));
    }
    let mut starts: Vec<u32> = next.keys().copied().collect();
    starts.sort_unstable();
    let mut loops = Vec::new();
    for start in starts {
        while let Some(first) = next.get_mut(&start).and_then(|v| v.pop()) {
            let mut chain = vec![start];
            let mut at = first;
            while at != start {
                chain.push(at);
                let Some(step) = next.get_mut(&at).and_then(|v| v.pop()) else { break };
                at = step;
            }
            if at == start && chain.len() >= 3 {
                loops.push(chain);
            }
        }
    }
    loops
}

/// A triangulation of the polygon `ring` (corner ids, the gap on the left) with the least total area, as triangles of
/// ids; triangles that repeat a corner (a keyhole's bridge) are left out.
fn triangulate(positions: &[V3], outward: &[V3], ring: &[u32]) -> Vec<[u32; 3]> {
    let n = ring.len();
    let point = |i: usize| positions[ring[i] as usize];
    // A triangle that faces into the shape costs far more than any that faces out.
    let area = |i: usize, k: usize, j: usize| {
        let normal = cross(sub(point(k), point(i)), sub(point(j), point(i)));
        let up = [0, 1, 2].map(|a| outward[ring[i] as usize][a] + outward[ring[k] as usize][a] + outward[ring[j] as usize][a]);
        let size = 0.5 * length(normal);
        if dot(normal, up) < 0.0 { 1000.0 * size + 1e-3 } else { size }
    };
    let mut best = vec![0.0f64; n * n];
    let mut split = vec![0usize; n * n];
    for span in 2..n {
        for i in 0..n - span {
            let j = i + span;
            let mut least = f64::INFINITY;
            for k in i + 1..j {
                let cost = best[i * n + k] + best[k * n + j] + area(i, k, j);
                if cost < least {
                    least = cost;
                    split[i * n + j] = k;
                }
            }
            best[i * n + j] = least;
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![(0usize, n - 1)];
    while let Some((i, j)) = stack.pop() {
        if j < i + 2 {
            continue;
        }
        let k = split[i * n + j];
        let tri = [ring[i], ring[k], ring[j]];
        if tri[0] != tri[1] && tri[1] != tri[2] && tri[0] != tri[2] {
            out.push(tri);
        }
        stack.push((i, k));
        stack.push((k, j));
    }
    out
}

/// Joins `loop_ids` into `ring` through the closest pair of corners (a keyhole), so one polygon holds both.
fn bridge(positions: &[V3], ring: &[u32], loop_ids: &[u32]) -> Vec<u32> {
    let mut best = (f64::INFINITY, 0, 0);
    for (i, &a) in ring.iter().enumerate() {
        for (j, &b) in loop_ids.iter().enumerate() {
            let d = length(sub(positions[a as usize], positions[b as usize]));
            if d < best.0 {
                best = (d, i, j);
            }
        }
    }
    let (_, i, j) = best;
    let mut out: Vec<u32> = ring[..=i].to_vec();
    out.extend(loop_ids[j..].iter().chain(&loop_ids[..j]));
    out.push(loop_ids[j]);
    out.push(ring[i]);
    out.extend(&ring[i + 1..]);
    out
}

/// The triangles whose normal points into the shape, for finding where a fill goes wrong.
fn count_inward(field: &LayerField, positions: &[V3], triangles: &[[u32; 3]], step: f64) -> usize {
    triangles
        .iter()
        .filter(|t| {
            let c = t.map(|i| positions[i as usize]);
            let normal = cross(sub(c[1], c[0]), sub(c[2], c[0]));
            let centre = [0, 1, 2].map(|a| (c[0][a] + c[1][a] + c[2][a]) / 3.0);
            dot(normal, gradient(&|p| field.assembly_distance(p), centre, step)) < 0.0
        })
        .count()
}

/// Rows of faces between two coaxial rings that are the borders of two patches: the rings themselves are the first and
/// last row, the rows between them are new points moved onto the surface, and the counts change gradually from one ring's
/// to the other's, with a triangle wherever a point is added or dropped.
#[allow(clippy::too_many_arguments)]
fn ring_strip(positions: &mut Vec<V3>, a_ids: &[u32], b_ids: &[u32], fit_a: &RingFit, _fit_b: &RingFit, total: &dyn Fn(V3) -> Option<f64>, step: f64, edge: f64) -> Vec<Vec<u32>> {
    let (axis, centre) = (fit_a.axis, fit_a.centre);
    let helper = if axis[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let e1 = {
        let c = cross(axis, helper);
        let l = length(c);
        c.map(|v| v / l)
    };
    let e2 = cross(axis, e1);
    let origin = angle_about(centre, e1, e2, positions[a_ids[0] as usize]);
    let a = ring_from(positions, a_ids, centre, e1, e2, origin, false);
    // The other loop runs the opposite way round when the gap is between them.
    let turn_b: f64 = (0..b_ids.len()).map(|k| wrap(angle_about(centre, e1, e2, positions[b_ids[(k + 1) % b_ids.len()] as usize]) - angle_about(centre, e1, e2, positions[b_ids[k] as usize]))).sum();
    let b = ring_from(positions, b_ids, centre, e1, e2, origin, turn_b < 0.0);
    let points = |r: &Ring, positions: &[V3]| -> Vec<V3> { r.ids.iter().map(|&i| positions[i as usize]).collect() };
    let (pa, pb) = (points(&a, positions), points(&b, positions));
    let mean_gap = (0..a.ids.len()).map(|k| length(sub(pa[k], sample_ring(&pb, &b.angles, a.angles[k])))).sum::<f64>() / a.ids.len() as f64;
    let rows = ((1.2 * mean_gap / edge).round() as usize).max(1);
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        eprintln!("  ring strip: {} and {} points, {rows} rows, mean gap {mean_gap:.3}, radii {:.3} and {:.3}, centres {:?} {:?}", a.ids.len(), b.ids.len(), fit_a.radius, _fit_b.radius, fit_a.centre, _fit_b.centre);
    }
    let mut strip = Vec::new();
    let mut previous = Ring { ids: a.ids.clone(), angles: a.angles.clone() };
    for r in 1..rows {
        let t = r as f64 / rows as f64;
        let count = ((a.ids.len() as f64 + (b.ids.len() as f64 - a.ids.len() as f64) * t).round() as usize).max(3);
        let mut row = Ring { ids: Vec::new(), angles: Vec::new() };
        for k in 0..count {
            let phi = std::f64::consts::TAU * k as f64 / count as f64;
            let (p, q) = (sample_ring(&pa, &a.angles, phi), sample_ring(&pb, &b.angles, phi));
            let lerp = [0, 1, 2].map(|i| p[i] + (q[i] - p[i]) * t);
            positions.push(project(total, lerp, step));
            row.ids.push(positions.len() as u32 - 1);
            row.angles.push(phi);
        }
        zip_rings(&previous, &row, &mut strip);
        previous = row;
    }
    zip_rings(&previous, &b, &mut strip);
    strip
}

/// Pairs the loops that are rings around one shared axis, nearest first; returns the pairs as indices into `loops`.
/// Whether the unmeshed side of loop `from` (on the left of its direction, as the gaps' loops run) is where loop `to` is.
fn gap_faces(positions: &[V3], from: &[u32], to: &[u32], outward: &dyn Fn(V3) -> V3) -> bool {
    let mut toward = 0;
    let mut tried = 0;
    for k in (0..from.len()).step_by((from.len() / 8).max(1)) {
        let (a, b) = (positions[from[k] as usize], positions[from[(k + 1) % from.len()] as usize]);
        let tangent = sub(b, a);
        let n = outward(a);
        let side = cross(n, tangent);
        let l = length(side);
        if l < 1e-12 {
            continue;
        }
        let nearest = |p: V3| to.iter().map(|&i| length(sub(positions[i as usize], p))).fold(f64::INFINITY, f64::min);
        let before = nearest(a);
        let moved = [0, 1, 2].map(|i| a[i] + side[i] / l * 0.25 * before);
        tried += 1;
        if nearest(moved) < before {
            toward += 1;
        }
    }
    tried > 0 && toward * 4 >= tried * 3
}

fn pair_rings(positions: &[V3], loops: &[Vec<u32>], edge: f64, reach: f64, outward: &dyn Fn(V3) -> V3) -> Vec<(usize, usize, RingFit, RingFit)> {
    let fits: Vec<Option<RingFit>> = loops.iter().map(|l| fit_ring(positions, l, edge)).collect();
    let mut candidates: Vec<(f64, usize, usize)> = Vec::new();
    for i in 0..loops.len() {
        for j in i + 1..loops.len() {
            let (Some(a), Some(b)) = (&fits[i], &fits[j]) else { continue };
            if length(cross(a.axis, b.axis)) > 0.05 {
                continue;
            }
            let offset = sub(b.centre, a.centre);
            let along = dot(offset, a.axis);
            let aside = length(sub(offset, a.axis.map(|v| v * along)));
            if aside < 0.15 * edge && along.abs() < reach && (a.radius - b.radius).abs() < reach && (along * along + (a.radius - b.radius).powi(2)).sqrt() < 2.0 * a.radius.min(b.radius) + 2.0 * edge && gap_faces(positions, &loops[i], &loops[j], outward) && gap_faces(positions, &loops[j], &loops[i], outward) {
                candidates.push((along.abs() + (a.radius - b.radius).abs(), i, j));
            }
        }
    }
    candidates.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut taken = vec![false; loops.len()];
    let mut pairs = Vec::new();
    for (_, i, j) in candidates {
        if taken[i] || taken[j] {
            continue;
        }
        taken[i] = true;
        taken[j] = true;
        let (Some(a), Some(b)) = (&fits[i], &fits[j]) else { continue };
        pairs.push((i, j, RingFit { centre: a.centre, axis: a.axis, radius: a.radius }, RingFit { centre: b.centre, axis: b.axis, radius: b.radius }));
    }
    pairs
}

/// The fraction of the way round a closed polyline at each of its points (the first is 0).
fn fractions(points: &[V3]) -> Vec<f64> {
    let n = points.len();
    let mut out = vec![0.0; n];
    let mut total = 0.0;
    for k in 0..n {
        out[k] = total;
        total += length(sub(points[(k + 1) % n], points[k]));
    }
    for f in &mut out {
        *f /= total.max(1e-30);
    }
    out
}

/// The point at `fraction` of the way round a closed polyline whose points have these `fractions`.
fn sample_loop(points: &[V3], fractions: &[f64], fraction: f64) -> V3 {
    let n = points.len();
    let x = fraction - fraction.floor();
    let mut i = 0;
    while i + 1 < n && fractions[i + 1] <= x {
        i += 1;
    }
    let next = if i + 1 < n { fractions[i + 1] } else { 1.0 };
    let t = ((x - fractions[i]) / (next - fractions[i]).max(1e-12)).clamp(0.0, 1.0);
    let (p, q) = (points[i], points[(i + 1) % n]);
    [0, 1, 2].map(|a| p[a] + (q[a] - p[a]) * t)
}

/// The fraction of the way round a closed polyline at its point nearest to `q`.
fn nearest_fraction(points: &[V3], fractions: &[f64], q: V3) -> f64 {
    let n = points.len();
    let mut best = (f64::INFINITY, 0.0);
    for j in 0..n {
        let (p, r) = (points[j], points[(j + 1) % n]);
        let d = sub(r, p);
        let len2 = dot(d, d).max(1e-30);
        let t = (dot(sub(q, p), d) / len2).clamp(0.0, 1.0);
        let at = [0, 1, 2].map(|a| p[a] + d[a] * t);
        let dist = length(sub(q, at));
        if dist < best.0 {
            let next = if j + 1 < n { fractions[j + 1] } else { 1.0 };
            best = (dist, fractions[j] + t * (next - fractions[j]));
        }
    }
    best.1
}

/// Rows of faces between two closed loops of any shape that border the same gap: each point of the first is matched to
/// the nearest place on the second, the rows between are blended between the two and moved onto the surface, and the
/// counts change gradually from one loop's to the other's. None when the loops do not match up (they do not run round
/// together, or the gap would need more than a dozen rows).
fn loop_strip(positions: &mut Vec<V3>, a_ids: &[u32], b_ids: &[u32], total: &dyn Fn(V3) -> Option<f64>, step: f64, edge: f64) -> Option<Vec<Vec<u32>>> {
    let pa: Vec<V3> = a_ids.iter().map(|&i| positions[i as usize]).collect();
    let fa = fractions(&pa);
    let mut b_order: Vec<u32> = b_ids.to_vec();
    let mut mapped: Vec<f64> = Vec::new();
    for attempt in 0..2 {
        let pb: Vec<V3> = b_order.iter().map(|&i| positions[i as usize]).collect();
        let fb = fractions(&pb);
        let near: Vec<f64> = pa.iter().map(|p| nearest_fraction(&pb, &fb, *p)).collect();
        let half = |x: f64| x - (x + 0.5).floor();
        let mut unwrapped = vec![near[0]];
        for k in 1..near.len() {
            let last = unwrapped[k - 1];
            unwrapped.push(last + half(near[k] - near[k - 1]));
        }
        let turn = unwrapped[unwrapped.len() - 1] - unwrapped[0] + half(near[0] - near[near.len() - 1]);
        if turn > 0.7 && turn < 1.3 {
            for k in 1..unwrapped.len() {
                unwrapped[k] = unwrapped[k].max(unwrapped[k - 1]);
            }
            mapped = unwrapped;
            break;
        }
        if attempt == 1 || turn > -0.7 {
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                eprintln!("  loop strip: the loops do not run round together (turn {turn:.2}, {} and {} points)", a_ids.len(), b_ids.len());
            }
            return None;
        }
        b_order.reverse();
    }
    let pb: Vec<V3> = b_order.iter().map(|&i| positions[i as usize]).collect();
    let fb = fractions(&pb);
    // The second loop's ring starts at the point matched to the first's first.
    let start = (0..pb.len())
        .min_by(|&x, &y| {
            let d = |k: usize| {
                let e = fb[k] - mapped[0];
                (e - (e + 0.5).floor()).abs()
            };
            d(x).total_cmp(&d(y))
        })
        .unwrap_or(0);
    b_order.rotate_left(start);
    let phi = |u: f64| -> f64 {
        let x = u - u.floor();
        let mut i = 0;
        while i + 1 < fa.len() && fa[i + 1] <= x {
            i += 1;
        }
        let (u0, v0) = (fa[i], mapped[i]);
        let (u1, v1) = if i + 1 < fa.len() { (fa[i + 1], mapped[i + 1]) } else { (1.0, mapped[0] + 1.0) };
        v0 + (x - u0) / (u1 - u0).max(1e-12) * (v1 - v0)
    };
    let gap = (0..pa.len()).map(|k| length(sub(pa[k], sample_loop(&pb, &fb, mapped[k])))).sum::<f64>() / pa.len() as f64;
    let rows = ((1.2 * gap / edge).round() as usize).max(1);
    if rows > 4 {
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            eprintln!("  loop strip: {rows} rows is too many (gap {gap:.3})");
        }
        return None;
    }
    let ring_of = |ids: &[u32]| Ring { ids: ids.to_vec(), angles: Vec::new() };
    let mut strip = Vec::new();
    let mut previous = ring_of(a_ids);
    for r in 1..rows {
        let t = r as f64 / rows as f64;
        let count = ((a_ids.len() as f64 + (b_ids.len() as f64 - a_ids.len() as f64) * t).round() as usize).max(3);
        let mut ids = Vec::new();
        for k in 0..count {
            let u = k as f64 / count as f64;
            let (p, q) = (sample_loop(&pa, &fa, u), sample_loop(&pb, &fb, phi(u)));
            let blended = [0, 1, 2].map(|i| p[i] + (q[i] - p[i]) * t);
            positions.push(project(total, blended, step));
            ids.push(positions.len() as u32 - 1);
        }
        let row = Ring { ids, angles: Vec::new() };
        zip_rings(&previous, &row, &mut strip);
        previous = row;
    }
    zip_rings(&previous, &ring_of(&b_order), &mut strip);
    Some(strip)
}

/// The distance from `p` to the triangle `a`, `b`, `c`.
fn point_triangle_distance(p: V3, a: V3, b: V3, c: V3) -> f64 {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return length(ap);
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return length(bp);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return length(sub(p, [0, 1, 2].map(|i| a[i] + ab[i] * v)));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return length(cp);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return length(sub(p, [0, 1, 2].map(|i| a[i] + ac[i] * w)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return length(sub(p, [0, 1, 2].map(|i| b[i] + (c[i] - b[i]) * w)));
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    length(sub(p, [0, 1, 2].map(|i| a[i] + ab[i] * v + ac[i] * w)))
}

/// Fills what `covered` leaves open from a surface nets mesh of the whole: its triangles that no covered face lies under
/// are the filler, its border corners are merged into the nearest corners of the covered faces' borders or put on their
/// edges as extra corners, and the filler's triangles are paired into quads. Returns how many triangles it added before
/// pairing.
fn fill_from_surface(positions: &mut Vec<V3>, covered: &mut Vec<Vec<u32>>, total: &(dyn Fn(V3) -> Option<f64> + Sync), step: f64, cell: f64) -> Vec<Vec<u32>> {
    use rayon::prelude::*;
    if covered.is_empty() {
        return Vec::new();
    }
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for face in covered.iter() {
        for &i in face {
            for a in 0..3 {
                lo[a] = lo[a].min(positions[i as usize][a]);
                hi[a] = hi[a].max(positions[i as usize][a]);
            }
        }
    }
    for a in 0..3 {
        lo[a] -= 2.0 * cell;
        hi[a] += 2.0 * cell;
    }
    let dims: [usize; 3] = std::array::from_fn(|a| ((hi[a] - lo[a]) / cell).ceil() as usize + 1);
    let (nx, ny, nz) = (dims[0], dims[1], dims[2]);
    let raw = crate::surface::surface_nets(nx, ny, nz, |k| {
        let mut values = vec![0.0f32; nx * ny];
        values.par_chunks_mut(nx).enumerate().for_each(|(j, row)| {
            for (i, value) in row.iter_mut().enumerate() {
                let p = [lo[0] + i as f64 * cell, lo[1] + j as f64 * cell, lo[2] + k as f64 * cell];
                *value = total(p).unwrap_or(1.0e3) as f32;
            }
        });
        values
    });
    let base = positions.len() as u32;
    for p in &raw.positions {
        let at = [lo[0] + p[0] as f64 * cell, lo[1] + p[1] as f64 * cell, lo[2] + p[2] as f64 * cell];
        positions.push(project(&|q| total(q), at, step));
    }
    // The covered faces in a hash by place, to tell which triangles of the mesh lie under one.
    let mut index: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (n, face) in covered.iter().enumerate() {
        let (mut flo, mut fhi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for &i in face {
            for a in 0..3 {
                flo[a] = flo[a].min(positions[i as usize][a]);
                fhi[a] = fhi[a].max(positions[i as usize][a]);
            }
        }
        let (k0, k1) = (flo.map(|v| ((v - 0.3 * cell) / cell).floor() as i64), fhi.map(|v| ((v + 0.3 * cell) / cell).floor() as i64));
        for x in k0[0]..=k1[0] {
            for y in k0[1]..=k1[1] {
                for z in k0[2]..=k1[2] {
                    index.entry([x, y, z]).or_default().push(n);
                }
            }
        }
    }
    let mut gap: Vec<[u32; 3]> = Vec::new();
    for t in &raw.triangles {
        let corners = t.map(|i| positions[(base + i) as usize]);
        let centre = [0, 1, 2].map(|a| (corners[0][a] + corners[1][a] + corners[2][a]) / 3.0);
        let key = centre.map(|v| (v / cell).floor() as i64);
        let under = index.get(&key).is_some_and(|faces| {
            faces.iter().any(|&n| {
                let f = &covered[n];
                (1..f.len() - 1).any(|k| point_triangle_distance(centre, positions[f[0] as usize], positions[f[k] as usize], positions[f[k + 1] as usize]) < 0.3 * cell)
            })
        });
        if !under {
            gap.push(t.map(|i| base + i));
        }
    }
    if gap.is_empty() {
        return Vec::new();
    }
    // The border corners of the gap triangles.
    let mut uses: HashMap<(u32, u32), usize> = HashMap::new();
    for t in &gap {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut border: Vec<u32> = uses.iter().filter(|(_, n)| **n == 1).flat_map(|((a, b), _)| [*a, *b]).collect();
    border.sort_unstable();
    border.dedup();
    // The borders of the covered faces: their corners and edges.
    let loops = border_loops(covered);
    let mut loop_corners: Vec<u32> = loops.iter().flatten().copied().collect();
    loop_corners.sort_unstable();
    loop_corners.dedup();
    let loop_edges: Vec<(u32, u32)> = loops.iter().flat_map(|l| (0..l.len()).map(move |k| (l[k], l[(k + 1) % l.len()]))).collect();
    // Merge: each covered corner takes the nearest border corner of the gap, nearest pairs first.
    let mut pairs: Vec<(f64, u32, u32)> = Vec::new();
    for &w in &loop_corners {
        for &v in &border {
            let d = length(sub(positions[w as usize], positions[v as usize]));
            if d < 1.0 * cell {
                pairs.push((d, w, v));
            }
        }
    }
    pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut merged: HashMap<u32, u32> = HashMap::new();
    let mut taken: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for (_, w, v) in pairs {
        if taken.contains(&w) || merged.contains_key(&v) {
            continue;
        }
        taken.insert(w);
        merged.insert(v, w);
    }
    // The rest of the border corners go onto the nearest edge of a covered border, as extra corners of its face.
    let mut inserts: HashMap<(u32, u32), Vec<(f64, u32)>> = HashMap::new();
    for &v in &border {
        if merged.contains_key(&v) {
            continue;
        }
        let p = positions[v as usize];
        let mut best: Option<(f64, (u32, u32), f64, V3)> = None;
        for &(a, b) in &loop_edges {
            let (pa, pb) = (positions[a as usize], positions[b as usize]);
            let d = sub(pb, pa);
            let t = (dot(sub(p, pa), d) / dot(d, d).max(1e-30)).clamp(0.0, 1.0);
            let at = [0, 1, 2].map(|i| pa[i] + d[i] * t);
            let dist = length(sub(p, at));
            if dist < 1.0 * cell && best.as_ref().is_none_or(|b| dist < b.0) {
                best = Some((dist, (a, b), t, at));
            }
        }
        if let Some((_, (a, b), t, at)) = best {
            positions[v as usize] = project(&|q| total(q), at, step);
            // The parameter along the edge in the order of its smaller corner.
            let along = if a < b { t } else { 1.0 - t };
            inserts.entry((a.min(b), a.max(b))).or_default().push((along, v));
        }
    }
    for face in covered.iter_mut() {
        let mut out: Vec<u32> = Vec::with_capacity(face.len() + 2);
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            out.push(a);
            if let Some(list) = inserts.get(&(a.min(b), a.max(b))) {
                let mut list = list.clone();
                list.sort_by(|x, y| x.0.total_cmp(&y.0));
                if a > b {
                    list.reverse();
                }
                out.extend(list.iter().map(|(_, v)| *v));
            }
        }
        *face = out;
    }
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        let placed: usize = inserts.values().map(|v| v.len()).sum();
        eprintln!("  surface fill: {} mesh triangles, {} in the gap, {} gap border corners ({} merged, {placed} put on edges), {} covered border corners", raw.triangles.len(), gap.len(), border.len(), merged.len(), loop_corners.len());
    }
    let remap = |v: u32| merged.get(&v).copied().unwrap_or(v);
    let mut filler: Vec<[u32; 3]> = Vec::new();
    for t in gap {
        let m = t.map(remap);
        if m[0] != m[1] && m[1] != m[2] && m[0] != m[2] {
            filler.push(m);
        }
    }
    // Pair the filler's triangles into quads where they form good ones.
    let mesh = crate::surface::RawMesh { positions: positions.iter().map(|p| p.map(|v| v as f32)).collect(), normals: vec![[0.0, 0.0, 1.0]; positions.len()], triangles: filler };
    crate::polymesh::PolyMesh::from_triangles(&mesh).faces
}

/// Closes the gaps along the border of `covered` by advancing the border: two border edges that face each other across
/// the gap get a quad between them, and an edge facing only a corner gets a triangle; the two new edges either seal
/// against border edges that are already there or become the new border. Returns the faces it added. What cannot be
/// closed this way (nothing faces anything within `reach`) is left open.
fn zip_gaps(positions: &[V3], covered: &[Vec<u32>], total: &dyn Fn(V3) -> Option<f64>, step: f64, reach: f64) -> Vec<Vec<u32>> {
    // The border, with the gap on the left of each directed edge.
    let mut border: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    for l in border_loops(covered) {
        for k in 0..l.len() {
            border.insert((l[(k + 1) % l.len()], l[k]));
        }
    }
    let mut uses: HashMap<(u32, u32), usize> = HashMap::new();
    for face in covered {
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let outward = |p: V3| {
        let g = gradient(total, p, step);
        g.map(|v| v / length(g).max(1e-30))
    };
    let mid = |a: u32, b: u32| [0, 1, 2].map(|i| 0.5 * (positions[a as usize][i] + positions[b as usize][i]));
    let side_of = |a: u32, b: u32| {
        let t = sub(positions[b as usize], positions[a as usize]);
        let s = cross(outward(mid(a, b)), t);
        s.map(|v| v / length(s).max(1e-30))
    };
    let mut added: Vec<Vec<u32>> = Vec::new();
    // The faces there are by place, so a new face is not put over one: the middle of a face over another is no gap.
    let mut under: HashMap<[i64; 3], Vec<(V3, V3, V3)>> = HashMap::new();
    let mut index_face = |under: &mut HashMap<[i64; 3], Vec<(V3, V3, V3)>>, face: &[u32]| {
        for k in 1..face.len() - 1 {
            let (a, b, c) = (positions[face[0] as usize], positions[face[k] as usize], positions[face[k + 1] as usize]);
            let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
            for p in [a, b, c] {
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i]);
                    hi[i] = hi[i].max(p[i]);
                }
            }
            let (k0, k1) = (lo.map(|v| (v / reach).floor() as i64), hi.map(|v| (v / reach).floor() as i64));
            for x in k0[0]..=k1[0] {
                for y in k0[1]..=k1[1] {
                    for z in k0[2]..=k1[2] {
                        under.entry([x, y, z]).or_default().push((a, b, c));
                    }
                }
            }
        }
    };
    for face in covered {
        index_face(&mut under, face);
    }
    let mut seal_or_add = |border: &mut std::collections::HashSet<(u32, u32)>, x: u32, y: u32| {
        if !border.remove(&(x, y)) {
            border.insert((y, x));
        }
    };
    let zip_off: f64 = std::env::var("GEODE_ZIP_OFF").ok().and_then(|v| v.parse().ok()).unwrap_or(0.3);
    let acceptable = |face: &[u32], uses: &HashMap<(u32, u32), usize>, under: &HashMap<[i64; 3], Vec<(V3, V3, V3)>>| -> bool {
        let c: Vec<V3> = face.iter().map(|&i| positions[i as usize]).collect();
        let n = newell(&c);
        let centre = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
        if dot(n, outward(centre)) <= 0.0 {
            return false;
        }
        // A face that bridges two places that are not one gap cuts through the shape or floats off it.
        if total(centre).is_none_or(|d| d.abs() > zip_off * reach) {
            return false;
        }
        let key = centre.map(|v| (v / reach).floor() as i64);
        if under.get(&key).is_some_and(|list| list.iter().any(|(a, b, c)| point_triangle_distance(centre, *a, *b, *c) < 0.12 * reach)) {
            return false;
        }
        let longest = (0..c.len()).map(|k| length(sub(c[(k + 1) % c.len()], c[k]))).fold(0.0, f64::max);
        let shortest = (0..c.len()).map(|k| length(sub(c[(k + 1) % c.len()], c[k]))).fold(f64::MAX, f64::min);
        if longest > 3.0 * reach || shortest < 1e-9 || longest > 6.0 * shortest + 0.5 * reach {
            return false;
        }
        (0..face.len()).all(|k| {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            uses.get(&(a.min(b), a.max(b))).copied().unwrap_or(0) < 2
        })
    };
    for pass in 0..1500 {
        if stop() {
            break;
        }
        let edges: Vec<(u32, u32)> = border.iter().copied().collect();
        if edges.is_empty() {
            break;
        }
        // Spatial hash of the edges by their middle.
        let mut hash: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
        for (n, &(a, b)) in edges.iter().enumerate() {
            hash.entry(mid(a, b).map(|v| (v / reach).floor() as i64)).or_default().push(n);
        }
        let mut candidates: Vec<(f64, usize, usize)> = Vec::new();
        for (n, &(a, b)) in edges.iter().enumerate() {
            let (m, s) = (mid(a, b), side_of(a, b));
            let key = m.map(|v| (v / reach).floor() as i64);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let Some(list) = hash.get(&[key[0] + dx, key[1] + dy, key[2] + dz]) else { continue };
                        for &o in list {
                            let (c, d) = edges[o];
                            if o <= n || c == a || c == b || d == a || d == b {
                                continue;
                            }
                            let m2 = mid(c, d);
                            let gap = length(sub(m2, m));
                            if gap > reach || dot(sub(m2, m), s) <= 0.0 || dot(sub(m, m2), side_of(c, d)) <= 0.0 {
                                continue;
                            }
                            // The edges run opposite ways, so b is near c and a is near d.
                            let straight = length(sub(positions[b as usize], positions[c as usize])) + length(sub(positions[a as usize], positions[d as usize]));
                            let crossed = length(sub(positions[a as usize], positions[c as usize])) + length(sub(positions[b as usize], positions[d as usize]));
                            if straight < crossed {
                                candidates.push((straight, n, o));
                            }
                        }
                    }
                }
            }
        }
        candidates.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut used = vec![false; edges.len()];
        let mut done = 0;
        for (_, n, o) in candidates {
            if used[n] || used[o] {
                continue;
            }
            let ((a, b), (c, d)) = (edges[n], edges[o]);
            if !border.contains(&(a, b)) || !border.contains(&(c, d)) {
                continue;
            }
            let face = vec![a, b, c, d];
            if !acceptable(&face, &uses, &under) {
                continue;
            }
            used[n] = true;
            used[o] = true;
            border.remove(&(a, b));
            border.remove(&(c, d));
            seal_or_add(&mut border, b, c);
            seal_or_add(&mut border, d, a);
            for k in 0..4 {
                let (x, y) = (face[k], face[(k + 1) % 4]);
                *uses.entry((x.min(y), x.max(y))).or_default() += 1;
            }
            index_face(&mut under, &face);
            added.push(face);
            done += 1;
        }
        if done == 0 {
            // Triangles: an edge and a corner of an edge that faces it.
            let mut tri: Vec<(f64, u32, u32, u32)> = Vec::new();
            for &(a, b) in &edges {
                let (m, s) = (mid(a, b), side_of(a, b));
                for &(c, d) in &edges {
                    for corner in [c, d] {
                        if corner == a || corner == b {
                            continue;
                        }
                        let q = positions[corner as usize];
                        let gap = length(sub(q, m));
                        if gap <= reach && dot(sub(q, m), s) > 0.0 {
                            tri.push((gap, a, b, corner));
                        }
                    }
                }
            }
            tri.sort_by(|x, y| x.0.total_cmp(&y.0));
            for (_, a, b, c) in tri {
                if !border.contains(&(a, b)) {
                    continue;
                }
                let face = vec![a, b, c];
                if !acceptable(&face, &uses, &under) {
                    continue;
                }
                border.remove(&(a, b));
                seal_or_add(&mut border, b, c);
                seal_or_add(&mut border, c, a);
                for k in 0..3 {
                    let (x, y) = (face[k], face[(k + 1) % 3]);
                    *uses.entry((x.min(y), x.max(y))).or_default() += 1;
                }
                index_face(&mut under, &face);
                added.push(face);
                done += 1;
                break;
            }
        }
        if done == 0 {
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                eprintln!("  zipper stopped after {pass} passes with {} border edges left", border.len());
            }
            break;
        }
    }
    added
}

/// Fills the gaps the patches leave: each gap's border becomes one polygon, is triangulated, refined to the quad size,
/// moved onto the surface and relaxed, and its triangles are paired into quads where they form good ones.
/// Moves `p` onto the surface like `project`, but in steps of at most `cap`, and None when it would go further than `limit`
/// from where it started or does not arrive: next to a thin shell the plain projection can jump to the far wall.
fn project_near(distance: &dyn Fn(V3) -> Option<f64>, p: V3, step: f64, cap: f64, limit: f64) -> Option<V3> {
    let mut q = p;
    for _ in 0..120 {
        let d = distance(q)?;
        if d.abs() < 1e-9 {
            return Some(q);
        }
        let g = gradient(distance, q, step);
        let l2 = dot(g, g);
        if l2 < 1e-12 {
            return None;
        }
        let mut delta = g.map(|v| d * v / l2);
        let len = length(delta);
        if len > cap {
            delta = delta.map(|v| v * cap / len);
        }
        q = sub(q, delta);
        if length(sub(q, p)) > limit {
            return None;
        }
    }
    distance(q).is_some_and(|d| d.abs() < 1e-6).then_some(q)
}

/// The surface nearest to `p` along the line through it with direction `n`: the first crossing of zero each way, the closer
/// of the two (so a far wall behind a near one is not what it finds). None when there is none within `range`.
fn project_both_ways(distance: &dyn Fn(V3) -> Option<f64>, p: V3, n: V3, range: f64, scan: f64) -> Option<V3> {
    let at = |t: f64| [0, 1, 2].map(|a| p[a] + t * n[a]);
    let f0 = distance(p)?;
    if f0.abs() < 1e-9 {
        return Some(p);
    }
    let mut best: Option<f64> = None;
    for dir in [1.0, -1.0] {
        let (mut before, mut f_before) = (0.0, f0);
        let mut t = scan;
        while t <= range {
            let f = distance(at(dir * t))?;
            if (f > 0.0) != (f_before > 0.0) {
                let (mut lo, mut hi) = (before, t);
                for _ in 0..30 {
                    let mid = 0.5 * (lo + hi);
                    if (distance(at(dir * mid))? > 0.0) == (f_before > 0.0) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                let root = 0.5 * (lo + hi);
                if best.is_none_or(|b| root < b.abs()) {
                    best = Some(dir * root);
                }
                break;
            }
            before = t;
            f_before = f;
            t += scan;
        }
    }
    best.map(at)
}

/// One border edge of a mesh: its corners, the face that runs along it, and the way the unmeshed side lies.
struct BorderEdge {
    a: u32,
    b: u32,
    face: usize,
    unmeshed: V3,
}

/// The directed edges only one face uses, and for each border corner the way the unmeshed side lies there.
fn border_info(positions: &[V3], faces: &[Vec<u32>], total: &dyn Fn(V3) -> Option<f64>, step: f64) -> (Vec<BorderEdge>, Vec<(u32, V3)>) {
    let mut runs: HashMap<(u32, u32), usize> = HashMap::new();
    for (n, f) in faces.iter().enumerate() {
        for k in 0..f.len() {
            runs.insert((f[k], f[(k + 1) % f.len()]), n);
        }
    }
    let mut border: Vec<((u32, u32), usize)> = runs.iter().filter(|((a, b), _)| !runs.contains_key(&(*b, *a))).map(|(k, n)| (*k, *n)).collect();
    border.sort();
    let mut corner: HashMap<u32, V3> = HashMap::new();
    let edges: Vec<BorderEdge> = border
        .into_iter()
        .map(|((a, b), face)| {
            let (pa, pb) = (positions[a as usize], positions[b as usize]);
            let middle = [0, 1, 2].map(|i| 0.5 * (pa[i] + pb[i]));
            let n = gradient(total, middle, step);
            // The face is on the left of its edge seen from outside, so the unmeshed side is on the right.
            let side = cross(sub(pb, pa), n);
            let unmeshed = side.map(|v| v / length(side).max(1e-30));
            for id in [a, b] {
                let c = corner.entry(id).or_default();
                for i in 0..3 {
                    c[i] += unmeshed[i];
                }
            }
            BorderEdge { a, b, face, unmeshed }
        })
        .collect();
    let mut corners: Vec<(u32, V3)> = corner.into_iter().map(|(id, s)| (id, s.map(|v| v / length(s).max(1e-30)))).collect();
    corners.sort_by_key(|c| c.0);
    (edges, corners)
}

/// The border edge nearest `p` that is not at `skip`, within `limit`, as (edge, how far along it, the point, distance). With
/// `facing` the edge must lie on the unmeshed side `side` of `p` and face back at it.
fn nearest_border(positions: &[V3], edges: &[BorderEdge], total: &dyn Fn(V3) -> Option<f64>, step: f64, p: V3, skip: u32, side: V3, facing: bool, limit: f64) -> Option<(usize, f64, V3, f64)> {
    let mut best: Option<(usize, f64, V3, f64)> = None;
    for (j, e) in edges.iter().enumerate() {
        if e.a == skip || e.b == skip {
            continue;
        }
        let (a, b) = (positions[e.a as usize], positions[e.b as usize]);
        let ab = sub(b, a);
        let t = (dot(sub(p, a), ab) / dot(ab, ab).max(1e-30)).clamp(0.0, 1.0);
        let q = [0, 1, 2].map(|i| a[i] + t * ab[i]);
        let d = length(sub(q, p));
        if d >= limit || best.is_some_and(|x| x.3 <= d) {
            continue;
        }
        if facing {
            if dot(sub(q, p), side) <= 0.0 || dot(sub(p, q), e.unmeshed) <= 0.0 {
                continue;
            }
            // The same sheet of the surface: the way between them stays on it, and it faces about the same way.
            let middle = [0, 1, 2].map(|i| 0.5 * (p[i] + q[i]));
            if total(middle).is_none_or(|h| h.abs() > 0.8 * d + 0.02 * limit) {
                continue;
            }
            let (np, nq) = (gradient(total, p, step), gradient(total, q, step));
            if dot(np, nq) < 0.3 * length(np) * length(nq) {
                continue;
            }
        }
        best = Some((j, t, q, d));
    }
    best
}

/// Applies a renumbering of corners to the faces: neighbours that became one corner are dropped, a face left with fewer
/// than three corners or pinched is removed.
fn renumber(faces: &mut Vec<Vec<u32>>, map: &[u32]) {
    for f in faces.iter_mut() {
        let mut out: Vec<u32> = Vec::with_capacity(f.len());
        for &id in f.iter() {
            let id = map[id as usize];
            if out.last() != Some(&id) {
                out.push(id);
            }
        }
        if out.len() > 1 && out.first() == out.last() {
            out.pop();
        }
        *f = out;
    }
    faces.retain(|f| f.len() >= 3 && (0..f.len()).all(|a| (a + 1..f.len()).all(|b| f[a] != f[b])));
}

/// Joins the two sides of every seam by moving them together instead of filling between them: the border corners that face
/// a border edge across a gap move to the middle of the gap, corners that then meet are merged, and one that meets the middle
/// of an edge is put into that edge (the face there gets a corner more). Returns how many corners were merged or inserted.
fn weld_seams(positions: &mut [V3], faces: &mut Vec<Vec<u32>>, total: &dyn Fn(V3) -> Option<f64>, step: f64, reach: f64, snap: f64) -> usize {
    let mut joined = 0;
    let debug = std::env::var_os("GEODE_QUAD_DEBUG").is_some();
    for round in 0..std::env::var("GEODE_WELD_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(4) {
        // Move: each border corner halfway to the nearest border edge that faces it.
        let (edges, corners) = border_info(positions, faces, total, step);
        let mut moves: Vec<(u32, V3)> = Vec::new();
        for (id, side) in &corners {
            let p = positions[*id as usize];
            if let Some((_, _, q, _)) = nearest_border(positions, &edges, total, step, p, *id, *side, true, reach) {
                moves.push((*id, project(total, [0, 1, 2].map(|i| 0.5 * (p[i] + q[i])), step)));
            }
        }
        for (id, p) in &moves {
            positions[*id as usize] = *p;
        }
        // Merge corners that now meet, nearest pairs first, each corner once.
        let (_, corners) = border_info(positions, faces, total, step);
        let mut pairs: Vec<(f64, u32, u32)> = Vec::new();
        for (i, (a, _)) in corners.iter().enumerate() {
            for (b, _) in &corners[i + 1..] {
                let d = length(sub(positions[*a as usize], positions[*b as usize]));
                if d < snap {
                    pairs.push((d, *a, *b));
                }
            }
        }
        pairs.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
        let mut map: Vec<u32> = (0..positions.len() as u32).collect();
        let mut used: HashMap<u32, ()> = HashMap::new();
        let mut merged = 0;
        // How many faces use each edge: merging two corners must not make an edge that three faces use.
        let mut uses: HashMap<(u32, u32), u32> = HashMap::new();
        let mut around: HashMap<u32, Vec<u32>> = HashMap::new();
        for f in faces.iter() {
            for k in 0..f.len() {
                let (x, y) = (f[k], f[(k + 1) % f.len()]);
                *uses.entry((x.min(y), x.max(y))).or_default() += 1;
                around.entry(x).or_default().push(y);
                around.entry(y).or_default().push(x);
            }
        }
        for (_, a, b) in pairs {
            if used.contains_key(&a) || used.contains_key(&b) {
                continue;
            }
            let key = |x: u32, y: u32| (x.min(y), x.max(y));
            let mut neighbours = around.get(&b).cloned().unwrap_or_default();
            neighbours.sort();
            neighbours.dedup();
            if neighbours.iter().any(|&x| x != a && uses.contains_key(&key(a, x)) && uses[&key(a, x)] + uses[&key(b, x)] > 2) {
                continue;
            }
            for &x in &neighbours {
                if x == a {
                    continue;
                }
                let moved = uses.remove(&key(b, x)).unwrap_or(0);
                *uses.entry(key(a, x)).or_default() += moved;
                around.entry(a).or_default().push(x);
                around.entry(x).or_default().push(a);
            }
            uses.remove(&key(a, b));
            used.insert(a, ());
            used.insert(b, ());
            let at = project(total, [0, 1, 2].map(|i| 0.5 * (positions[a as usize][i] + positions[b as usize][i])), step);
            positions[a as usize] = at;
            map[b as usize] = a;
            merged += 1;
        }
        renumber(faces, &map);
        let overused = |faces: &[Vec<u32>]| {
            let mut u: HashMap<(u32, u32), u32> = HashMap::new();
            for f in faces {
                for k in 0..f.len() {
                    let (x, y) = (f[k], f[(k + 1) % f.len()]);
                    *u.entry((x.min(y), x.max(y))).or_default() += 1;
                }
            }
            u.values().filter(|n| **n > 2).count()
        };
        if debug {
            eprintln!("  after merging: {} edges used 3+ times", overused(faces));
        }
        // Insert: a corner that meets the middle of an edge goes into that edge.
        let (edges, corners) = border_info(positions, faces, total, step);
        let mut inserts: HashMap<usize, Vec<(f64, u32)>> = HashMap::new();
        let mut edge_uses: HashMap<(u32, u32), u32> = HashMap::new();
        for f in faces.iter() {
            for k in 0..f.len() {
                let (x, y) = (f[k], f[(k + 1) % f.len()]);
                *edge_uses.entry((x.min(y), x.max(y))).or_default() += 1;
            }
        }
        let used_by = |x: u32, y: u32| edge_uses.get(&(x.min(y), x.max(y))).copied().unwrap_or(0);
        for (id, side) in &corners {
            let p = positions[*id as usize];
            if let Some((j, t, q, _)) = nearest_border(positions, &edges, total, step, p, *id, *side, false, snap)
                && t > 0.02
                && t < 0.98
                && used_by(edges[j].a, *id) < 2
                && used_by(*id, edges[j].b) < 2
            {
                positions[*id as usize] = q;
                inserts.entry(j).or_default().push((t, *id));
            }
        }
        let inserted = inserts.values().map(|v| v.len()).sum::<usize>();
        for (j, mut ids) in inserts {
            ids.sort_by(|x, y| x.0.total_cmp(&y.0));
            let e = &edges[j];
            let face = &mut faces[e.face];
            let at = (0..face.len()).find(|&k| face[k] == e.a && face[(k + 1) % face.len()] == e.b).unwrap();
            for (n, (_, id)) in ids.iter().enumerate() {
                face.insert(at + 1 + n, *id);
            }
        }
        joined += merged + inserted;
        if debug {
            eprintln!("  after inserting: {} edges used 3+ times", overused(faces));
        }
        if debug {
            eprintln!("  weld round {round}: {} corners moved, {merged} merged, {inserted} inserted", moves.len());
        }
        if merged + inserted == 0 && moves.is_empty() {
            break;
        }
    }
    joined
}

/// One row of paving: every border corner that faces a border edge across a gap wider than `narrow` grows a new corner into
/// the gap (a row's height, onto the surface), and the border edges whose both ends grew get a quad. The rows continue the
/// patches' own grids, and nothing that is there moves. Returns the number of quads added.
fn pave_row(positions: &mut Vec<V3>, faces: &mut Vec<Vec<u32>>, total: &dyn Fn(V3) -> Option<f64>, step: f64, edge: f64, narrow: f64, reach: f64) -> usize {
    let (edges, corners) = border_info(positions, faces, total, step);
    let mut grown: HashMap<u32, u32> = HashMap::new();
    let mut fresh: Vec<V3> = Vec::new();
    for (id, side) in &corners {
        let p = positions[*id as usize];
        let Some((_, _, _, d)) = nearest_border(positions, &edges, total, step, p, *id, *side, true, reach) else { continue };
        if d <= narrow {
            continue;
        }
        let h = ((d - edge) / 2.0).clamp(0.6 * edge, edge);
        let q = project(total, [0, 1, 2].map(|i| p[i] + h * side[i]), step);
        grown.insert(*id, (positions.len() + fresh.len()) as u32);
        fresh.push(q);
    }
    positions.extend(fresh);
    let mut added = 0;
    for e in &edges {
        let (Some(&a2), Some(&b2)) = (grown.get(&e.a), grown.get(&e.b)) else { continue };
        // The face of the edge runs a to b, so the new one runs b to a.
        let face = vec![e.b, e.a, a2, b2];
        let c: Vec<V3> = face.iter().map(|&i| positions[i as usize]).collect();
        let middle = [0, 1, 2].map(|i| c.iter().map(|p| p[i]).sum::<f64>() / 4.0);
        let n = newell(&c);
        if dot(n, gradient(total, middle, step)) <= 0.0 || length(n) < 0.15 * edge * edge {
            continue;
        }
        faces.push(face);
        added += 1;
    }
    added
}

/// A strip of quads between two closed loops that lie side by side, whatever their shapes and counts: the rungs between the two
/// are chosen by dynamic programming (each step advances along one loop, the other or both, so a quad where both advance and a
/// triangle where one does), starting from whichever alignment of the loops costs least, and a wide gap gets rows of rungs
/// (new corners on the surface). Nothing that is there moves. None when the loops are too far apart or too big.
fn bridge_strip(positions: &mut Vec<V3>, a_ids: &[u32], b_ids: &[u32], total: &dyn Fn(V3) -> Option<f64>, step: f64, edge: f64) -> Option<Vec<Vec<u32>>> {
    let (na, nb) = (a_ids.len(), b_ids.len());
    if na < 3 || nb < 3 || na > 300 || nb > 300 {
        return None;
    }
    // The loops each have their mesh on the left, so they run opposite ways round the gap: walk the second one backwards.
    let b: Vec<u32> = b_ids.iter().rev().copied().collect();
    let at = |ids: &[u32], k: usize| positions[ids[k % ids.len()] as usize];
    let dist2 = |i: usize, j: usize| {
        let d = sub(at(a_ids, i), at(&b, j));
        dot(d, d)
    };
    let triangle_cost = 0.25 * edge * edge;
    let mut best: Option<(f64, usize, Vec<(usize, usize)>)> = None;
    for offset in 0..nb {
        // cost[i][j]: the cheapest ladder from the rung (0, offset) to the rung (i, offset + j).
        let width = nb + 1;
        let mut cost = vec![f64::INFINITY; (na + 1) * width];
        let mut from = vec![0u8; (na + 1) * width];
        cost[0] = dist2(0, offset);
        for i in 0..=na {
            for j in 0..=nb {
                let here = cost[i * width + j];
                if !here.is_finite() {
                    continue;
                }
                for (di, dj) in [(1, 0), (0, 1), (1, 1)] {
                    let (ni, nj) = (i + di, j + dj);
                    if ni > na || nj > nb {
                        continue;
                    }
                    let c = here + dist2(ni, offset + nj) + if di + dj == 1 { triangle_cost } else { 0.0 };
                    if c < cost[ni * width + nj] {
                        cost[ni * width + nj] = c;
                        from[ni * width + nj] = (di * 2 + dj) as u8;
                    }
                }
            }
        }
        let total_cost = cost[na * width + nb];
        if best.as_ref().is_none_or(|x| total_cost < x.0) {
            let mut path = vec![(na, nb)];
            let (mut i, mut j) = (na, nb);
            while (i, j) != (0, 0) {
                let step_back = from[i * width + j];
                let (di, dj) = (usize::from(step_back >= 2), usize::from(step_back == 1 || step_back == 3));
                i -= di;
                j -= dj;
                path.push((i, j));
            }
            path.reverse();
            best = Some((total_cost, offset, path));
        }
    }
    let (_, offset, path) = best?;
    // Rungs, with rows of corners between their ends when the gap is wider than a quad.
    let lengths: Vec<f64> = path.iter().map(|&(i, j)| dist2(i, offset + j).sqrt()).collect();
    let mean = lengths.iter().sum::<f64>() / lengths.len() as f64;
    let longest = lengths.iter().copied().fold(0.0, f64::max);
    let rows = ((mean / edge).round() as usize).clamp(1, 12);
    if mean > 12.0 * edge || longest > 20.0 * edge {
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            eprintln!("  bridge strip: loops of {na} and {nb} points too far apart (mean rung {mean:.3}, longest {longest:.3})");
        }
        return None;
    }
    let mut rungs: HashMap<(usize, usize), Vec<u32>> = HashMap::new();
    let mut rung = |positions: &mut Vec<V3>, i: usize, j: usize| -> Vec<u32> {
        let key = (i % na, (offset + j) % nb);
        if let Some(r) = rungs.get(&key) {
            return r.clone();
        }
        let (ia, ib) = (a_ids[key.0], b[key.1]);
        let (pa, pb) = (positions[ia as usize], positions[ib as usize]);
        let mut ids = vec![ia];
        for t in 1..rows {
            let f = t as f64 / rows as f64;
            positions.push(project(total, [0, 1, 2].map(|c| pa[c] + f * (pb[c] - pa[c])), step));
            ids.push(positions.len() as u32 - 1);
        }
        ids.push(ib);
        rungs.insert(key, ids.clone());
        ids
    };
    let mut faces: Vec<Vec<u32>> = Vec::new();
    for w in path.windows(2) {
        let (r0, r1) = (rung(positions, w[0].0, w[0].1), rung(positions, w[1].0, w[1].1));
        for t in 0..rows {
            let mut face = vec![r0[t], r0[t + 1], r1[t + 1], r1[t]];
            face.dedup();
            if face.len() > 1 && face.first() == face.last() {
                face.pop();
            }
            if face.len() >= 3 && (0..face.len()).all(|x| (x + 1..face.len()).all(|y| face[x] != face[y])) {
                faces.push(face);
            }
        }
    }
    Some(faces)
}

/// `loop_strip` for loops that run round together, the dynamic-programming bridge for the rest.
fn strip_between(positions: &mut Vec<V3>, a_ids: &[u32], b_ids: &[u32], total: &dyn Fn(V3) -> Option<f64>, step: f64, edge: f64) -> Option<Vec<Vec<u32>>> {
    loop_strip(positions, a_ids, b_ids, total, step, edge).or_else(|| if auto() || std::env::var_os("GEODE_QUAD_BRIDGE").is_some() { bridge_strip(positions, a_ids, b_ids, total, step, edge) } else { None })
}

/// Closes every border loop of at most `most` corners: triangulated by least area facing out and paired into quads. No
/// corner is added or moved.
fn fill_small_loops(positions: &[V3], faces: &mut Vec<Vec<u32>>, total: &dyn Fn(V3) -> Option<f64>, step: f64, most: usize) -> usize {
    fill_loops_on_surface(positions, faces, total, step, most, f64::INFINITY)
}

/// `fill_small_loops`, refusing a loop whose fill does not lie within `off` of the surface (a hole through the shape, or a
/// flat patch over a curve).
fn fill_loops_on_surface(positions: &[V3], faces: &mut Vec<Vec<u32>>, total: &dyn Fn(V3) -> Option<f64>, step: f64, most: usize, off: f64) -> usize {
    let outward: Vec<V3> = positions
        .iter()
        .map(|p| {
            let g = gradient(total, *p, step);
            g.map(|v| v / length(g).max(1e-30))
        })
        .collect();
    let mut existing: std::collections::HashSet<(u32, u32)> = Default::default();
    for f in faces.iter() {
        for k in 0..f.len() {
            existing.insert((f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])));
        }
    }
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    let mut loops = 0;
    for mut l in border_loops(faces) {
        if l.len() > most {
            continue;
        }
        l.reverse();
        let filler = triangulate(positions, &outward, &l);
        // A chord that is already an edge of the mesh would be used three times: leave that loop to the fill.
        let ring: std::collections::HashSet<(u32, u32)> = (0..l.len()).map(|k| (l[k].min(l[(k + 1) % l.len()]), l[k].max(l[(k + 1) % l.len()]))).collect();
        let doubled = filler.iter().flat_map(|t| (0..3).map(move |k| (t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3])))).any(|e| !ring.contains(&e) && existing.contains(&e));
        if doubled {
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() && l.len() > most / 4 {
                eprintln!("  loop of {} corners not closed: a chord is already an edge", l.len());
            }
            continue;
        }
        if off.is_finite() && filler.iter().any(|t| total(centroid3(positions[t[0] as usize], positions[t[1] as usize], positions[t[2] as usize])).is_none_or(|d| d.abs() > off)) {
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                eprintln!("  loop of {} corners not closed: the fill is off the surface", l.len());
            }
            continue;
        }
        if std::env::var_os("GEODE_QUAD_LOOPS").is_some() {
            eprintln!("  small loop {:?} -> triangles {:?}", l, filler);
        }
        triangles.extend(filler);
        loops += 1;
    }
    let mesh = crate::surface::RawMesh { positions: positions.iter().map(|p| p.map(|v| v as f32)).collect(), normals: vec![[0.0, 0.0, 1.0]; positions.len()], triangles };
    faces.extend(crate::polymesh::PolyMesh::from_triangles(&mesh).faces);
    loops
}

/// `GEODE_QUAD_AUTO=1`: trimmed grids, and of the two ways to close what is left (the usual fill, or paving rows and zipping)
/// the one that leaves fewer defects on this file.
fn auto() -> bool {
    FORCE_AUTO.load(std::sync::atomic::Ordering::Relaxed) || std::env::var_os("GEODE_QUAD_AUTO").is_some()
}

/// The run was cancelled (the Mesh graph's Stop button): the long loops give up and the caller discards what is left.
pub(crate) fn stop() -> bool {
    crate::meshgraph::CANCEL.load(std::sync::atomic::Ordering::Relaxed)
}

/// The most quads `mesh_file` takes on: past this the grids alone take minutes and gigabytes.
const MOST_QUADS: f64 = 250_000.0;

/// Set by `mesh_file`: the automatic mode without the environment variable.
pub(crate) static FORCE_AUTO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How the Quad Mesh node makes its quads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QuadMethod {
    /// A dense mesh of the whole surface, then Instant Meshes' fields guided by the shapes (`crate::quadfield`): closed.
    #[default]
    FieldAligned,
    /// A grid of quads on every shape, the gaps between closed (this module).
    Patches,
    /// The surface cut into patches by the shapes' faces, each filled with quads (`crate::quadfield`): closed.
    ShapePatches,
}

/// The Quad Mesh node of the Mesh graph: an SDF file as quads that follow its shapes.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct QuadMeshParams {
    pub file: String,
    /// Only this layer by name (empty: the visible ones).
    pub layer: String,
    /// The edge length of the quads, in the units of the file.
    pub edge: f32,
    /// A graph saved before there was a choice loads as the default.
    pub method: QuadMethod,
    /// Field-aligned only: split every face into quads, instead of leaving the odd triangle.
    pub pure: bool,
    /// Field-aligned only: where the patch method has a quad, the loops take its direction.
    pub patch_directions: bool,
    /// Shape patches only: stop before the quads and show the patches.
    pub show_patches: bool,
    /// Shape patches only: cut long thin patches across from junction to junction, before narrow ones are folded.
    pub cut_strips: bool,
    /// Shape patches only: patches narrower than this many triangles of the intermediate mesh join a neighbour.
    pub fold_narrow: f32,
    /// Shape patches only: the five and six cut counts T-junctions as corners.
    pub junction_corners: bool,
    /// Shape patches only: the wireframe draws the edges between patches in blue.
    pub patch_borders: bool,
    /// Shape patches only: rounds of relaxing the points inside each patch towards square quads (0: off). Border points never move.
    pub relax_rounds: u32,
    /// Mesh one half (quarter, eighth) of the file's shapes and mirror it (see `symmetry.rs`).
    pub symmetry: crate::symmetry::SymmetryParams,
}

impl Default for QuadMeshParams {
    fn default() -> Self {
        QuadMeshParams { file: String::new(), layer: String::new(), edge: 0.1, method: QuadMethod::FieldAligned, pure: false, patch_directions: true, show_patches: false, cut_strips: true, fold_narrow: 2.5, junction_corners: false, patch_borders: true, relax_rounds: 60, symmetry: Default::default() }
    }
}

/// The panel of the Quad Mesh node.
pub fn props(ui: &mut eframe::egui::Ui, p: &mut QuadMeshParams) {
    use eframe::egui;
    ui.weak("An SDF Composer file as quads that follow its shapes. No field goes in: the file is read here.");
    ui.weak(match p.method {
        QuadMethod::FieldAligned => "Field-aligned: the whole surface is covered, closed, with loops that turn with the boxes, cylinders, spheres, splines and the curves where they meet. Corners next to a crease or rim are put onto it; the loops themselves do not always run along it.",
        QuadMethod::ShapePatches => "Shape patches: the surface is cut where one shape or face ends and the next begins, and every piece is filled with a grid, so loops follow the shapes' own edges. Closed, quads with a few triangles where they keep a grid straight. Takes up to a minute; fails with a message on a shape it cannot close.",
        QuadMethod::Patches => "Patches: a grid of quads on every box, cylinder, sphere and spline, cut where the shapes meet, and what is left between closed with quads. Exact grids, but holes can stay, and shapes with repeats or mirrors have no grid of their own.",
    });
    crate::setting_ui(ui, "file", |ui| ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut p.file).hint_text("a .sdf file").desired_width(150.0).id_salt("quad mesh path"));
        if ui.button("Browse…").clicked() {
            let mut dialog = rfd::FileDialog::new().add_filter("SDF Modeler file", &["sdf"]);
            if let Some(dir) = std::path::Path::new(&p.file).parent().filter(|d| d.is_dir()) {
                dialog = dialog.set_directory(dir);
            }
            if let Some(picked) = dialog.pick_file() {
                p.file = picked.to_string_lossy().into_owned();
            }
        }
    }));
    if !p.file.is_empty()
        && let Ok(all) = &*crate::sdf_node::load(&crate::sdf_node::resolve(&p.file))
        && (all.layers.len() > 1 || !p.layer.is_empty())
    {
        crate::setting_ui(ui, "layer", |ui| ui.horizontal(|ui| {
            ui.label("layer");
            let shown = if p.layer.is_empty() { "All layers".to_string() } else { p.layer.clone() };
            egui::ComboBox::from_id_salt("quad mesh layer").selected_text(shown).show_ui(ui, |ui| {
                ui.selectable_value(&mut p.layer, String::new(), "All layers");
                for name in &all.layers {
                    ui.selectable_value(&mut p.layer, name.clone(), name);
                }
            });
        }));
    }
    let d = QuadMeshParams::default();
    crate::setting(ui, "method", &mut p.method, d.method, |ui, v| {
        egui::ComboBox::from_label("method")
            .selected_text(match v {
                QuadMethod::FieldAligned => "Field-aligned",
                QuadMethod::Patches => "Patches",
                QuadMethod::ShapePatches => "Shape patches",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(v, QuadMethod::FieldAligned, "Field-aligned");
                ui.selectable_value(v, QuadMethod::Patches, "Patches");
                ui.selectable_value(v, QuadMethod::ShapePatches, "Shape patches");
            });
    });
    ui.add_enabled_ui(p.method == QuadMethod::FieldAligned, |ui| {
        crate::setting(ui, "pure", &mut p.pure, d.pure, |ui, v| _ = ui.checkbox(v, "quads only").on_hover_text("Off: mostly quads, with some triangles; loops follow the shapes a little better. On: every face is split into quads (fewer irregular vertices); a quad that is too bent is still written as two triangles."));
        crate::setting(ui, "patch_directions", &mut p.patch_directions, d.patch_directions, |ui, v| _ = ui.checkbox(v, "follow patch grids").on_hover_text("Where the patch method would lay a grid on a shape, the loops take its direction. Cleaner at short edges; at long edges it can add irregular vertices. Takes longer."));
    });
    ui.add_enabled_ui(p.method == QuadMethod::ShapePatches, |ui| {
        crate::setting(ui, "show_patches", &mut p.show_patches, d.show_patches, |ui, v| _ = ui.checkbox(v, "show patches only").on_hover_text("Stops before any quads: the preview draws the borders between patches (blue where the surface bends sharply across them), and shades the patches that will fill badly or not at all. Works on shapes the quads fail on. Switch off to get quads again."));
        crate::setting(ui, "cut_strips", &mut p.cut_strips, d.cut_strips, |ui, v| _ = ui.checkbox(v, "cut thin strips").on_hover_text("Long thin patches are cut across where a junction faces a junction on the other side, so the neighbours' borders carry on across them."));
        crate::setting(ui, "fold_narrow", &mut p.fold_narrow, d.fold_narrow, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).range(0.0..=20.0).speed(0.05).prefix("fold narrower than ")).on_hover_text("A patch whose average width is under this joins a neighbour, after all the cutting, but never across a border on a sharp bend (blue in the patches preview). In triangles of the intermediate mesh (about 1/200 of a model this size each). 0 keeps every patch."));
        crate::setting(ui, "relax_rounds", &mut p.relax_rounds, d.relax_rounds, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).range(0..=500).speed(0.5).prefix("relax rounds ")).on_hover_text("Rounds of relaxing the points inside each patch so the quads get squarer and more even, never moving a point on a patch border. It stops early when nothing moves. 0: off (a lighter smoothing and straightening is used instead)."));
        crate::setting(ui, "junction_corners", &mut p.junction_corners, d.junction_corners, |ui, v| _ = ui.checkbox(v, "T-junctions are corners").on_hover_text("Every point where another border arrives counts as a corner when five and six cornered patches are cut, so a rectangle with a T on one side becomes two rectangles. Each patch is cut once. Off: only points where the outline turns count."));
        crate::setting(ui, "patch_borders", &mut p.patch_borders, d.patch_borders, |ui, v| _ = ui.checkbox(v, "show patch borders").on_hover_text("The wireframe of the preview draws the quad edges between patches in blue, over the rest."));
    });
    crate::symmetry::ui(ui, &mut p.symmetry, Ok(()));
    crate::setting(ui, "edge", &mut p.edge, d.edge, |ui, v| _ = ui.add(egui::DragValue::new(v).update_while_editing(false).range(0.001..=100.0).speed(0.002).prefix("edge ").suffix(" (file units)")).on_hover_text("The edge length of the quads, in the units of the SDF file. Half the edge is four times the quads and cleaner seams; about 0.03 to 0.1 for a shape a unit or two across."));
}

/// The quads of a whole SDF file: every visible layer's assembly meshed with the automatic mode at `edge`, placed by the layer's
/// own placement, as triangles (a quad is two, and the Mesh output writes them as a quad again). The polygons of five or more
/// corners are fanned. `layer` picks one layer by name (empty: the visible ones); `place` takes a point of the file to where the
/// result should be. `progress` is told how far along it is in thousandths.
#[cfg(test)]
pub fn mesh_file(file: &crate::sdf_file::SdfFile, edge: f64, layer: &str, place: &dyn Fn(V3) -> V3, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<crate::surface::RawMesh, String> {
    mesh_file_mirrored(file, edge, layer, &[], place, log, progress)
}

/// `mesh_file` of a file cut to the positive side of `planes` (axis, coordinate; `crate::symmetry::half_file`): the cap is dropped
/// and the half mirrored (the triangles, as the method writes triangles).
pub fn mesh_file_mirrored(file: &crate::sdf_file::SdfFile, edge: f64, layer: &str, planes: &[(usize, f64)], place: &dyn Fn(V3) -> V3, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<crate::surface::RawMesh, String> {
    FORCE_AUTO.store(true, std::sync::atomic::Ordering::Relaxed);
    let edge_in_file = edge.max(1e-4);
    // How many quads that edge makes, from the surface area of a coarse mesh: refused when it would be absurd.
    let area = crate::sdf_mesh::raw_mesh_from_file(file, 48)?.surface_area() as f64;
    let expected = area / (edge_in_file * edge_in_file);
    if expected > MOST_QUADS {
        return Err(format!("an edge of {edge_in_file} makes about {expected:.0} quads (the limit is {MOST_QUADS:.0}): use a longer edge"));
    }
    log(&format!("quads of the SDF shapes, edge {edge_in_file:.4}, about {expected:.0} quads"));
    let mut mesh = crate::surface::RawMesh::default();
    let fields = crate::sdf_model::layer_fields(file);
    let layers = fields.len().max(1) as u32;
    for (n, field) in fields.iter().enumerate() {
        let (from, share) = (1000 * n as u32 / layers, 1000 / layers);
        progress(from);
        if !layer.is_empty() && field.name != layer || layer.is_empty() && field.hidden {
            continue;
        }
        let settings = QuadSettings { edge: edge_in_file / field.layer_scale().max(1e-9), tolerance: 0.05 };
        let shapes = field.primitives();
        let usable = shapes.iter().filter(|p| !p.complicated && matches!(p.mode, Mode::Add | Mode::Sub | Mode::Intersect)).count();
        if usable == 0 {
            log(&format!("  layer {n}: no box, cylinder, sphere or spline to cover, left out"));
            continue;
        }
        if stop() {
            return Err("cancelled".into());
        }
        let t0 = std::time::Instant::now();
        let covered = patches(field, &shapes, settings);
        if std::env::var_os("GEODE_QUAD_TIMES").is_some() {
            eprintln!("  patches {:?}", t0.elapsed());
        }
        progress(from + share / 5);
        log(&format!("  layer {n}: {} quads of the shapes themselves, closing what is left between them", covered.faces.len()));
        if stop() {
            return Err("cancelled".into());
        }
        let hull = close_gaps(field, &shapes, &covered, settings);
        if stop() {
            return Err("cancelled".into());
        }
        let base = mesh.positions.len() as u32;
        mesh.positions.extend(hull.positions.iter().map(|p| place(field.to_file(*p)).map(|v| v as f32)));
        // Each triangle faces out of the shape: toward where the field rises, a little way out along its own normal (a viewer
        // paints a back face red, and a quad that is folded has one triangle each way). The gradient at the middle of a face next to
        // a thin neighbour can point at the neighbour, so it is only the fallback.
        let total = |p: V3| field.assembly_distance(p);
        let step_out = 0.3 * settings.edge;
        let mut dropped = 0;
        let mut flipped: std::collections::BTreeMap<i64, usize> = Default::default();
        for face in &hull.faces {
            for k in 1..face.len().saturating_sub(1) {
                let mut t = [face[0], face[k], face[k + 1]];
                let c = t.map(|i| hull.positions[i as usize]);
                let normal = cross(sub(c[1], c[0]), sub(c[2], c[0]));
                let len = length(normal);
                if len < 1e-18 {
                    continue;
                }
                let middle = [0, 1, 2].map(|a| (c[0][a] + c[1][a] + c[2][a]) / 3.0);
                // A triangle that floats in the air or hides in the material is a leftover of a fill across an opening, not surface.
                let longest = (0..3).map(|k| length(sub(c[(k + 1) % 3], c[k]))).fold(0.0, f64::max);
                if longest > 3.0 * settings.edge && total(middle).is_none_or(|d| d.abs() > 0.6 * settings.edge) {
                    dropped += 1;
                    continue;
                }
                let (out, back) = ([0, 1, 2].map(|a| middle[a] + step_out * normal[a] / len), [0, 1, 2].map(|a| middle[a] - step_out * normal[a] / len));
                let inward = match (total(out), total(back)) {
                    (Some(o), Some(b)) => o < b,
                    _ => dot(normal, gradient(&total, middle, settings.edge * 1e-3)) < 0.0,
                };
                if std::env::var_os("GEODE_QUAD_BAND").is_some() && (middle[1] - 0.84).abs() < 0.03 {
                    eprintln!("  band face at r {:.3} y {:.3}: total {:?}, out {:?} back {:?}, turned {inward}, edge {:.3}", (middle[0] * middle[0] + middle[2] * middle[2]).sqrt(), middle[1], total(middle), total(out), total(back), (0..3).map(|k| length(sub(c[(k + 1) % 3], c[k]))).fold(0.0, f64::max));
                }
                if inward {
                    t.swap(1, 2);
                    *flipped.entry((middle[1] * 10.0).round() as i64).or_default() += 1;
                }
                mesh.triangles.push([base + t[0], base + t[1], base + t[2]]);
            }
        }
        log(&format!("  layer {n}: {} faces, {dropped} triangles floating off the surface left out", hull.faces.len()));
        if std::env::var_os("GEODE_QUAD_TIMES").is_some() {
            eprintln!("  turned by the field, by height x10: {flipped:?}");
        }
    }
    if !planes.is_empty() && !mesh.triangles.is_empty() {
        let half = mesh.triangles.len();
        let mut cut = crate::symmetry::PolyCut {
            positions: mesh.positions.iter().map(|p| p.map(|v| v as f64)).collect(),
            faces: mesh.triangles.iter().map(|t| t.to_vec()).collect(),
            edges: Vec::new(),
        };
        let done = crate::symmetry::mirror_close(&mut cut, planes, edge_in_file);
        mesh.positions = cut.positions.iter().map(|p| p.map(|v| v as f32)).collect();
        mesh.triangles = cut.faces.iter().map(|f| [f[0], f[1], f[2]]).collect();
        let (open, many, one_way) = crate::symmetry::edge_defects(&cut.faces);
        log(&format!("symmetry: meshed {half} triangles, {} cap triangles dropped, {} points welded on the planes, {} triangles in all ({open} open edges, {many} on 3 or more faces, {one_way} wound twice)", done.removed, done.welded, mesh.triangles.len()));
    }
    mesh.normals = vec![[0.0, 0.0, 1.0]; mesh.positions.len()];
    if mesh.triangles.is_empty() {
        return Err("the file has no visible layer made of boxes, cylinders, spheres or splines".into());
    }
    Ok(mesh)
}

fn clip_on() -> bool {
    auto() || std::env::var_os("GEODE_QUAD_CLIP").is_some()
}

/// How much is wrong with a hull: open edges, edges used three times or run the same way twice, faces turned in or hidden, thin
/// triangles. Lower is better.
fn defects(m: &HullMeasure) -> f64 {
    2.0 * m.border_edges as f64 + 5.0 * m.overused_edges as f64 + 2.0 * m.inconsistent_edges as f64 + m.flipped as f64 + 2.0 * m.hidden as f64 + 0.5 * m.thin as f64
}

pub fn close_gaps(field: &LayerField, shapes: &[Primitive], patches: &Patches, settings: QuadSettings) -> Hull {
    let mode = std::env::var("GEODE_QUAD_FILL").unwrap_or_default();
    if auto() && mode.is_empty() {
        let t0 = std::time::Instant::now();
        let usual = close_gaps_as(field, shapes, patches, settings, "");
        let t1 = std::time::Instant::now();
        let paved = close_gaps_as(field, shapes, patches, settings, "pave");
        if std::env::var_os("GEODE_QUAD_TIMES").is_some() {
            eprintln!("  usual fill {:?}, paving {:?}", t1 - t0, t1.elapsed());
        }
        let (a, b) = (defects(&measure_hull(field, &usual, settings.edge)), defects(&measure_hull(field, &paved, settings.edge)));
        eprintln!("  defects: usual fill {a:.0}, paving {b:.0}");
        let mut best = if b < a { paved } else { usual };
        // What is still open and not too big is closed as it is: a flat fill that lies on the surface.
        let total = |p: V3| field.assembly_distance(p);
        let leftover_off: f64 = std::env::var("GEODE_LEFTOVER_OFF").ok().and_then(|v| v.parse().ok()).unwrap_or(0.8);
        let closed = fill_loops_on_surface(&best.positions, &mut best.faces, &total, settings.edge * 1e-3, 80usize.max((2.4 / settings.edge) as usize), leftover_off * settings.edge);
        eprintln!("  {closed} more loops closed as they are");
        return best;
    }
    close_gaps_as(field, shapes, patches, settings, &mode)
}

fn close_gaps_as(field: &LayerField, shapes: &[Primitive], patches: &Patches, settings: QuadSettings, mode: &str) -> Hull {
    // Grids trimmed along the curves where the shapes meet: both sides of a seam lie on the same curve, so what is left is
    // to merge the corners that meet along it.
    let trimmed;
    let patches = if clip_on() {
        let total = |p: V3| field.assembly_distance(p);
        let mut welded = Patches { positions: patches.positions.clone(), faces: patches.faces.clone(), owner: Vec::new() };
        let reach: f64 = std::env::var("GEODE_SEAM_REACH").ok().and_then(|v| v.parse().ok()).unwrap_or(0.6);
        let snap: f64 = std::env::var("GEODE_SEAM_SNAP").ok().and_then(|v| v.parse().ok()).unwrap_or(0.35);
        // A blend moves the surface off the crease by a fraction of its width, whatever the edge: at a short edge the corners of two
        // patches can be further apart than a third of it, so the distances have a floor in the file's units.
        let mut blends: Vec<f64> = shapes.iter().map(|s| s.blend).filter(|b| *b > 1e-6).collect();
        blends.sort_by(f64::total_cmp);
        let typical = blends.get(blends.len() / 2).copied().unwrap_or(0.0);
        let floor: f64 = std::env::var("GEODE_SNAP_FLOOR").ok().and_then(|v| v.parse().ok()).unwrap_or((0.8 * typical).min(0.8 * settings.edge));
        let joined = weld_seams(&mut welded.positions, &mut welded.faces, &total, settings.edge * 1e-3, (reach * settings.edge).max(1.5 * floor), (snap * settings.edge).max(floor));
        eprintln!("  seams: {joined} corners merged or inserted");
        if std::env::var_os("GEODE_STOP_AFTER_SEAMS").is_some() {
            return Hull { positions: welded.positions, faces: welded.faces, report: FillReport::default() };
        }
        // The little holes the cut corners leave are closed on their own, before the fill groups loops that face each other.
        let most: usize = std::env::var("GEODE_SMALL_LOOP").ok().and_then(|v| v.parse().ok()).unwrap_or(8usize.max((0.24 / settings.edge) as usize));
        let small = fill_small_loops(&welded.positions, &mut welded.faces, &total, settings.edge * 1e-3, most);
        eprintln!("  {small} small loops closed");
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            let mut u: HashMap<(u32, u32), u32> = HashMap::new();
            for f in &welded.faces {
                for k in 0..f.len() {
                    let (x, y) = (f[k], f[(k + 1) % f.len()]);
                    *u.entry((x.min(y), x.max(y))).or_default() += 1;
                }
            }
            let bad: Vec<_> = u.iter().filter(|(_, n)| **n > 2).map(|(k, _)| *k).collect();
            eprintln!("  after the small loops: {} edges used 3+ times", bad.len());
            for (x, y) in bad.iter().take(5) {
                let (a, b) = (welded.positions[*x as usize], welded.positions[*y as usize]);
                let users: Vec<usize> = welded.faces.iter().filter(|f| (0..f.len()).any(|k| { let (p, q) = (f[k], f[(k + 1) % f.len()]); (p.min(q), p.max(q)) == (*x, *y) })).map(|f| f.len()).collect();
                eprintln!("    edge at {:.3?} -> {:.3?} used by faces of {:?} corners", a, b, users);
            }
        }
        welded.owner = vec![0; welded.faces.len()];
        if std::env::var_os("GEODE_STOP_AFTER_SMALL").is_some() {
            return Hull { positions: welded.positions, faces: welded.faces, report: FillReport::default() };
        }
        trimmed = welded;
        &trimmed
    } else {
        patches
    };
    if mode == "weld" {
        let total = |p: V3| field.assembly_distance(p);
        let mut welded = Patches { positions: patches.positions.clone(), faces: patches.faces.clone(), owner: Vec::new() };
        let blend = shapes.iter().map(|s| s.blend).fold(0.0, f64::max);
        let reach = 2.5 * settings.edge + 0.5 * blend;
        let step = settings.edge * 1e-3;
        // Coaxial rings that face each other already get clean strips; the welding is for the seams that have no such rings.
        let outward = |p: V3| {
            let g = gradient(&total, p, step);
            g.map(|v| v / length(g).max(1e-30))
        };
        let loops: Vec<Vec<u32>> = border_loops(&patches.faces)
            .into_iter()
            .map(|mut l| {
                l.reverse();
                l
            })
            .collect();
        for (i, j, fit_a, fit_b) in pair_rings(&welded.positions, &loops, settings.edge, reach + 3.0 * blend, &outward) {
            for mut face in ring_strip(&mut welded.positions, &loops[i], &loops[j], &fit_a, &fit_b, &total, step, settings.edge) {
                let c: Vec<V3> = face.iter().map(|&k| welded.positions[k as usize]).collect();
                let middle = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
                if dot(newell(&c), outward(middle)) < 0.0 {
                    face.reverse();
                }
                welded.faces.push(face);
            }
        }
        let joined = weld_seams(&mut welded.positions, &mut welded.faces, &total, settings.edge * 1e-3, reach, 0.3 * settings.edge);
        eprintln!("  welded {joined} corners");
        welded.owner = vec![0; welded.faces.len()];
        return close_gaps_with(field, shapes, &welded, settings, "");
    }
    if mode == "pave" {
        // Rows grown from both sides of a gap until they are one row apart, zipped, and the usual fill for what is left.
        let total = |p: V3| field.assembly_distance(p);
        let step = settings.edge * 1e-3;
        let blend = shapes.iter().map(|s| s.blend).fold(0.0, f64::max);
        let outward = |p: V3| {
            let g = gradient(&total, p, step);
            g.map(|v| v / length(g).max(1e-30))
        };
        let mut positions = patches.positions.clone();
        let mut faces = patches.faces.clone();
        let loops: Vec<Vec<u32>> = border_loops(&patches.faces)
            .into_iter()
            .map(|mut l| {
                l.reverse();
                l
            })
            .collect();
        let ring_reach = 2.5 * settings.edge + 3.5 * blend;
        for (i, j, fit_a, fit_b) in pair_rings(&positions, &loops, settings.edge, ring_reach, &outward) {
            for mut face in ring_strip(&mut positions, &loops[i], &loops[j], &fit_a, &fit_b, &total, step, settings.edge) {
                let c: Vec<V3> = face.iter().map(|&k| positions[k as usize]).collect();
                let middle = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
                if dot(newell(&c), outward(middle)) < 0.0 {
                    face.reverse();
                }
                faces.push(face);
            }
        }
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            let area: f64 = faces.iter().map(|f| 0.5 * length(newell(&f.iter().map(|&i| positions[i as usize]).collect::<Vec<_>>()))).sum();
            eprintln!("  patches {} faces, with ring strips {} faces; area {area:.3}", patches.faces.len(), faces.len());
        }
        let narrow_by: f64 = std::env::var("GEODE_NARROW").ok().and_then(|v| v.parse().ok()).unwrap_or(2.2);
        let (narrow, reach) = (narrow_by * settings.edge, 2.5 * settings.edge + 0.5 * blend);
        // Rows grow one edge at a time, so a wide band takes more rounds at a short edge.
        let rounds = 20usize.max((0.6 / settings.edge) as usize);
        for round in 0..rounds {
            if stop() {
                break;
            }
            let zipped = if std::env::var_os("GEODE_NOZIP").is_some() { Vec::new() } else { zip_gaps(&positions, &faces, &total, step, narrow) };
            let zn = zipped.len();
            let area_of = |fs: &[Vec<u32>], p: &[V3]| fs.iter().map(|f| 0.5 * length(newell(&f.iter().map(|&i| p[i as usize]).collect::<Vec<_>>()))).sum::<f64>();
            let zarea = area_of(&zipped, &positions);
            faces.extend(zipped);
            let before = faces.len();
            let rows = pave_row(&mut positions, &mut faces, &total, step, settings.edge, narrow, reach);
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                eprintln!("  pave round {round}: {zn} zipped (area {zarea:.3}), {rows} paved (area {:.3})", area_of(&faces[before..], &positions));
            }
            if zn + rows == 0 {
                break;
            }
        }
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            let mut sizes: std::collections::BTreeMap<usize, usize> = Default::default();
            for l in border_loops(&faces) {
                *sizes.entry(l.len()).or_default() += 1;
            }
            eprintln!("  after paving, border loops by length: {sizes:?}");
        }
        // Slits too narrow to zip: pull the two sides together and merge what meets.
        let slit: f64 = std::env::var("GEODE_SLIT").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
        if slit > 0.0 {
            let joined = weld_seams(&mut positions, &mut faces, &total, step, slit * settings.edge, 0.3 * settings.edge);
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                eprintln!("  slit welding joined {joined} corners");
            }
        }
        let most: usize = std::env::var("GEODE_SMALL_LOOP").ok().and_then(|v| v.parse().ok()).unwrap_or(8usize.max((0.24 / settings.edge) as usize));
        let small = fill_small_loops(&positions, &mut faces, &total, step, most);
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            eprintln!("  closed {small} small loops");
        }
        if std::env::var_os("GEODE_PAVE_ONLY").is_some() {
            let turned = orient_consistently(&positions, &mut faces, &|p| gradient(&total, p, step));
            return Hull { positions, faces, report: FillReport { turned, ..Default::default() } };
        }
        let next = Patches { owner: vec![0; faces.len()], positions, faces };
        return close_gaps_with(field, shapes, &next, settings, "");
    }
    if mode == "zipfill" {
        // The zipper first (it moves nothing of the patches), then the usual fill for what it left open.
        let zipped = close_gaps_with(field, shapes, patches, settings, "zipper");
        let next = Patches { owner: vec![0; zipped.faces.len()], positions: zipped.positions, faces: zipped.faces };
        return close_gaps_with(field, shapes, &next, settings, "");
    }
    close_gaps_with(field, shapes, patches, settings, mode)
}

fn close_gaps_with(field: &LayerField, shapes: &[Primitive], patches: &Patches, settings: QuadSettings, mode: &str) -> Hull {
    let total = |p: V3| field.assembly_distance(p);
    let step = settings.edge * 1e-3;
    let mut positions = patches.positions.clone();
    let mut report = FillReport::default();
    let loops: Vec<Vec<u32>> = border_loops(&patches.faces)
        .into_iter()
        .map(|mut l| {
            l.reverse();
            l
        })
        .collect();
    report.loops = loops.len();
    // Loops that come close to each other are the two sides of one gap.
    let _ = shapes;
    let reach = 2.5 * settings.edge + 0.5 * shapes.iter().map(|s| s.blend).fold(0.0, f64::max);
    let mut consumed = vec![false; loops.len()];
    let mut strip_faces: Vec<Vec<u32>> = Vec::new();
    let outward_unit = |p: V3| {
        let g = gradient(&total, p, step);
        g.map(|v| v / length(g).max(1e-30))
    };
    // Rings can face each other across a wide blend: the facing check keeps wrong pairs out.
    let ring_reach = reach + 3.0 * shapes.iter().map(|s| s.blend).fold(0.0, f64::max);
    for (i, j, fit_a, fit_b) in pair_rings(&positions, &loops, settings.edge, ring_reach, &outward_unit) {
        let faces = ring_strip(&mut positions, &loops[i], &loops[j], &fit_a, &fit_b, &total, step, settings.edge);
        strip_faces.extend(faces);
        consumed[i] = true;
        consumed[j] = true;
        report.strips += 1;
    }
    if mode == "zipper" {
        let outward_at = |c: &[V3]| gradient(&total, [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64), step);
        let mut faces: Vec<Vec<u32>> = patches.faces.clone();
        for mut face in strip_faces {
            let c: Vec<V3> = face.iter().map(|&i| positions[i as usize]).collect();
            if dot(newell(&c), outward_at(&c)) < 0.0 {
                face.reverse();
            }
            faces.push(face);
        }
        let zip_reach = 2.5 * settings.edge + 0.5 * shapes.iter().map(|s| s.blend).fold(0.0, f64::max);
        let added = zip_gaps(&positions, &faces, &total, step, zip_reach);
        report.filler_triangles = added.len();
        report.filled = 1;
        faces.extend(added);
        report.turned = orient_consistently(&positions, &mut faces, &|p| gradient(&total, p, step));
        unfold(&mut positions, &faces, &total, step, 30);
        report.collapsed = collapse_thin(&mut positions, &mut faces, &total, step);
        return Hull { positions, faces, report };
    }
    if mode == "surface" {
        // What the ring strips left open is filled from a surface nets mesh of the whole.
        let outward_at = |c: &[V3]| gradient(&total, [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64), step);
        let mut covered: Vec<Vec<u32>> = patches.faces.clone();
        for mut face in strip_faces {
            let c: Vec<V3> = face.iter().map(|&i| positions[i as usize]).collect();
            if dot(newell(&c), outward_at(&c)) < 0.0 {
                face.reverse();
            }
            covered.push(face);
        }
        let filler = fill_from_surface(&mut positions, &mut covered, &|p| field.assembly_distance(p), step, settings.edge);
        report.filler_triangles = filler.len();
        report.filled = 1;
        let mut faces = covered;
        faces.extend(filler);
        report.turned = orient_consistently(&positions, &mut faces, &|p| gradient(&total, p, step));
        unfold(&mut positions, &faces, &total, step, 30);
        report.collapsed = collapse_thin(&mut positions, &mut faces, &total, step);
        return Hull { positions, faces, report };
    }
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        for (k, l) in loops.iter().enumerate() {
            let c = l.iter().map(|&i| positions[i as usize]).fold([0.0; 3], |m, p| [m[0] + p[0], m[1] + p[1], m[2] + p[2]]).map(|v| v / l.len() as f64);
            let moved: Vec<V3> = l.iter().map(|&i| sub(positions[i as usize], c)).collect();
            let normal = newell(&moved);
            let axis = normal.map(|v| v / length(normal).max(1e-30));
            let flat = moved.iter().map(|p| dot(*p, axis).abs()).fold(0.0, f64::max);
            let radii: Vec<f64> = moved.iter().map(|p| length(sub(*p, axis.map(|v| v * dot(*p, axis))))).collect();
            let (lo, hi) = radii.iter().fold((f64::MAX, 0.0f64), |(a, b), r| (a.min(*r), b.max(*r)));
            eprintln!("  loop {k}: {} points, centre y {:.3}, axis {:.2?}, plane error {:.3}, radius {:.3} to {:.3}, {}", l.len(), c[1], axis, flat, lo, hi, if consumed[k] { "in a strip" } else { "left to the fill" });
        }
    }
    // Loops are the sides of one gap when edges of them face each other across it: the unmeshed side of each edge points
    // at the other, and they are close.
    let mut edges: Vec<(usize, V3, V3)> = Vec::new();
    for (k, l) in loops.iter().enumerate() {
        if consumed[k] {
            continue;
        }
        for e in 0..l.len() {
            let (a, b) = (positions[l[e] as usize], positions[l[(e + 1) % l.len()] as usize]);
            let middle = [0, 1, 2].map(|i| 0.5 * (a[i] + b[i]));
            let side = cross(outward_unit(middle), sub(b, a));
            let len = length(side).max(1e-30);
            edges.push((k, middle, side.map(|v| v / len)));
        }
    }
    // How many edges of each pair of loops face each other; the loops that face each other most are one gap's two sides.
    let mut facing: HashMap<(usize, usize), usize> = HashMap::new();
    for (k, middle, side) in &edges {
        let best = edges
            .iter()
            .filter(|(other, m2, _)| other != k && dot(sub(*m2, *middle), *side) > 0.0 && length(sub(*m2, *middle)) < reach)
            .min_by(|x, y| length(sub(x.1, *middle)).total_cmp(&length(sub(y.1, *middle))));
        if let Some((other, m2, side2)) = best
            && dot(sub(*middle, *m2), *side2) > 0.0
        {
            *facing.entry(((*k).min(*other), (*k).max(*other))).or_default() += 1;
        }
    }
    // Two loops that face each other along most of their length are the two sides of one gap: strips between them first.
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        let mut all: Vec<(usize, usize, usize, usize, usize)> = facing.iter().map(|(k, n)| (k.0, k.1, loops[k.0].len(), loops[k.1].len(), *n)).collect();
        all.sort();
        eprintln!("  facing (loop a, loop b, points a, points b, facing edges): {all:?}");
    }
    let mut ranked: Vec<((usize, usize), f64)> = facing.iter().filter(|(k, _)| loops[k.0].len() <= 64 && loops[k.1].len() <= 64).map(|(k, n)| (*k, *n as f64 / loops[k.0].len().max(loops[k.1].len()) as f64)).filter(|(_, r)| *r >= 0.85).collect();
    ranked.sort_by(|x, y| y.1.total_cmp(&x.1).then(x.0.cmp(&y.0)));
    for ((a, b), _) in ranked {
        if consumed[a] || consumed[b] {
            continue;
        }
        if let Some(faces) = strip_between(&mut positions, &loops[a], &loops[b], &total, step, settings.edge) {
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                eprintln!("  loop strip between loops of {} and {} points: {} faces", loops[a].len(), loops[b].len(), faces.len());
            }
            strip_faces.extend(faces);
            report.strips += 1;
            consumed[a] = true;
            consumed[b] = true;
        }
    }
    facing.retain(|(a, b), _| !consumed[*a] && !consumed[*b]);
    // Loops that face each other are one gap, however many there are.
    let mut owner: Vec<usize> = (0..loops.len()).collect();
    fn find(owner: &mut [usize], mut i: usize) -> usize {
        while owner[i] != i {
            owner[i] = owner[owner[i]];
            i = owner[i];
        }
        i
    }
    for (a, b) in facing.keys() {
        let (ra, rb) = (find(&mut owner, *a), find(&mut owner, *b));
        owner[ra] = rb;
    }
    let mut gaps: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..loops.len() {
        if !consumed[i] {
            let r = find(&mut owner, i);
            gaps.entry(r).or_default().push(i);
        }
    }
    // Two loops that border one gap get rows of quads between them when they run round together.
    let pairs: Vec<usize> = gaps.iter().filter(|(_, m)| m.len() == 2).map(|(k, _)| *k).collect();
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        let mut sizes: Vec<(usize, usize)> = gaps.values().map(|m| (m.len(), m.iter().map(|&k| loops[k].len()).sum::<usize>())).collect();
        sizes.sort();
        eprintln!("  gaps (loops, points): {sizes:?}");
    }
    for key in pairs {
        let members = gaps[&key].clone();
        let (a, b) = (members[0], members[1]);
        if let Some(faces) = strip_between(&mut positions, &loops[a], &loops[b], &total, step, settings.edge) {
            strip_faces.extend(faces);
            report.strips += 1;
            gaps.remove(&key);
        }
    }
    report.gaps = gaps.len();
    let outward: Vec<V3> = positions
        .iter()
        .map(|p| {
            let g = gradient(&total, *p, step);
            let l = length(g).max(1e-30);
            g.map(|v| v / l)
        })
        .collect();
    let mut filler: Vec<[u32; 3]> = Vec::new();
    let mut gap_list: Vec<Vec<usize>> = gaps.into_values().collect();
    gap_list.sort();
    // The triangles that fill the gap bounded by `members`, with the share of them that are thin; None when the fill would
    // be wrong (too big a polygon, too much area for a gap that is about a quad wide, or an edge that crosses the shape).
    let fill_inward: f64 = std::env::var("GEODE_FILL_INWARD").ok().and_then(|v| v.parse().ok()).unwrap_or(2.0);
    // A polygon of this many corners: a length (6) at small edge lengths, so the same bands are taken on at any edge.
    let fill_ring: usize = std::env::var("GEODE_FILL_RING").ok().and_then(|v| v.parse().ok()).unwrap_or(if auto() { 200usize.max((6.0 / settings.edge) as usize) } else { 700 });
    let fill_worst: f64 = std::env::var("GEODE_FILL_WORST").ok().and_then(|v| v.parse().ok()).unwrap_or(1e9);
    let try_fill = |positions: &[V3], members: &[usize]| -> Option<(Vec<[u32; 3]>, f64)> {
        let mut sorted = members.to_vec();
        sorted.sort_by_key(|&m| std::cmp::Reverse(loops[m].len()));
        let mut ring = loops[sorted[0]].clone();
        for &m in &sorted[1..] {
            ring = bridge(&positions, &ring, &loops[m]);
        }
        // A loop alone is a hole only when it is small; a big one has unmeshed surface beyond it that no fill should cover.
        let small_hole = members.len() > 1 || {
            let c = ring.iter().map(|&i| positions[i as usize]).fold([0.0; 3], |m, p| [m[0] + p[0], m[1] + p[1], m[2] + p[2]]).map(|v| v / ring.len() as f64);
            ring.iter().all(|&i| length(sub(positions[i as usize], c)) <= 2.0 * settings.edge)
        };
        let debug = std::env::var_os("GEODE_QUAD_DEBUG").is_some();
        if ring.len() > fill_ring {
            if debug {
                eprintln!("  not filled: {} loops, polygon {} points, too big", members.len(), ring.len());
            }
            return None;
        }
        let triangles = triangulate(&positions, &outward, &ring);
        // A fill that mostly faces into the shape is a cap inside it (where a handle enters the body), not a gap.
        let inward = count_inward(field, positions, &triangles, step) as f64 / triangles.len().max(1) as f64;
        if inward > fill_inward {
            if debug {
                eprintln!("  not filled: {} loops, polygon {} points, {:.0} percent of the fill faces into the shape", members.len(), ring.len(), 100.0 * inward);
            }
            return None;
        }
        let area: f64 = triangles.iter().map(|t| 0.5 * length(cross(sub(positions[t[1] as usize], positions[t[0] as usize]), sub(positions[t[2] as usize], positions[t[0] as usize])))).sum();
        let border: f64 = members.iter().map(|&m| (0..loops[m].len()).map(|k| length(sub(positions[loops[m][k] as usize], positions[loops[m][(k + 1) % loops[m].len()] as usize]))).sum::<f64>()).sum();
        let allowed = (reach * border).max(std::f64::consts::PI * (2.0 * settings.edge).powi(2));
        let longest = triangles.iter().flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3]))).map(|(a, b)| length(sub(positions[a as usize], positions[b as usize]))).fold(0.0, f64::max);
        if area > allowed || longest > 6.0 * settings.edge {
            if debug {
                eprintln!("  not filled: {} loops, polygon {} points, fill area {area:.3} against {allowed:.3}, longest edge {longest:.3}", members.len(), ring.len());
            }
            return None;
        }
        // A hole through the shape is not a gap: the surface is not under the middle of the fill.
        let off: f64 = triangles.iter().map(|t| total(centroid3(positions[t[0] as usize], positions[t[1] as usize], positions[t[2] as usize])).map_or(0.0, f64::abs)).sum::<f64>() / triangles.len().max(1) as f64;
        // A big lone loop is a hole of the surface only when the fill lies on it.
        // Nor is it a gap when part of the fill floats in the air or hides in the material (the opening of a handle).
        let worst: f64 = triangles.iter().map(|t| total(centroid3(positions[t[0] as usize], positions[t[1] as usize], positions[t[2] as usize])).map_or(0.0, f64::abs)).fold(0.0, f64::max);
        if worst > fill_worst * settings.edge {
            if debug {
                eprintln!("  not filled: {} loops, polygon {} points, part of the fill is {worst:.3} from the surface", members.len(), ring.len());
            }
            return None;
        }
        if off > if small_hole { 0.6 } else { 0.25 } * settings.edge {
            if debug {
                eprintln!("  not filled: {} loops, polygon {} points, a hole (the surface is {off:.3} from the fill)", members.len(), ring.len());
            }
            return None;
        }
        let thin = triangles
            .iter()
            .filter(|t| {
                (0..3).any(|k| {
                    let (a, b, c) = (positions[t[k] as usize], positions[t[(k + 1) % 3] as usize], positions[t[(k + 2) % 3] as usize]);
                    let (u, v) = (sub(b, a), sub(c, a));
                    (dot(u, v) / (length(u) * length(v)).max(1e-30)).clamp(-1.0, 1.0).acos().to_degrees() < 20.0
                })
            })
            .count() as f64
            / triangles.len().max(1) as f64;
        Some((triangles, thin))
    };
    for members in gap_list {
        let whole = try_fill(&positions, &members);
        if members.len() <= 2 || whole.as_ref().is_some_and(|w| w.1 < 0.25) {
            match whole {
                Some((triangles, _)) if !triangles.is_empty() => {
                    report.filled += 1;
                    filler.extend(triangles);
                }
                _ => report.skipped += 1,
            }
            continue;
        }
        // Many loops taken together fill badly: take the pairs of loops that face each other most, and the rest alone.
        let mut pairs: Vec<((usize, usize), usize)> = facing.iter().filter(|((a, b), _)| members.contains(a) && members.contains(b)).map(|(k, n)| (*k, *n)).collect();
        pairs.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
        let mut used: Vec<usize> = Vec::new();
        let mut parts: Vec<Vec<usize>> = Vec::new();
        for ((a, b), _) in pairs {
            if !used.contains(&a) && !used.contains(&b) {
                used.extend([a, b]);
                parts.push(vec![a, b]);
            }
        }
        parts.extend(members.iter().filter(|m| !used.contains(m)).map(|m| vec![*m]));
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            eprintln!("  group of {} loops split into parts of sizes {:?} (points {:?})", members.len(), parts.iter().map(|p| p.len()).collect::<Vec<_>>(), parts.iter().map(|p| p.iter().map(|&k| loops[k].len()).collect::<Vec<_>>()).collect::<Vec<_>>());
        }
        let mut any = false;
        for part in &parts {
            if part.len() == 2
                && let Some(faces) = strip_between(&mut positions, &loops[part[0]], &loops[part[1]], &total, step, settings.edge)
            {
                strip_faces.extend(faces);
                report.strips += 1;
                any = true;
            } else if let Some((triangles, _)) = try_fill(&positions, part) {
                any |= !triangles.is_empty();
                filler.extend(triangles);
            }
        }
        if any {
            report.filled += 1;
        } else {
            report.skipped += 1;
        }
    }
    report.filler_triangles = filler.len();
    let debug = std::env::var_os("GEODE_QUAD_DEBUG").is_some();
    if debug {
        eprintln!("  after the triangulation: {} of {} filler triangles face in", count_inward(field, &positions, &filler, step), filler.len());
    }
    // Refine the filler to the quad size, onto the surface, and relax the new corners along it.
    let normal_at = |p: V3| {
        let g = gradient(&total, p, step);
        let l = length(g).max(1e-30);
        [(g[0] / l) as f32, (g[1] / l) as f32, (g[2] / l) as f32]
    };
    let old = positions.len();
    let mut mesh = crate::surface::RawMesh { positions: positions.iter().map(|p| p.map(|v| v as f32)).collect(), normals: positions.iter().map(|p| normal_at(*p)).collect(), triangles: filler };
    // About as many triangles as the gaps' area holds at the quad size, with room to spare: more is a runaway.
    let filler_area: f64 = mesh
        .triangles
        .iter()
        .map(|t| {
            let (a, b, c) = (positions[t[0] as usize], positions[t[1] as usize], positions[t[2] as usize]);
            0.5 * length(cross(sub(b, a), sub(c, a)))
        })
        .sum();
    let refine_limit = ((filler_area / (0.3 * settings.edge * settings.edge)) as usize * 3).max(2000);
    // Split the long edges one pass at a time, moving each new corner onto the surface before the next pass measures.
    for _ in 0..12 {
        let before = mesh.positions.len();
        let Some(next) = crate::subdivide::split_long_edges(&mesh, (1.5 * settings.edge) as f32) else { break };
        if next.triangles.len() > refine_limit {
            break;
        }
        mesh = next;
        for i in before..mesh.positions.len() {
            let on_surface = project(&total, mesh.positions[i].map(|v| v as f64), step);
            mesh.positions[i] = on_surface.map(|v| v as f32);
            positions.push(on_surface);
        }
    }
    if debug {
        eprintln!("  after the refining: {} of {}", count_inward(field, &positions, &mesh.triangles, step), mesh.triangles.len());
    }
    if debug {
        let mut rows: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
        for t in &mesh.triangles {
            let c = t.map(|i| positions[i as usize]);
            let normal = cross(sub(c[1], c[0]), sub(c[2], c[0]));
            let centre = [0, 1, 2].map(|a| (c[0][a] + c[1][a] + c[2][a]) / 3.0);
            if dot(normal, gradient(&|p| field.assembly_distance(p), centre, step)) < 0.0 {
                *rows.entry((centre[1] * 5.0).round() as i64).or_default() += 1;
            }
        }
        eprintln!("  inward triangles by height (x5): {rows:?}");
    }
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); positions.len()];
    for t in &mesh.triangles {
        for k in 0..3 {
            around[t[k] as usize].extend([t[(k + 1) % 3], t[(k + 2) % 3]]);
        }
    }
    for _ in 0..10 {
        let moved: Vec<(usize, V3)> = (old..positions.len())
            .filter(|&i| !around[i].is_empty())
            .map(|i| {
                let n = around[i].len() as f64;
                let mean = [0, 1, 2].map(|a| around[i].iter().map(|&j| positions[j as usize][a]).sum::<f64>() / n);
                (i, project(&total, mean, step))
            })
            .collect();
        for (i, p) in moved {
            positions[i] = p;
        }
    }
    if debug {
        eprintln!("  after the relaxing: {} of {}", count_inward(field, &positions, &mesh.triangles, step), mesh.triangles.len());
    }
    mesh.positions = positions.iter().map(|p| p.map(|v| v as f32)).collect();
    mesh.normals = vec![[0.0, 0.0, 1.0]; positions.len()];
    let paired = crate::polymesh::PolyMesh::from_triangles(&mesh);
    let mut faces: Vec<Vec<u32>> = patches.faces.clone();
    let outward_at = |c: &[V3]| gradient(&total, [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64), step);
    // A strip that crosses an opening (a ring strip round the neck where the handle leaves it) has faces that float in the air:
    // they are not part of the surface and are left out.
    let strip_off: f64 = std::env::var("GEODE_STRIP_OFF").ok().and_then(|v| v.parse().ok()).unwrap_or(if auto() { 0.5 } else { 1e9 });
    // (Only a long face: the faces of a strip across a wide flare are short and sag off the surface by more than an edge at
    // a small edge length, while the ones that cross an opening are several edges long.)
    strip_faces.retain(|f| {
        let c: Vec<V3> = f.iter().map(|&i| positions[i as usize]).collect();
        let m = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
        let longest = (0..c.len()).map(|k| length(sub(c[(k + 1) % c.len()], c[k]))).fold(0.0, f64::max);
        longest <= 3.0 * settings.edge || total(m).is_some_and(|d| d.abs() <= strip_off * settings.edge)
    });
    for mut face in strip_faces {
        let c: Vec<V3> = face.iter().map(|&i| positions[i as usize]).collect();
        if dot(newell(&c), outward_at(&c)) < 0.0 {
            face.reverse();
        }
        faces.push(face);
    }
    let before_filler = faces.len();
    faces.extend(paired.faces);
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        let off = |f: &Vec<u32>| {
            let c: Vec<V3> = f.iter().map(|&i| positions[i as usize]).collect();
            let m = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
            total(m).map_or(0.0, f64::abs) / settings.edge
        };
        let strips_hidden = faces[patches.faces.len()..before_filler].iter().filter(|f| off(f) > 0.34).count();
        let fill_hidden = faces[before_filler..].iter().filter(|f| off(f) > 0.34).count();
        eprintln!("  strips: {} faces, {strips_hidden} hidden; fill: {} faces, {fill_hidden} hidden", before_filler - patches.faces.len(), faces.len() - before_filler);
    }
    report.turned = if std::env::var_os("GEODE_ORIENT_EACH").is_some() {
        // Each face faces where the surface does; no propagation through a mesh that is not one manifold.
        let mut turned = 0;
        for face in faces.iter_mut() {
            let c: Vec<V3> = face.iter().map(|&i| positions[i as usize]).collect();
            let middle = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
            if dot(newell(&c), gradient(&total, middle, step)) < 0.0 {
                face.reverse();
                turned += 1;
            }
        }
        turned
    } else {
        orient_consistently(&positions, &mut faces, &|p| gradient(&total, p, step))
    };
    unfold(&mut positions, &faces, &total, step, 30);
    report.collapsed = collapse_thin(&mut positions, &mut faces, &total, step);
    Hull { positions, faces, report }
}

/// Makes the faces agree about which side is outside: neighbours across an edge run along it in opposite directions, and
/// each connected piece faces the way most of its faces face by the surface's gradient. Returns how many faces it turned.
pub(crate) fn orient_consistently(positions: &[V3], faces: &mut [Vec<u32>], outward: &dyn Fn(V3) -> V3) -> usize {
    // The faces on each edge, over edges with exactly two faces (the rest do not pass orientation on).
    let mut on_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (n, face) in faces.iter().enumerate() {
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            on_edge.entry((a.min(b), a.max(b))).or_default().push(n);
        }
    }
    let runs = |face: &Vec<u32>, a: u32, b: u32| (0..face.len()).any(|k| face[k] == a && face[(k + 1) % face.len()] == b);
    let mut seen = vec![false; faces.len()];
    let mut turned = 0;
    for first in 0..faces.len() {
        if seen[first] {
            continue;
        }
        let mut piece = vec![first];
        seen[first] = true;
        let mut at = 0;
        while at < piece.len() {
            let current = piece[at];
            at += 1;
            for k in 0..faces[current].len() {
                let (a, b) = (faces[current][k], faces[current][(k + 1) % faces[current].len()]);
                let Some(users) = on_edge.get(&(a.min(b), a.max(b))) else { continue };
                if users.len() != 2 {
                    continue;
                }
                let other = if users[0] == current { users[1] } else { users[0] };
                if seen[other] {
                    continue;
                }
                seen[other] = true;
                // Both run a to b: the neighbour has to be turned round.
                if runs(&faces[other], a, b) {
                    faces[other].reverse();
                    turned += 1;
                }
                piece.push(other);
            }
        }
        let inward = piece
            .iter()
            .filter(|&&n| {
                let c: Vec<V3> = faces[n].iter().map(|&i| positions[i as usize]).collect();
                let centre = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
                dot(newell(&c), outward(centre)) < 0.0
            })
            .count();
        if inward * 2 > piece.len() {
            for &n in &piece {
                faces[n].reverse();
            }
            turned += piece.len();
        }
    }
    turned
}

/// Smooths the corners of faces that fold (face into the shape) or are thin, along the surface: each moves to the mean of
/// the corners it shares a face with and is projected back onto the surface.
fn unfold(positions: &mut [V3], faces: &[Vec<u32>], total: &dyn Fn(V3) -> Option<f64>, step: f64, passes: usize) {
    let mut around: Vec<Vec<u32>> = vec![Vec::new(); positions.len()];
    for face in faces {
        for k in 0..face.len() {
            around[face[k] as usize].extend([face[(k + 1) % face.len()], face[(k + face.len() - 1) % face.len()]]);
        }
    }
    for _ in 0..passes {
        let mut bad = vec![false; positions.len()];
        for face in faces {
            let c: Vec<V3> = face.iter().map(|&i| positions[i as usize]).collect();
            let centre = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
            let outward = gradient(total, centre, step);
            let normal = newell(&c);
            let folded = dot(normal, outward) < 0.0;
            let thin = c.len() == 3 && {
                let least = (0..3)
                    .map(|k| {
                        let (u, v) = (sub(c[(k + 1) % 3], c[k]), sub(c[(k + 2) % 3], c[k]));
                        (dot(u, v) / (length(u) * length(v)).max(1e-30)).clamp(-1.0, 1.0).acos().to_degrees()
                    })
                    .fold(180.0, f64::min);
                least < 15.0
            };
            if folded || thin {
                for &i in face {
                    bad[i as usize] = true;
                }
            }
        }
        if !bad.iter().any(|b| *b) {
            break;
        }
        let moved: Vec<(usize, V3)> = (0..positions.len())
            .filter(|&i| bad[i] && !around[i].is_empty())
            .map(|i| {
                let n = around[i].len() as f64;
                let mean = [0, 1, 2].map(|a| around[i].iter().map(|&j| positions[j as usize][a]).sum::<f64>() / n);
                (i, project(total, mean, step))
            })
            .collect();
        for (i, p) in moved {
            positions[i] = p;
        }
    }
}

/// The smallest corner of a triangle, in degrees.
fn least_angle(c: &[V3]) -> f64 {
    (0..3)
        .map(|k| {
            let (u, v) = (sub(c[(k + 1) % 3], c[k]), sub(c[(k + 2) % 3], c[k]));
            (dot(u, v) / (length(u) * length(v)).max(1e-30)).clamp(-1.0, 1.0).acos().to_degrees()
        })
        .fold(180.0, f64::min)
}

/// Removes thin triangles (a corner under 15 degrees) by collapsing their shortest edge: the two corners become one at
/// the middle, projected onto the surface; the triangle goes and a quad beside it becomes a triangle. A collapse that
/// would leave an edge with more than two faces, open a border, or turn a face inward is not done.
fn collapse_thin(positions: &mut [V3], faces: &mut Vec<Vec<u32>>, total: &dyn Fn(V3) -> Option<f64>, step: f64) -> usize {
    let mut done = 0;
    let mut refused: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    for _ in 0..4000 {
        let mut edge_faces: HashMap<(u32, u32), usize> = HashMap::new();
        for face in faces.iter() {
            for k in 0..face.len() {
                let (a, b) = (face[k], face[(k + 1) % face.len()]);
                *edge_faces.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        // The thin triangle with an edge that has not been refused yet.
        let mut candidate: Option<(u32, u32)> = None;
        for face in faces.iter().filter(|f| f.len() == 3) {
            let c = face.iter().map(|&i| positions[i as usize]).collect::<Vec<_>>();
            if least_angle(&c) >= 15.0 {
                continue;
            }
            let mut edges: Vec<(f64, u32, u32)> = (0..3).map(|k| (length(sub(c[k], c[(k + 1) % 3])), face[k], face[(k + 1) % 3])).collect();
            edges.sort_by(|x, y| x.0.total_cmp(&y.0));
            if let Some(&(_, a, b)) = edges.iter().find(|(_, a, b)| !refused.contains(&((*a).min(*b), (*a).max(*b))) && edge_faces.get(&((*a).min(*b), (*a).max(*b))) == Some(&2)) {
                candidate = Some((a, b));
                break;
            }
        }
        let Some((a, b)) = candidate else { break };
        let key = (a.min(b), a.max(b));
        let middle = project(total, [0, 1, 2].map(|i| 0.5 * (positions[a as usize][i] + positions[b as usize][i])), step);
        // The faces after the collapse: b becomes a.
        let mut after: Vec<Vec<u32>> = Vec::new();
        for face in faces.iter() {
            let mut f: Vec<u32> = face.iter().map(|&v| if v == b { a } else { v }).collect();
            f.dedup();
            if f.len() > 1 && f[0] == f[f.len() - 1] {
                f.pop();
            }
            if f.len() >= 3 {
                after.push(f);
            }
        }
        let mut counts: HashMap<(u32, u32), usize> = HashMap::new();
        for face in &after {
            for k in 0..face.len() {
                let (x, y) = (face[k], face[(k + 1) % face.len()]);
                *counts.entry((x.min(y), x.max(y))).or_default() += 1;
            }
        }
        let before_border = edge_faces.values().filter(|n| **n == 1).count();
        let keeps = counts.values().all(|n| *n <= 2) && counts.values().filter(|n| **n == 1).count() <= before_border;
        let saved = positions[a as usize];
        positions[a as usize] = middle;
        let sound = keeps
            && after.iter().filter(|f| f.contains(&a)).all(|f| {
                let c: Vec<V3> = f.iter().map(|&i| positions[i as usize]).collect();
                let centre = [0, 1, 2].map(|i| c.iter().map(|p| p[i]).sum::<f64>() / c.len() as f64);
                dot(newell(&c), gradient(total, centre, step)) > 0.0 && (c.len() != 3 || least_angle(&c) > 10.0)
            });
        if sound {
            *faces = after;
            done += 1;
        } else {
            positions[a as usize] = saved;
            refused.insert(key);
        }
    }
    done
}

/// How closed and how true a hull is.
#[derive(Debug, Default)]
pub struct HullMeasure {
    pub quads: usize,
    pub triangles: usize,
    pub area: f64,
    pub border_edges: usize,
    pub overused_edges: usize,
    /// Edges two faces both run the same way along: the faces disagree about which side is outside.
    pub inconsistent_edges: usize,
    /// Faces whose normal points into the shape.
    pub flipped: usize,
    /// Triangles with a corner under 15 degrees, and faces whose middle is more than a third of an edge off the surface
    /// (hidden inside the shape or floating off it).
    pub thin: usize,
    pub hidden: usize,
    /// The distance of a face's middle from the surface, in quad edge lengths: the bend a flat face cuts off.
    pub worst_sag: f64,
    pub mean_sag: f64,
}

pub fn measure_hull(field: &LayerField, hull: &Hull, edge: f64) -> HullMeasure {
    let mut m = HullMeasure::default();
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
    let mut directed: HashMap<(u32, u32), u32> = HashMap::new();
    let mut sag_sum = 0.0;
    let mut inward_bins: std::collections::BTreeMap<(i64, i64, usize), usize> = std::collections::BTreeMap::new();
    for face in &hull.faces {
        match face.len() {
            4 => m.quads += 1,
            3 => m.triangles += 1,
            _ => {}
        }
        let c: Vec<V3> = face.iter().map(|&i| hull.positions[i as usize]).collect();
        let mut normal = [0.0; 3];
        for k in 1..c.len() - 1 {
            let n = cross(sub(c[k], c[0]), sub(c[k + 1], c[0]));
            for a in 0..3 {
                normal[a] += n[a];
            }
        }
        m.area += 0.5 * length(normal);
        let centre = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / c.len() as f64);
        let sag = field.assembly_distance(centre).unwrap_or(0.0).abs() / edge;
        if sag > 0.34 {
            m.hidden += 1;
        }
        if c.len() == 3 {
            let least = (0..3).map(|k| {
                let (u, v) = (sub(c[(k + 1) % 3], c[k]), sub(c[(k + 2) % 3], c[k]));
                (dot(u, v) / (length(u) * length(v)).max(1e-30)).clamp(-1.0, 1.0).acos().to_degrees()
            }).fold(180.0, f64::min);
            if least < 15.0 {
                m.thin += 1;
            }
        }
        m.worst_sag = m.worst_sag.max(sag);
        sag_sum += sag;
        let outward = gradient(&|p| field.assembly_distance(p), centre, edge * 1e-3);
        if dot(normal, outward) < 0.0 {
            m.flipped += 1;
            if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
                let radius = (centre[0] * centre[0] + centre[2] * centre[2]).sqrt();
                *inward_bins.entry(((centre[1] * 10.0).round() as i64, (radius * 5.0).round() as i64, face.len())).or_default() += 1;
            }
        }
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            *directed.entry((a, b)).or_default() += 1;
        }
    }
    m.inconsistent_edges = directed.values().filter(|n| **n > 1).count();
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        eprintln!("  inward faces by (height x10, radius x5, corners): {inward_bins:?}");
    }
    m.mean_sag = sag_sum / hull.faces.len().max(1) as f64;
    m.border_edges = edges.values().filter(|n| **n == 1).count();
    m.overused_edges = edges.values().filter(|n| **n > 2).count();
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        let mut bins: std::collections::BTreeMap<(i64, i64), usize> = std::collections::BTreeMap::new();
        for ((p, q), _) in edges.iter().filter(|(_, n)| **n == 1) {
            let (a, b) = (hull.positions[*p as usize], hull.positions[*q as usize]);
            let (y, r) = (0.5 * (a[1] + b[1]), (0.25 * (a[0] + b[0]).powi(2) + 0.25 * (a[2] + b[2]).powi(2)).sqrt());
            *bins.entry(((y * 10.0).round() as i64, (r * 10.0).round() as i64)).or_default() += 1;
        }
        eprintln!("  open edges by (height x10, radius x10): {bins:?}");
    }
    if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
        for ((p, q), n) in edges.iter().filter(|(_, n)| **n > 2) {
            let (a, b) = (hull.positions[*p as usize], hull.positions[*q as usize]);
            eprintln!("  edge used {n} times at y {:.3}, radius {:.3}, ids {p} {q}", 0.5 * (a[1] + b[1]), (0.25 * (a[0] + b[0]).powi(2) + 0.25 * (a[2] + b[2]).powi(2)).sqrt());
        }
        for ((p, q), n) in directed.iter().filter(|(_, n)| **n > 1).take(6) {
            let (a, b) = (hull.positions[*p as usize], hull.positions[*q as usize]);
            eprintln!("  edge run the same way {n} times at y {:.3}, radius {:.3}", 0.5 * (a[1] + b[1]), (0.25 * (a[0] + b[0]).powi(2) + 0.25 * (a[2] + b[2]).powi(2)).sqrt());
        }
    }
    m
}

/// What the patches cover and how well they sit on the surface.
#[derive(Debug, Default)]
pub struct Measure {
    pub quads: usize,
    pub area: f64,
    /// The largest and the mean distance of a corner from the surface.
    pub worst_off: f64,
    pub mean_off: f64,
    /// Edges used by one face only (the border of the patches, where a gap begins) and by more than two.
    pub border_edges: usize,
    pub overused_edges: usize,
    /// Worst and mean quad shape: the biggest deviation of a corner from a right angle, in degrees.
    pub worst_corner: f64,
    pub mean_corner: f64,
}

pub fn measure(field: &LayerField, patches: &Patches) -> Measure {
    let mut m = Measure { quads: patches.faces.len(), ..Default::default() };
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
    let (mut corner_sum, mut corners) = (0.0, 0usize);
    for face in &patches.faces {
        let c: Vec<V3> = face.iter().map(|&i| patches.positions[i as usize]).collect();
        m.area += 0.5 * length(newell(&c));
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            if face.len() == 4 {
                let (u, v) = (sub(c[(k + 1) % 4], c[k]), sub(c[(k + 3) % 4], c[k]));
                let angle = (dot(u, v) / (length(u) * length(v)).max(1e-30)).clamp(-1.0, 1.0).acos().to_degrees();
                let off = (angle - 90.0).abs();
                m.worst_corner = m.worst_corner.max(off);
                corner_sum += off;
                corners += 1;
            }
        }
    }
    m.mean_corner = corner_sum / corners.max(1) as f64;
    m.border_edges = edges.values().filter(|n| **n == 1).count();
    m.overused_edges = edges.values().filter(|n| **n > 2).count();
    for p in &patches.positions {
        let off = field.assembly_distance(*p).unwrap_or(0.0).abs();
        m.worst_off = m.worst_off.max(off);
        m.mean_off += off / patches.positions.len().max(1) as f64;
    }
    m
}

/// The patches as a polygon mesh, for looking at.
pub fn to_poly(patches: &Patches) -> crate::polymesh::PolyMesh {
    let positions: Vec<[f32; 3]> = patches.positions.iter().map(|p| p.map(|v| v as f32)).collect();
    crate::polymesh::PolyMesh { normals: vec![[0.0, 1.0, 0.0]; positions.len()], positions, faces: patches.faces.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdf_file::SdfFile;

    fn shape(brush: &str, mode: &str, position: [f64; 3], scale: [f64; 3], blend: f64) -> String {
        format!(
            r#"{{"name": "", "hidden": false, "type": "shape", "position": {position:?}, "rotation": [0,0,0], "scale": {scale:?}, "color": [1,1,1], "mode": "{mode}", "brush": "{brush}", "round": 0.0, "blend": {blend}}}"#
        )
    }

    fn file(shapes: &[String]) -> SdfFile {
        let text = format!(
            r#"{{"version": [0,6,1], "environment": {{}}, "assemblies": [{{"resolution": 5, "shapes": [{}]}}], "layers": []}}"#,
            shapes.join(",")
        );
        SdfFile::from_json(&text).unwrap()
    }

    fn run(shapes: &[String], settings: QuadSettings) -> (Patches, Measure) {
        let field = LayerField::for_assembly(&file(shapes), 0).unwrap();
        let primitives = field.primitives();
        let patches = patches(&field, &primitives, settings);
        let measure = measure(&field, &patches);
        (patches, measure)
    }

    #[test]
    fn a_box_is_six_closed_grids_of_quads() {
        let (patches, m) = run(&[shape("cube", "add", [0.0; 3], [2.0, 1.0, 1.0], 0.0)], QuadSettings { edge: 0.25, tolerance: 0.05 });
        // 2 x 1 x 1 at 0.25: faces of 8x4, 8x4, 4x4 twice each.
        assert_eq!(m.quads, 2 * (8 * 4 + 8 * 4 + 4 * 4));
        assert_eq!(m.border_edges, 0, "{m:?}");
        assert_eq!(m.overused_edges, 0);
        assert!(m.worst_off < 1e-6, "{m:?}");
        // Euler: V - E + F = 2 on a closed sphere-like surface.
        let edges = (4 * m.quads) / 2;
        assert_eq!(patches.positions.len() as i64 - edges as i64 + m.quads as i64, 2);
    }

    #[test]
    fn a_sphere_and_a_cylinder_are_closed() {
        let (_, m) = run(&[shape("sphere", "add", [0.0; 3], [2.0; 3], 0.0)], QuadSettings { edge: 0.2, tolerance: 0.05 });
        assert_eq!(m.border_edges, 0, "{m:?}");
        assert!((m.area - 4.0 * std::f64::consts::PI).abs() / (4.0 * std::f64::consts::PI) < 0.03, "{m:?}");
        let (_, m) = run(&[shape("cylinder", "add", [0.0; 3], [2.0, 2.0, 2.0], 0.0)], QuadSettings { edge: 0.2, tolerance: 0.05 });
        assert_eq!(m.border_edges, 0, "{m:?}");
        let expected = 2.0 * std::f64::consts::PI * 1.0 * 2.0 + 2.0 * std::f64::consts::PI;
        assert!((m.area - expected).abs() / expected < 0.03, "{m:?} against {expected}");
    }

    #[test]
    fn a_file_is_meshed_into_triangles_that_pair_back_into_quads() {
        let text = format!(
            r#"{{"version": [0,6,1], "environment": {{}}, "assemblies": [{{"resolution": 5, "shapes": [{}]}}], "layers": [{{"name": "L", "assembly": 0, "hidden": false, "position": [1,0,0], "rotation": [0,0,0], "scale": [1,1,1]}}]}}"#,
            [shape("sphere", "add", [0.0; 3], [2.0; 3], 0.0), shape("cube", "add", [1.2, 0.0, 0.0], [1.0; 3], 0.0)].join(",")
        );
        let file = SdfFile::from_json(&text).unwrap();
        let mesh = mesh_file(&file, 0.12, "", &|p| p, &mut |_| {}, &|_| {}).unwrap();
        assert!(mesh.triangles.len() > 1000, "{}", mesh.triangles.len());
        // The layer sits one unit to the right: the sphere's far side is at x = 1 - 1 and 1 + 1 (radius 1), the cube reaches 1 + 1.7.
        let (lo, hi) = mesh.positions.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[0]), b.max(p[0])));
        assert!(lo < 0.05 && hi > 2.6, "{lo} {hi}");
        let paired = crate::polymesh::PolyMesh::from_triangles(&mesh);
        assert!(paired.quad_count() * 2 * 10 > mesh.triangles.len() * 7, "{} quads of {} triangles", paired.quad_count(), mesh.triangles.len());
        assert!(mesh_file(&file, 0.12, "no such layer", &|p| p, &mut |_| {}, &|_| {}).is_err());
    }

    #[test]
    fn a_box_with_a_hole_keeps_the_wall_of_the_hole_and_loses_what_was_cut_away() {
        let shapes = [shape("cube", "add", [0.0; 3], [2.0; 3], 0.0), shape("cylinder", "sub", [0.0; 3], [0.8, 4.0, 0.8], 0.0)];
        let (_, m) = run(&shapes, QuadSettings { edge: 0.1, tolerance: 0.05 });
        assert!(m.worst_off < 1e-6, "{m:?}");
        // The box without the two discs, plus the hole's wall (4 long, 0.4 radius), less the strip along each rim.
        let expected = 24.0 - 2.0 * std::f64::consts::PI * 0.16 + 2.0 * std::f64::consts::PI * 0.4 * 2.0;
        assert!(m.area > 0.97 * expected && m.area < expected, "{m:?} against {expected}");
        // The patches border the hole's rim, where each side stops one quad early.
        assert!(m.border_edges > 0);
    }

    /// `GEODE_SDF=file.sdf cargo test quad_spike_a_file -- --ignored --nocapture`, with `GEODE_QUAD_EDGE` and
    /// `GEODE_QUAD_TOL` to change the settings and `GEODE_QUAD_OUT` to write the quads as OBJ.
    #[test]
    #[ignore = "reads a file named by GEODE_SDF"]
    fn quad_spike_a_file() {
        let Ok(path) = std::env::var("GEODE_SDF") else { return };
        let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
        let number = |name: &str, default: f64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
        let settings = QuadSettings { edge: number("GEODE_QUAD_EDGE", 0.15), tolerance: number("GEODE_QUAD_TOL", 0.05) };
        let field = LayerField::for_assembly(&file, number("GEODE_ASSEMBLY", 0.0) as usize).unwrap();
        let primitives = field.primitives();
        let usable = primitives.iter().filter(|p| !p.complicated && matches!(p.mode, Mode::Add | Mode::Sub | Mode::Intersect)).count();
        let patches = patches(&field, &primitives, settings);
        let m = measure(&field, &patches);
        let hull = close_gaps(&field, &primitives, &patches, settings);
        let h = measure_hull(&field, &hull, settings.edge);
        let reference = crate::sdf_mesh::raw_mesh_from_file(&file, 220).map(|mesh| mesh.surface_area() as f64).unwrap_or(f64::NAN);
        eprintln!("{path}: {} primitives, {usable} covered", primitives.len());
        if let Ok(spec) = std::env::var("GEODE_PROBE") {
            let v: Vec<f64> = spec.split(',').filter_map(|x| x.parse().ok()).collect();
            let line: Vec<String> = (0..=30).map(|k| { let x = v[2] + (v[3] - v[2]) * k as f64 / 30.0; format!("{x:.2}:{:.3}", field.assembly_distance([x, v[0], v[1]]).unwrap_or(f64::NAN)) }).collect();
            eprintln!("  probe y {} z {}: {}", v[0], v[1], line.join(" "));
        }
        eprintln!("  {} quads, area {:.3} of the surface's {:.3} ({:.0}%)", m.quads, m.area, reference, 100.0 * m.area / reference);
        eprintln!("  corners off the surface: worst {:.2e}, mean {:.2e}", m.worst_off, m.mean_off);
        eprintln!("  border edges {}, edges used 3+ times {}", m.border_edges, m.overused_edges);
        eprintln!("  quad corners off 90 degrees: worst {:.1}, mean {:.1}", m.worst_corner, m.mean_corner);
        let only_patches = Hull { positions: hull.positions.clone(), faces: hull.faces[..patches.faces.len().min(hull.faces.len())].to_vec(), report: Default::default() };
        eprintln!("  of the patches' own quads, turned in: {}", measure_hull(&field, &only_patches, settings.edge).flipped);
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            for p in [[0.0, -1.675, 0.0], [0.28, -1.675, 0.0], [0.5, -1.675, 0.0], [0.6, -1.675, 0.0], [0.7, -1.6, 0.0], [0.7, -1.5, 0.0]] {
                eprintln!("  total at {p:?}: {:?}; shape 0 alone: {:?}", field.assembly_distance(p), field.node_distance(&primitives[0].path, p));
            }
            eprintln!("  shape 0: {:?}", primitives[0]);
        }
        if std::env::var_os("GEODE_QUAD_DEBUG").is_some() {
            let mut directed: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
            for (n, f) in patches.faces.iter().enumerate() {
                for k in 0..f.len() {
                    directed.entry((f[k], f[(k + 1) % f.len()])).or_default().push(n);
                }
            }
            let twice: Vec<_> = directed.iter().filter(|(_, v)| v.len() > 1).collect();
            eprintln!("  patch edges run the same way twice: {}", twice.len());
            for ((a, b), v) in twice.iter().take(4) {
                let (pa, pb) = (patches.positions[*a as usize], patches.positions[*b as usize]);
                eprintln!("    at y {:.3}, radius {:.3}; faces {:?} of shapes {:?}", 0.5 * (pa[1] + pb[1]), (0.25 * (pa[0] + pb[0]).powi(2) + 0.25 * (pa[2] + pb[2]).powi(2)).sqrt(), v, v.iter().map(|n| patches.owner[*n]).collect::<Vec<_>>());
            }
        }
        let tri = patches.faces.iter().filter(|f| f.len() == 3).count();
        let mut by_owner: std::collections::BTreeMap<u32, (usize, usize)> = std::collections::BTreeMap::new();
        for (f, o) in patches.faces.iter().zip(&patches.owner) {
            let e = by_owner.entry(*o).or_default();
            if f.len() == 3 { e.0 += 1 } else { e.1 += 1 }
        }
        eprintln!("  patch triangles {tri}; (triangles, quads) per shape {by_owner:?}");
        eprintln!("  fill: {:?}", hull.report);
        eprintln!("  hull: {} quads, {} triangles, area {:.3} ({:.0}%); border edges {}, edges used 3+ times {}, faces turned in {}, edges run the same way twice {}; thin triangles {}, hidden or floating faces {}", h.quads, h.triangles, h.area, 100.0 * h.area / reference, h.border_edges, h.overused_edges, h.flipped, h.inconsistent_edges, h.thin, h.hidden);
        let mut sizes: std::collections::BTreeMap<usize, usize> = Default::default();
        for f in &hull.faces {
            *sizes.entry(f.len()).or_default() += 1;
        }
        eprintln!("  faces by corner count: {sizes:?}");
        eprintln!("  face middles off the surface, in edge lengths: worst {:.3}, mean {:.4}", h.worst_sag, h.mean_sag);
        if let Ok(out) = std::env::var("GEODE_QUAD_REF") {
            crate::sdf_mesh::raw_mesh_from_file(&file, 260).unwrap().write_obj(std::path::Path::new(&out)).unwrap();
        }
        if let Ok(out) = std::env::var("GEODE_QUAD_PATCHES") {
            to_poly(&patches).write_obj(std::path::Path::new(&out)).unwrap();
        }
        if let Ok(out) = std::env::var("GEODE_QUAD_OUT") {
            let mut poly = to_poly(&patches);
            poly.positions = hull.positions.iter().map(|p| p.map(|v| v as f32)).collect();
            poly.normals = vec![[0.0, 1.0, 0.0]; poly.positions.len()];
            poly.faces = hull.faces.clone();
            poly.write_obj(std::path::Path::new(&out)).unwrap();
        }
    }
}
