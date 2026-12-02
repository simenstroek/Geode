//! A spike of quad meshing for an SDF Modeler assembly: every box, cylinder and ellipsoid is covered with an even grid of
//! quads, each grid vertex is moved onto the shape's own surface, and a quad is kept when its four corners lie on the
//! combined surface (so not inside another shape, and not in a subtracted hole). The kept corners are then moved onto the
//! combined surface. What is left unmeshed is the band along every join, about as wide as the blend there.

#![allow(dead_code)] // a spike: only its tests use it so far

use crate::sdf_model::{LayerField, Mode, Primitive, PrimitiveKind, V3};
use std::collections::HashMap;

/// The quads of every primitive's grid in one pool of vertices.
pub struct Patches {
    pub positions: Vec<V3>,
    /// Four corners each, in the order they were generated (not yet turned outward).
    pub quads: Vec<[u32; 4]>,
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
fn gradient(distance: &dyn Fn(V3) -> Option<f64>, p: V3, step: f64) -> V3 {
    let mut g = [0.0; 3];
    for a in 0..3 {
        let (mut hi, mut lo) = (p, p);
        hi[a] += step;
        lo[a] -= step;
        g[a] = (distance(hi).unwrap_or(0.0) - distance(lo).unwrap_or(0.0)) / (2.0 * step);
    }
    g
}

/// Moves `p` onto the surface where `distance` is zero, along the gradient.
fn project(distance: &dyn Fn(V3) -> Option<f64>, p: V3, step: f64) -> V3 {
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

/// A grid of `nu` x `nv` cells over `at(u, v)`, u and v in 0 to 1: its points and its quads (indices into the points).
fn grid(nu: usize, nv: usize, at: &dyn Fn(f64, f64) -> V3, points: &mut Vec<V3>, quads: &mut Vec<[u32; 4]>) {
    let base = points.len() as u32;
    for j in 0..=nv {
        for i in 0..=nu {
            points.push(at(i as f64 / nu as f64, j as f64 / nv as f64));
        }
    }
    let index = |i: usize, j: usize| base + (j * (nu + 1) + i) as u32;
    for j in 0..nv {
        for i in 0..nu {
            quads.push([index(i, j), index(i + 1, j), index(i + 1, j + 1), index(i, j + 1)]);
        }
    }
}

fn cells(length: f64, edge: f64) -> usize {
    ((length / edge).round() as usize).max(1)
}

/// The even grids that cover the primitive's plain surface, in the primitive's own frame.
fn local_grids(kind: PrimitiveKind, half: V3, edge: f64) -> (Vec<V3>, Vec<[u32; 4]>) {
    let (mut points, mut quads) = (Vec::new(), Vec::new());
    match kind {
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
        PrimitiveKind::Sphere => {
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
        PrimitiveKind::Cylinder => {
            let radius = half[0].max(half[2]);
            let n = cells(std::f64::consts::TAU * radius / 4.0, edge);
            // The cap is a square grid mapped onto the disc; its boundary is also the side's rings.
            let disc = |u: f64, v: f64, y: f64| [half[0] * u * (1.0 - v * v / 2.0).sqrt(), y, half[2] * v * (1.0 - u * u / 2.0).sqrt()];
            for y in [-half[1], half[1]] {
                grid(n, n, &|a, b| disc(2.0 * a - 1.0, 2.0 * b - 1.0, y), &mut points, &mut quads);
            }
            // The boundary of the square in loop order: bottom edge, right edge, top edge, left edge.
            let mut boundary: Vec<(f64, f64)> = Vec::new();
            for i in 0..n {
                boundary.push((i as f64 / n as f64, 0.0));
            }
            for j in 0..n {
                boundary.push((1.0, j as f64 / n as f64));
            }
            for i in 0..n {
                boundary.push((1.0 - i as f64 / n as f64, 1.0));
            }
            for j in 0..n {
                boundary.push((0.0, 1.0 - j as f64 / n as f64));
            }
            let rows = cells(2.0 * half[1], edge);
            let base = points.len() as u32;
            for row in 0..=rows {
                let y = -half[1] + 2.0 * half[1] * row as f64 / rows as f64;
                for (a, b) in &boundary {
                    points.push(disc(2.0 * a - 1.0, 2.0 * b - 1.0, y));
                }
            }
            let around = boundary.len();
            for row in 0..rows {
                for k in 0..around {
                    let at = |r: usize, k: usize| base + (r * around + k % around) as u32;
                    quads.push([at(row, k), at(row, k + 1), at(row + 1, k + 1), at(row + 1, k)]);
                }
            }
        }
    }
    (points, quads)
}

/// Covers the shapes of `field` with quads of about `settings.edge`, and keeps those that lie on the whole's surface.
pub fn patches(field: &LayerField, shapes: &[Primitive], settings: QuadSettings) -> Patches {
    let total = |p: V3| field.assembly_distance(p);
    let tolerance = settings.tolerance * settings.edge;
    let step = settings.edge * 1e-3;
    let mut pool = Patches { positions: Vec::new(), quads: Vec::new(), owner: Vec::new() };
    let mut weld: HashMap<[i64; 3], u32> = HashMap::new();
    let quantum = settings.edge * 1e-4;
    // The centres of the quads kept so far, to drop a quad another shape already covers with the same surface.
    let mut centres: HashMap<[i64; 3], Vec<(V3, V3)>> = HashMap::new();
    let cell = settings.edge * 0.5;
    for (index, shape) in shapes.iter().enumerate() {
        if shape.complicated || !matches!(shape.mode, Mode::Add | Mode::Sub | Mode::Intersect) {
            continue;
        }
        let own = |p: V3| field.node_distance(&shape.path, p);
        let (local, quads) = local_grids(shape.kind, shape.half, settings.edge);
        let on_shape: Vec<V3> = local.iter().map(|p| project(&own, to_world(shape, *p), step)).collect();
        let on_total: Vec<bool> = on_shape.iter().map(|p| total(*p).is_some_and(|d| d.abs() <= tolerance)).collect();
        for quad in quads {
            if !quad.iter().all(|&c| on_total[c as usize]) {
                continue;
            }
            let corners = quad.map(|c| on_shape[c as usize]);
            let centre = [0, 1, 2].map(|a| corners.iter().map(|p| p[a]).sum::<f64>() / 4.0);
            let normal = cross(sub(corners[2], corners[0]), sub(corners[3], corners[1]));
            let unit = {
                let l = length(normal).max(1e-30);
                normal.map(|v| v / l)
            };
            let key = centre.map(|v| (v / cell).floor() as i64);
            let neighbours = (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| [x, y, z])));
            let covered = neighbours.into_iter().any(|o| {
                centres.get(&[key[0] + o[0], key[1] + o[1], key[2] + o[2]]).is_some_and(|list| list.iter().any(|(c, n)| length(sub(*c, centre)) < 0.3 * settings.edge && dot(*n, unit).abs() > 0.9))
            });
            if covered {
                continue;
            }
            centres.entry(key).or_default().push((centre, unit));
            let ids = corners.map(|p| {
                let key = p.map(|v| (v / quantum).round() as i64);
                *weld.entry(key).or_insert_with(|| {
                    pool.positions.push(p);
                    (pool.positions.len() - 1) as u32
                })
            });
            pool.quads.push(ids);
            pool.owner.push(index as u32);
        }
    }
    // The kept corners onto the combined surface, then each quad turned to face out of the shape.
    let total_distance = |p: V3| field.assembly_distance(p);
    for p in &mut pool.positions {
        *p = project(&total_distance, *p, step);
    }
    for quad in &mut pool.quads {
        let c = quad.map(|i| pool.positions[i as usize]);
        let normal = cross(sub(c[2], c[0]), sub(c[3], c[1]));
        let centre = [0, 1, 2].map(|a| c.iter().map(|p| p[a]).sum::<f64>() / 4.0);
        let outward = gradient(&total_distance, centre, step);
        if dot(normal, outward) < 0.0 {
            *quad = [quad[0], quad[3], quad[2], quad[1]];
        }
    }
    pool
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
    /// The filler's triangles before refining.
    pub filler_triangles: usize,
}

/// Directed edges the patches use only in one direction, chained into loops. Each loop runs with its quads on the left,
/// so the unmeshed surface is on the right.
fn border_loops(quads: &[[u32; 4]]) -> Vec<Vec<u32>> {
    let mut directed: HashMap<(u32, u32), bool> = HashMap::new();
    for quad in quads {
        for k in 0..4 {
            directed.insert((quad[k], quad[(k + 1) % 4]), true);
        }
    }
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(a, b) in directed.keys() {
        if !directed.contains_key(&(b, a)) {
            next.entry(a).or_default().push(b);
        }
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

fn root(group: &mut [usize], mut i: usize) -> usize {
    while group[i] != i {
        group[i] = group[group[i]];
        i = group[i];
    }
    i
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

/// Fills the gaps the patches leave: each gap's border becomes one polygon, is triangulated, refined to the quad size,
/// moved onto the surface and relaxed, and its triangles are paired into quads where they form good ones.
pub fn close_gaps(field: &LayerField, shapes: &[Primitive], patches: &Patches, settings: QuadSettings) -> Hull {
    let total = |p: V3| field.assembly_distance(p);
    let step = settings.edge * 1e-3;
    let mut positions = patches.positions.clone();
    let mut report = FillReport::default();
    let loops: Vec<Vec<u32>> = border_loops(&patches.quads)
        .into_iter()
        .map(|mut l| {
            l.reverse();
            l
        })
        .collect();
    report.loops = loops.len();
    // Loops that come close to each other are the two sides of one gap.
    let reach = 2.0 * settings.edge + 3.0 * shapes.iter().map(|s| s.blend).fold(0.0, f64::max);
    let mut group: Vec<usize> = (0..loops.len()).collect();
    for a in 0..loops.len() {
        for b in a + 1..loops.len() {
            let near = loops[a].iter().any(|&p| loops[b].iter().any(|&q| length(sub(positions[p as usize], positions[q as usize])) < reach));
            if near {
                let (ra, rb) = (root(&mut group, a), root(&mut group, b));
                group[ra] = rb;
            }
        }
    }
    let mut gaps: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..loops.len() {
        let r = root(&mut group, i);
        gaps.entry(r).or_default().push(i);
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
    for mut members in gap_list {
        members.sort_by_key(|&m| std::cmp::Reverse(loops[m].len()));
        let mut ring = loops[members[0]].clone();
        for &m in &members[1..] {
            ring = bridge(&positions, &ring, &loops[m]);
        }
        if ring.len() > 900 {
            report.skipped += 1;
            continue;
        }
        report.filled += 1;
        filler.extend(triangulate(&positions, &outward, &ring));
    }
    report.filler_triangles = filler.len();
    let debug = std::env::var_os("NOISER_QUAD_DEBUG").is_some();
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
    // Split the long edges one pass at a time, moving each new corner onto the surface before the next pass measures.
    for _ in 0..12 {
        let before = mesh.positions.len();
        let Some(next) = crate::subdivide::split_long_edges(&mesh, (1.5 * settings.edge) as f32) else { break };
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
    let mut faces: Vec<Vec<u32>> = patches.quads.iter().map(|q| q.to_vec()).collect();
    faces.extend(paired.faces);
    Hull { positions, faces, report }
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
    /// The distance of a face's middle from the surface, in quad edge lengths: the bend a flat face cuts off.
    pub worst_sag: f64,
    pub mean_sag: f64,
}

pub fn measure_hull(field: &LayerField, hull: &Hull, edge: f64) -> HullMeasure {
    let mut m = HullMeasure::default();
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
    let mut directed: HashMap<(u32, u32), u32> = HashMap::new();
    let mut sag_sum = 0.0;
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
        m.worst_sag = m.worst_sag.max(sag);
        sag_sum += sag;
        let outward = gradient(&|p| field.assembly_distance(p), centre, edge * 1e-3);
        if dot(normal, outward) < 0.0 {
            m.flipped += 1;
        }
        for k in 0..face.len() {
            let (a, b) = (face[k], face[(k + 1) % face.len()]);
            *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            *directed.entry((a, b)).or_default() += 1;
        }
    }
    m.inconsistent_edges = directed.values().filter(|n| **n > 1).count();
    m.mean_sag = sag_sum / hull.faces.len().max(1) as f64;
    m.border_edges = edges.values().filter(|n| **n == 1).count();
    m.overused_edges = edges.values().filter(|n| **n > 2).count();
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
    /// Edges used by one quad only (the border of the patches, where a gap begins) and by more than two.
    pub border_edges: usize,
    pub overused_edges: usize,
    /// Worst and mean quad shape: the biggest deviation of a corner from a right angle, in degrees.
    pub worst_corner: f64,
    pub mean_corner: f64,
}

pub fn measure(field: &LayerField, patches: &Patches) -> Measure {
    let mut m = Measure { quads: patches.quads.len(), ..Default::default() };
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
    let mut corner_sum = 0.0;
    for quad in &patches.quads {
        let c = quad.map(|i| patches.positions[i as usize]);
        m.area += 0.5 * length(cross(sub(c[2], c[0]), sub(c[3], c[1])));
        for k in 0..4 {
            let (a, b) = (quad[k], quad[(k + 1) % 4]);
            *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            let (u, v) = (sub(c[(k + 1) % 4], c[k]), sub(c[(k + 3) % 4], c[k]));
            let angle = (dot(u, v) / (length(u) * length(v)).max(1e-30)).clamp(-1.0, 1.0).acos().to_degrees();
            let off = (angle - 90.0).abs();
            m.worst_corner = m.worst_corner.max(off);
            corner_sum += off;
        }
    }
    m.mean_corner = corner_sum / (4 * patches.quads.len().max(1)) as f64;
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
    let mut normals = vec![[0.0f32; 3]; positions.len()];
    for quad in &patches.quads {
        let c = quad.map(|i| positions[i as usize]);
        let n = {
            let (a, b) = ([c[2][0] - c[0][0], c[2][1] - c[0][1], c[2][2] - c[0][2]], [c[3][0] - c[1][0], c[3][1] - c[1][1], c[3][2] - c[1][2]]);
            [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
        };
        for &i in quad {
            for k in 0..3 {
                normals[i as usize][k] += n[k];
            }
        }
    }
    for n in &mut normals {
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-20);
        *n = [n[0] / l, n[1] / l, n[2] / l];
    }
    crate::polymesh::PolyMesh { positions, normals, faces: patches.quads.iter().map(|q| q.to_vec()).collect() }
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

    /// `NOISER_SDF=file.sdf cargo test quad_spike_a_file -- --ignored --nocapture`, with `NOISER_QUAD_EDGE` and
    /// `NOISER_QUAD_TOL` to change the settings and `NOISER_QUAD_OUT` to write the quads as OBJ.
    #[test]
    #[ignore = "reads a file named by NOISER_SDF"]
    fn quad_spike_a_file() {
        let Ok(path) = std::env::var("NOISER_SDF") else { return };
        let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
        let number = |name: &str, default: f64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
        let settings = QuadSettings { edge: number("NOISER_QUAD_EDGE", 0.15), tolerance: number("NOISER_QUAD_TOL", 0.05) };
        let field = LayerField::for_assembly(&file, 0).unwrap();
        let primitives = field.primitives();
        let usable = primitives.iter().filter(|p| !p.complicated && matches!(p.mode, Mode::Add | Mode::Sub | Mode::Intersect)).count();
        let patches = patches(&field, &primitives, settings);
        let m = measure(&field, &patches);
        let hull = close_gaps(&field, &primitives, &patches, settings);
        let h = measure_hull(&field, &hull, settings.edge);
        let reference = crate::sdf_mesh::raw_mesh_from_file(&file, 220).map(|mesh| mesh.surface_area() as f64).unwrap_or(f64::NAN);
        eprintln!("{path}: {} primitives, {usable} covered", primitives.len());
        eprintln!("  {} quads, area {:.3} of the surface's {:.3} ({:.0}%)", m.quads, m.area, reference, 100.0 * m.area / reference);
        eprintln!("  corners off the surface: worst {:.2e}, mean {:.2e}", m.worst_off, m.mean_off);
        eprintln!("  border edges {}, edges used 3+ times {}", m.border_edges, m.overused_edges);
        eprintln!("  quad corners off 90 degrees: worst {:.1}, mean {:.1}", m.worst_corner, m.mean_corner);
        let only_patches = Hull { positions: hull.positions.clone(), faces: hull.faces[..patches.quads.len()].to_vec(), report: Default::default() };
        eprintln!("  of the patches' own quads, turned in: {}", measure_hull(&field, &only_patches, settings.edge).flipped);
        eprintln!("  fill: {:?}", hull.report);
        eprintln!("  hull: {} quads, {} triangles, area {:.3} ({:.0}%); border edges {}, edges used 3+ times {}, faces turned in {}, edges run the same way twice {}", h.quads, h.triangles, h.area, 100.0 * h.area / reference, h.border_edges, h.overused_edges, h.flipped, h.inconsistent_edges);
        eprintln!("  face middles off the surface, in edge lengths: worst {:.3}, mean {:.4}", h.worst_sag, h.mean_sag);
        if let Ok(out) = std::env::var("NOISER_QUAD_OUT") {
            let mut poly = to_poly(&patches);
            poly.positions = hull.positions.iter().map(|p| p.map(|v| v as f32)).collect();
            poly.normals = vec![[0.0, 1.0, 0.0]; poly.positions.len()];
            poly.faces = hull.faces.clone();
            poly.write_obj(std::path::Path::new(&out)).unwrap();
        }
    }
}
