//! Field-aligned quad meshing: a Rust port of the core of Instant Meshes (hierarchy, 4-way orientation and position
//! fields, extraction), applied to a dense surface-nets mesh of an SDF file.
//!
//! Instant Field-Aligned Meshes, Wenzel Jakob, Daniele Panozzo, Marco Tarini and Olga Sorkine-Hornung, ACM TOG 2015.
//! Copyright (c) 2015 Wenzel Jakob, Daniele Panozzo, Marco Tarini, and Olga Sorkine-Hornung. All rights reserved.
//! BSD-style license: see THIRD-PARTY.md.

use crate::sdf_file::SdfFile;
use crate::sdf_quads::{gradient, orient_consistently, project_safe, stop};
use crate::surface::{RawMesh, surface_nets};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

mod crease;
mod guide;
mod fill;
mod bank;
pub(crate) mod patches;
mod cuts;

thread_local! {
    static PATCH: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// The patch being filled or relaxed on this thread: where a point's projection to the surface looks first (`to_patch` in
/// patches.rs). A thread that works for another sets it again first.
pub(crate) fn patch_now() -> usize {
    PATCH.with(|p| p.get())
}

pub(crate) fn set_patch(patch: usize) {
    PATCH.with(|p| p.set(patch));
}
mod simple;
pub use patches::{shape_layout_file_mirrored, shape_patches_file_mirrored, RELAX_ROUNDS, TILE_FILL};
use guide::Guides;

type V3 = [f64; 3];

/// GEODE_OFF=despeckle,dissolve,...: shape patch layout stages turned off, to measure what each one earns.
fn stage_off(name: &str) -> bool {
    static OFF: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    OFF.get_or_init(|| std::env::var("GEODE_OFF").map(|s| s.split(',').map(|x| x.trim().to_string()).collect()).unwrap_or_default()).iter().any(|s| s == name)
}

/// A number from the environment, for measuring a rule at other values (the default when unset).
fn knob(name: &str, default: f64) -> f64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Constraint weight of a guide of full strength: on a shape's own surface, and on an intersection curve.
const SURFACE_WEIGHT: f64 = 0.02;
const CURVE_WEIGHT: f64 = 0.2;

/// A constraint at a point: a direction and its weight (0 to 1).
type Constraint<'a> = dyn Fn(V3) -> Option<(V3, f64)> + Sync + 'a;

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: V3) -> V3 {
    let l = len(a);
    if l > 1e-300 { mul(a, 1.0 / l) } else { a }
}
/// `v` without its part along the unit vector `n`.
fn tangent(v: V3, n: V3) -> V3 {
    sub(v, mul(n, dot(n, v)))
}

/// splitmix64: the seeded random numbers (same input, same mesh).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// In 0..1.
    fn float(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

// ---- hierarchy ---------------------------------------------------------------------------------------------------

const MAX_DEPTH: usize = 25;
const ITERATIONS: usize = 6;

/// One level of the multiresolution graph, with its fields.
#[derive(Default)]
pub struct Level {
    pub v: Vec<V3>,
    pub n: Vec<V3>,
    area: Vec<f64>,
    /// Neighbours and link weights.
    adj: Vec<Vec<(u32, f64)>>,
    /// Vertex sets without a link inside: each set is solved in parallel.
    phases: Vec<Vec<u32>>,
    /// The one or two vertices of the finer level that make each vertex (empty on level 0).
    children: Vec<(u32, Option<u32>)>,
    /// Orientation: one of the four tangent directions of the cross at each vertex.
    pub q: Vec<V3>,
    /// Position: the point of the vertex's own lattice nearest to it.
    pub o: Vec<V3>,
    /// Orientation constraint direction and its weight (0 = free, 1 = fixed).
    pub cq: Vec<V3>,
    pub cqw: Vec<f64>,
    /// Lattice spacing per vertex, as factors of the edge: a direction, the factor along it and the factor across it.
    /// Empty: square everywhere.
    pub stretch: Vec<(V3, f64, f64)>,
}

impl Level {
    /// The lattice spacing of vertex `i` along `q` (one of its cross's directions) and across it.
    fn spacing(&self, i: usize, q: V3, scale: f64) -> [f64; 2] {
        match self.stretch.get(i) {
            Some(&(d, along, across)) if dot(q, d) * dot(q, d) >= 0.5 * dot(q, q) => [scale * along, scale * across],
            Some(&(_, along, across)) => [scale * across, scale * along],
            None => [scale; 2],
        }
    }
}

fn colour(adj: &[Vec<(u32, f64)>], rng: &mut Rng) -> Vec<Vec<u32>> {
    let size = adj.len();
    let mut order: Vec<u32> = (0..size as u32).collect();
    for i in (1..size).rev() {
        order.swap(i, (rng.next() % (i as u64 + 1)) as usize);
    }
    let mut colours = vec![usize::MAX; size];
    let mut phases: Vec<Vec<u32>> = Vec::new();
    let mut taken = Vec::new();
    for &i in &order {
        taken.clear();
        taken.resize(phases.len() + 1, false);
        for &(j, _) in &adj[i as usize] {
            if let Some(slot) = taken.get_mut(colours[j as usize]) {
                *slot = true;
            }
        }
        let c = taken.iter().position(|t| !t).unwrap();
        if c == phases.len() {
            phases.push(Vec::new());
        }
        colours[i as usize] = c;
        phases[c].push(i);
    }
    for phase in &mut phases {
        phase.sort_unstable();
    }
    phases
}

/// Pairs neighbours (most alike normals, most unequal areas first) into the next coarser level; `None` when nothing pairs.
fn downsample(fine: &Level) -> Option<Level> {
    let mut entries: Vec<(f64, u32, u32)> = Vec::new();
    for (i, links) in fine.adj.iter().enumerate() {
        for &(k, _) in links {
            let (a, b) = (fine.area[i].max(1e-300), fine.area[k as usize].max(1e-300));
            entries.push((dot(fine.n[i], fine.n[k as usize]) * (a / b).max(b / a), i as u32, k));
        }
    }
    entries.par_sort_by(|x, y| y.0.total_cmp(&x.0).then((x.1, x.2).cmp(&(y.1, y.2))));
    let mut lower = vec![u32::MAX; fine.v.len()];
    let mut coarse = Level::default();
    for (_, i, j) in entries {
        if i != j && lower[i as usize] == u32::MAX && lower[j as usize] == u32::MAX {
            lower[i as usize] = coarse.children.len() as u32;
            lower[j as usize] = coarse.children.len() as u32;
            coarse.children.push((i, Some(j)));
        }
    }
    if coarse.children.is_empty() {
        return None;
    }
    for (i, slot) in lower.iter_mut().enumerate() {
        if *slot == u32::MAX {
            *slot = coarse.children.len() as u32;
            coarse.children.push((i as u32, None));
        }
    }
    for &(i, j) in &coarse.children {
        let i = i as usize;
        let (mut v, mut n, mut area) = (fine.v[i], fine.n[i], fine.area[i]);
        if let Some(j) = j.map(|j| j as usize) {
            let (a, b) = (fine.area[i], fine.area[j]);
            v = if a + b > 1e-300 { mul(add(mul(fine.v[i], a), mul(fine.v[j], b)), 1.0 / (a + b)) } else { mul(add(v, fine.v[j]), 0.5) };
            n = unit(add(mul(fine.n[i], a), mul(fine.n[j], b)));
            if len(n) < 0.5 {
                n = fine.n[i];
            }
            area = a + b;
        }
        coarse.v.push(v);
        coarse.n.push(n);
        coarse.area.push(area);
    }
    coarse.adj = coarse
        .children
        .par_iter()
        .enumerate()
        .map(|(me, &(i, j))| {
            let mut links: Vec<(u32, f64)> = [Some(i), j].into_iter().flatten().flat_map(|c| fine.adj[c as usize].iter().map(|&(k, w)| (lower[k as usize], w))).filter(|&(k, _)| k != me as u32).collect();
            links.sort_by_key(|l| l.0);
            links.dedup_by(|later, kept| {
                let same = later.0 == kept.0;
                if same {
                    kept.1 += later.1;
                }
                same
            });
            links
        })
        .collect();
    Some(coarse)
}

pub struct Hierarchy {
    /// Finest first.
    pub levels: Vec<Level>,
}

impl Hierarchy {
    /// From the vertices, unit normals and triangles of a dense mesh. Constraints start empty (all weights 0).
    pub fn new(v: Vec<V3>, n: Vec<V3>, triangles: &[[u32; 3]]) -> Hierarchy {
        let mut area = vec![0.0; v.len()];
        let mut adj: Vec<Vec<(u32, f64)>> = vec![Vec::new(); v.len()];
        for t in triangles {
            let [a, b, c] = t.map(|i| v[i as usize]);
            let third = len(cross(sub(b, a), sub(c, a))) / 6.0;
            for k in 0..3 {
                let (i, j) = (t[k], t[(k + 1) % 3]);
                area[i as usize] += third;
                if i != j {
                    adj[i as usize].push((j, 1.0));
                    adj[j as usize].push((i, 1.0));
                }
            }
        }
        for links in &mut adj {
            links.sort_by_key(|l| l.0);
            links.dedup_by_key(|l| l.0);
        }
        let mut rng = Rng(1);
        let phases = colour(&adj, &mut rng);
        let mut levels = vec![Level { v, n, area, adj, phases, ..Default::default() }];
        while levels.len() <= MAX_DEPTH && levels.last().unwrap().v.len() > 1 && !stop() {
            let Some(mut next) = downsample(levels.last().unwrap()) else { break };
            next.phases = colour(&next.adj, &mut rng);
            levels.push(next);
        }
        for level in &mut levels {
            level.cq = vec![[0.0; 3]; level.v.len()];
            level.cqw = vec![0.0; level.v.len()];
            level.q = level
                .n
                .iter()
                .map(|&n| {
                    let helper = if n[0].abs() < 0.6 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                    let s = unit(cross(n, helper));
                    let angle = rng.float() * std::f64::consts::TAU;
                    add(mul(s, angle.cos()), mul(cross(n, s), angle.sin()))
                })
                .collect();
        }
        Hierarchy { levels }
    }

    /// Carries the constraints of level 0 (`cq`, `cqw`) to the coarser levels. The weight of a pair is the mean of its two,
    /// so a fade stays a fade (the original clamps their sum to 1).
    pub fn propagate_constraints(&mut self) {
        for l in 1..self.levels.len() {
            let (fine, coarse) = self.levels.split_at_mut(l);
            let (fine, coarse) = (&fine[l - 1], &mut coarse[0]);
            for (i, &(a, b)) in coarse.children.iter().enumerate() {
                let (a, b) = (a as usize, b.map(|b| b as usize));
                let (wa, wb) = (fine.cqw[a], b.map_or(0.0, |b| fine.cqw[b]));
                let direction = match b {
                    Some(b) if wa > 0.0 && wb > 0.0 => {
                        let (x, y) = compat_orientation(fine.cq[a], fine.n[a], fine.cq[b], fine.n[b]);
                        add(mul(x, wa), mul(y, wb))
                    }
                    Some(b) if wb > 0.0 => fine.cq[b],
                    _ => fine.cq[a],
                };
                let weight = if b.is_some() { 0.5 * (wa + wb) } else { wa };
                let direction = unit(tangent(direction, coarse.n[i]));
                coarse.cq[i] = direction;
                coarse.cqw[i] = if len(direction) > 0.5 { weight.min(1.0) } else { 0.0 };
            }
        }
    }

    /// The orientation field, coarsest level first.
    pub fn solve_orientation(&mut self, tick: &dyn Fn(f64)) {
        let (all, mut done) = (self.levels.iter().map(|l| l.v.len()).sum::<usize>() as f64, 0);
        for l in (0..self.levels.len()).rev() {
            let level = &mut self.levels[l];
            for _ in 0..ITERATIONS {
                if stop() {
                    return;
                }
                for phase in 0..level.phases.len() {
                    let new: Vec<V3> = level.phases[phase].par_iter().map(|&i| smooth_orientation(level, i as usize)).collect();
                    for (&i, q) in level.phases[phase].iter().zip(new) {
                        level.q[i as usize] = q;
                    }
                }
            }
            done += level.v.len();
            tick(done as f64 / all);
            if l > 0 {
                let (fine, coarse) = self.levels.split_at_mut(l);
                let (fine, coarse) = (&mut fine[l - 1], &coarse[0]);
                for (i, &(a, b)) in coarse.children.iter().enumerate() {
                    for c in [Some(a), b].into_iter().flatten() {
                        fine.q[c as usize] = unit(tangent(coarse.q[i], fine.n[c as usize]));
                    }
                }
            }
        }
    }

    /// The position field for a lattice of spacing `scale`, coarsest level first. Needs the orientation field.
    pub fn solve_position(&mut self, scale: f64, tick: &dyn Fn(f64)) {
        let (all, mut done) = (self.levels.iter().map(|l| l.v.len()).sum::<usize>() as f64, 0);
        // The orientation field of the coarse levels is the finer one averaged, so that both agree.
        for l in 1..self.levels.len() {
            let (fine, coarse) = self.levels.split_at_mut(l);
            let (fine, coarse) = (&fine[l - 1], &mut coarse[0]);
            for (i, &(a, b)) in coarse.children.iter().enumerate() {
                let a = a as usize;
                let mut q = fine.q[a];
                if let Some(b) = b.map(|b| b as usize) {
                    let (x, y) = compat_orientation(q, fine.n[a], fine.q[b], fine.n[b]);
                    q = add(x, y);
                }
                let q = unit(tangent(q, coarse.n[i]));
                if len(q) > 0.5 {
                    coarse.q[i] = q;
                }
            }
        }
        let mut rng = Rng(2);
        let top = self.levels.last_mut().unwrap();
        top.o = (0..top.v.len())
            .map(|i| {
                let t = cross(top.n[i], top.q[i]);
                add(top.v[i], add(mul(top.q[i], (rng.float() * 2.0 - 1.0) * scale), mul(t, (rng.float() * 2.0 - 1.0) * scale)))
            })
            .collect();
        for l in (0..self.levels.len()).rev() {
            let level = &mut self.levels[l];
            for _ in 0..ITERATIONS {
                if stop() {
                    break;
                }
                for phase in 0..level.phases.len() {
                    let new: Vec<V3> = level.phases[phase].par_iter().map(|&i| smooth_position(level, i as usize, scale)).collect();
                    for (&i, o) in level.phases[phase].iter().zip(new) {
                        level.o[i as usize] = o;
                    }
                }
            }
            done += level.v.len();
            tick(done as f64 / all);
            if l > 0 {
                let (fine, coarse) = self.levels.split_at_mut(l);
                let (fine, coarse) = (&mut fine[l - 1], &coarse[0]);
                fine.o = fine.v.clone();
                for (i, &(a, b)) in coarse.children.iter().enumerate() {
                    for c in [Some(a), b].into_iter().flatten().map(|c| c as usize) {
                        fine.o[c] = sub(coarse.o[i], mul(fine.n[c], dot(fine.n[c], sub(coarse.o[i], fine.v[c]))));
                    }
                }
            }
        }
    }
}

// ---- fields ------------------------------------------------------------------------------------------------------

/// Which quarter turns of two crosses agree best (extrinsic): `a` turns of `q0` and `b` turns of `q1`.
fn compat_orientation_index(q0: V3, n0: V3, q1: V3, n1: V3) -> (u8, u8) {
    let a = [q0, cross(n0, q0)];
    let b = [q1, cross(n1, q1)];
    let (mut best, mut x, mut y) = (f64::NEG_INFINITY, 0, 0);
    for i in 0..2 {
        for j in 0..2 {
            let score = dot(a[i], b[j]).abs();
            if score > best {
                (best, x, y) = (score, i, j);
            }
        }
    }
    (x as u8, if dot(a[x], b[y]) < 0.0 { y as u8 + 2 } else { y as u8 })
}

/// The directions of the two crosses that agree best.
fn compat_orientation(q0: V3, n0: V3, q1: V3, n1: V3) -> (V3, V3) {
    let (x, y) = compat_orientation_index(q0, n0, q1, n1);
    let turn = |q: V3, n: V3, k: u8| mul(if k & 1 == 1 { cross(n, q) } else { q }, if k < 2 { 1.0 } else { -1.0 });
    (turn(q0, n0, x), turn(q1, n1, y))
}

fn smooth_orientation(level: &Level, i: usize) -> V3 {
    let n = level.n[i];
    let mut sum = level.q[i];
    let mut total = 0.0;
    for &(j, w) in &level.adj[i] {
        let j = j as usize;
        let (a, b) = compat_orientation(sum, n, level.q[j], level.n[j]);
        sum = unit(tangent(add(mul(a, total), mul(b, w)), n));
        total += w;
    }
    let cw = level.cqw[i];
    if cw > 0.0 {
        let (a, b) = compat_orientation(sum, n, level.cq[i], n);
        sum = unit(tangent(add(mul(a, 1.0 - cw), mul(b, cw)), n));
    }
    if (total > 0.0 || cw > 0.0) && len(sum) > 0.5 { sum } else { level.q[i] }
}

/// The point closest to both vertices that lies on both tangent planes.
fn middle_point(p0: V3, n0: V3, p1: V3, n1: V3) -> V3 {
    let (n0p0, n0p1, n1p0, n1p1, n0n1) = (dot(n0, p0), dot(n0, p1), dot(n1, p0), dot(n1, p1), dot(n0, n1));
    let denom = 1.0 / (1.0 - n0n1 * n0n1 + 1e-4);
    let l0 = 2.0 * (n0p1 - n0p0 - n0n1 * (n1p0 - n1p1)) * denom;
    let l1 = 2.0 * (n1p0 - n1p1 - n0n1 * (n0p1 - n0p0)) * denom;
    sub(mul(add(p0, p1), 0.5), mul(add(mul(n0, l0), mul(n1, l1)), 0.25))
}

/// A vertex of a field: position, normal, orientation, lattice point, lattice spacing along the orientation and across.
type Site = (V3, V3, V3, V3, [f64; 2]);

/// The two lattice points, one of each lattice, nearest each other around the middle of the two vertices: their integer
/// coordinates, the points themselves and their squared distance.
fn compat_position(a: Site, b: Site) -> ([[i64; 2]; 2], [V3; 2], f64) {
    let middle = middle_point(a.0, a.1, b.0, b.1);
    let corners = |(_, n, q, o, [su, sv]): Site| {
        let t = cross(n, q);
        let d = sub(middle, o);
        let base = [(dot(q, d) / su).floor() as i64, (dot(t, d) / sv).floor() as i64];
        std::array::from_fn::<([i64; 2], V3), 4, _>(|k| {
            let c = [base[0] + (k & 1) as i64, base[1] + (k >> 1) as i64];
            (c, add(o, add(mul(q, c[0] as f64 * su), mul(t, c[1] as f64 * sv))))
        })
    };
    let (ca, cb) = (corners(a), corners(b));
    let mut best = (f64::INFINITY, 0, 0);
    for i in 0..4 {
        for j in 0..4 {
            let d = sub(ca[i].1, cb[j].1);
            if dot(d, d) < best.0 {
                best = (dot(d, d), i, j);
            }
        }
    }
    ([ca[best.1].0, cb[best.2].0], [ca[best.1].1, cb[best.2].1], best.0)
}

fn smooth_position(level: &Level, i: usize, scale: f64) -> V3 {
    let (v, n, q) = (level.v[i], level.n[i], level.q[i]);
    let mut sum = level.o[i];
    let mine = level.spacing(i, q, scale);
    let mut total = 0.0;
    for &(j, w) in &level.adj[i] {
        let j = j as usize;
        let (_, [a, b], _) = compat_position((v, n, q, sum, mine), (level.v[j], level.n[j], level.q[j], level.o[j], level.spacing(j, level.q[j], scale)));
        sum = mul(add(mul(a, total), mul(b, w)), 1.0 / (total + w));
        total += w;
        sum = sub(sum, mul(n, dot(n, sub(sum, v))));
    }
    if total == 0.0 {
        return level.o[i];
    }
    let t = cross(n, q);
    let d = sub(v, sum);
    add(sum, add(mul(q, (dot(q, d) / mine[0]).round() * mine[0]), mul(t, (dot(t, d) / mine[1]).round() * mine[1])))
}

// ---- extraction --------------------------------------------------------------------------------------------------

/// Polygons over their own vertices, corners counter-clockwise seen from outside once oriented.
#[derive(Default)]
pub struct Polygons {
    pub positions: Vec<V3>,
    pub faces: Vec<Vec<u32>>,
}

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        parent[i as usize] = parent[parent[i as usize] as usize];
        i = parent[i as usize];
    }
    i
}

fn link(adj: &mut [Vec<u32>], a: u32, b: u32) {
    if a != b && !adj[a as usize].contains(&b) {
        adj[a as usize].push(b);
        adj[b as usize].push(a);
    }
}

fn unlink(adj: &mut [Vec<u32>], a: u32, b: u32) {
    adj[a as usize].retain(|&x| x != b);
    adj[b as usize].retain(|&x| x != a);
}

/// The output graph of the fields: vertices that share a lattice point collapse into one, one lattice step is an edge.
fn extract_graph(level: &Level, scale: f64) -> (Vec<V3>, Vec<V3>, Vec<Vec<u32>>) {
    let site = |i: usize, q: V3| (level.v[i], level.n[i], q, level.o[i], level.spacing(i, q, scale));
    // Every link once: Some(error) to collapse, None for an edge of the output.
    let classified: Vec<(u32, u32, Option<f64>)> = (0..level.v.len())
        .into_par_iter()
        .flat_map_iter(|i| {
            level.adj[i].iter().filter(move |l| l.0 as usize > i).filter_map(move |&(j, _)| {
                let j = j as usize;
                let (qa, qb) = compat_orientation(level.q[i], level.n[i], level.q[j], level.n[j]);
                let ([a, b], _, error) = compat_position(site(i, qa), site(j, qb));
                let (du, dv) = ((a[0] - b[0]).abs(), (a[1] - b[1]).abs());
                // Longer links and diagonals are not edges of a quad lattice.
                if du > 1 || dv > 1 || (du == 1 && dv == 1) {
                    return None;
                }
                Some((i as u32, j as u32, (du + dv == 0).then_some(error)))
            })
        })
        .collect();
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); level.v.len()];
    let mut collapse = Vec::new();
    for (i, j, kind) in classified {
        match kind {
            Some(error) => collapse.push((error, i, j)),
            None => link(&mut adj, i, j),
        }
    }
    collapse.par_sort_by(|x, y| x.0.total_cmp(&y.0).then((x.1, x.2).cmp(&(y.1, y.2))));
    let mut parent: Vec<u32> = (0..level.v.len() as u32).collect();
    let mut collapses = vec![0u32; level.v.len()];
    let mut merged = Vec::new();
    for (n, (_, i, j)) in collapse.into_iter().enumerate() {
        if n % 4096 == 0 && stop() {
            break;
        }
        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
        if a == b || adj[a as usize].iter().any(|&x| find(&mut parent, x) == b) {
            continue;
        }
        merged.clear();
        for x in adj[a as usize].iter().chain(&adj[b as usize]) {
            merged.push(find(&mut parent, *x));
        }
        merged.sort_unstable();
        merged.dedup();
        let (root, other) = if adj[a as usize].len() >= adj[b as usize].len() { (a, b) } else { (b, a) };
        parent[other as usize] = root;
        collapses[root as usize] = collapses[a as usize] + collapses[b as usize] + 1;
        adj[other as usize] = Vec::new();
        adj[root as usize].clone_from(&merged);
    }
    // One output vertex per surviving cluster with an edge.
    let mut index = vec![u32::MAX; level.v.len()];
    let mut roots = Vec::new();
    for i in 0..level.v.len() {
        if !adj[i].is_empty() {
            index[i] = roots.len() as u32;
            roots.push(i);
        }
    }
    let count = roots.len();
    let mut out: Vec<Vec<u32>> = vec![Vec::new(); count];
    for (n, &i) in roots.iter().enumerate() {
        for k in 0..adj[i].len() {
            let j = find(&mut parent, adj[i][k]);
            if index[j as usize] != u32::MAX {
                link(&mut out, n as u32, index[j as usize]);
            }
        }
    }
    // Clusters that gathered hardly any dense vertices are noise.
    let average = roots.iter().map(|&i| collapses[i] as f64).sum::<f64>() / count.max(1) as f64;
    for (n, &i) in roots.iter().enumerate() {
        if collapses[i] as f64 <= average / 10.0 {
            for j in std::mem::take(&mut out[n]) {
                out[j as usize].retain(|&x| x != n as u32);
            }
        }
    }
    // Positions: the mean of the lattice points, those close to their own vertex counting most.
    let mut positions = vec![[0.0; 3]; count];
    let mut normals = vec![[0.0; 3]; count];
    let mut weights = vec![0.0; count];
    for i in 0..level.v.len() {
        let n = index[find(&mut parent, i as u32) as usize];
        if n == u32::MAX {
            continue;
        }
        let n = n as usize;
        let d = sub(level.o[i], level.v[i]);
        let w = (-9.0 * dot(d, d) / (scale * scale)).exp();
        positions[n] = add(positions[n], mul(level.o[i], w));
        normals[n] = add(normals[n], mul(level.n[i], w));
        weights[n] += w;
    }
    for n in 0..count {
        if weights[n] > 0.0 {
            positions[n] = mul(positions[n], 1.0 / weights[n]);
        } else {
            positions[n] = level.v[roots[n]];
            normals[n] = level.n[roots[n]];
        }
        normals[n] = unit(normals[n]);
    }
    clean_graph(&mut positions, &mut normals, &mut out, scale);
    (positions, normals, out)
}

/// Removes thin triangles (a vertex near the opposite edge) and the diagonals of quads.
fn clean_graph(p: &mut [V3], n: &mut [V3], adj: &mut [Vec<u32>], scale: f64) {
    let distance = |p: &[V3], a: u32, b: u32| len(sub(p[a as usize], p[b as usize]));
    // The height of `i` over `jk` when `jk` is the longest side.
    let height = |p: &[V3], i: u32, j: u32, k: u32| {
        let (a, b, c) = (distance(p, j, k), distance(p, i, j), distance(p, i, k));
        let s = 0.5 * (a + b + c);
        (a > b.max(c)).then(|| 2.0 * (s * (s - a) * (s - b) * (s - c)).max(0.0).sqrt() / a)
    };
    let threshold = 0.3 * scale;
    for _ in 0..20 {
        let mut changed = false;
        for _ in 0..20 {
            if stop() {
                return;
            }
            let mut candidates = Vec::new();
            for i in 0..adj.len() as u32 {
                for &j in &adj[i as usize] {
                    for &k in &adj[j as usize] {
                        if k != i && height(p, i, j, k).is_some_and(|h| h < threshold) {
                            candidates.push((height(p, i, j, k).unwrap(), i, j, k));
                        }
                    }
                }
            }
            candidates.sort_by(|x, y| x.0.total_cmp(&y.0).then((x.1, x.2, x.3).cmp(&(y.1, y.2, y.3))));
            let mut snapped = false;
            for (h, i, j, k) in candidates {
                if !adj[i as usize].contains(&j) || !adj[j as usize].contains(&k) || height(p, i, j, k) != Some(h) {
                    continue;
                }
                let (a, b) = (i as usize, j as usize);
                if distance(p, i, j) < threshold || distance(p, i, k) < threshold {
                    // Too close: merge the near one into `i`.
                    let gone = if distance(p, i, j) < threshold { j } else { k };
                    p[a] = mul(add(p[a], p[gone as usize]), 0.5);
                    n[a] = unit(add(n[a], n[gone as usize]));
                    for x in std::mem::take(&mut adj[gone as usize]) {
                        adj[x as usize].retain(|&y| y != gone);
                        link(adj, i, x);
                    }
                } else {
                    // `i` lies on the edge `jk`: it takes the edge's place.
                    let c = k as usize;
                    p[a] = mul(add(p[b], p[c]), 0.5);
                    n[a] = unit(add(n[b], n[c]));
                    unlink(adj, j, k);
                    link(adj, i, k);
                }
                snapped = true;
                changed = true;
            }
            if !snapped {
                break;
            }
        }
        // An edge with a triangle on each side is the diagonal of a quad; those closest to a square's diagonal go first.
        let common = |adj: &[Vec<u32>], i: u32, j: u32| adj[i as usize].iter().copied().filter(|&k| k != j && adj[j as usize].contains(&k)).collect::<Vec<u32>>();
        let mut candidates = Vec::new();
        for i in 0..adj.len() as u32 {
            for &j in &adj[i as usize] {
                let thirds = common(adj, i, j);
                if i < j && thirds.len() == 2 {
                    let sides: f64 = thirds.iter().map(|&k| distance(p, k, i) + distance(p, k, j)).sum();
                    let expected = sides / 4.0 * std::f64::consts::SQRT_2;
                    let diagonal = distance(p, i, j);
                    candidates.push(((diagonal - expected).abs() / diagonal.min(expected).max(1e-300), i, j));
                }
            }
        }
        candidates.sort_by(|x, y| x.0.total_cmp(&y.0).then((x.1, x.2).cmp(&(y.1, y.2))));
        for (_, i, j) in candidates {
            if common(adj, i, j).len() == 2 {
                unlink(adj, i, j);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Splits a closed walk that passes a vertex twice into simple loops; spikes (out and back) disappear.
fn simple_loops(walk: &[u32], out: &mut Vec<Vec<u32>>) {
    let mut stack: Vec<u32> = Vec::new();
    let mut at: HashMap<u32, usize> = HashMap::new();
    for &v in walk {
        if let Some(&k) = at.get(&v) {
            let tail: Vec<u32> = stack.drain(k + 1..).collect();
            for x in &tail {
                at.remove(x);
            }
            if tail.len() >= 2 {
                out.push(std::iter::once(v).chain(tail).collect());
            }
        } else {
            at.insert(v, stack.len());
            stack.push(v);
        }
    }
    if stack.len() >= 3 {
        out.push(stack);
    }
}

/// The faces of the graph: walks that always take the next edge around the vertex, quads first, any size last.
fn trace_faces(p: &[V3], n: &[V3], adj: &mut [Vec<u32>]) -> Vec<Vec<u32>> {
    // A vertex with one edge cannot be a corner of a face.
    let mut loose: Vec<u32> = (0..adj.len() as u32).filter(|&i| adj[i as usize].len() == 1).collect();
    while let Some(i) = loose.pop() {
        if let Some(&j) = adj[i as usize].first() {
            unlink(adj, i, j);
            if adj[j as usize].len() == 1 {
                loose.push(j);
            }
        }
    }
    // Neighbours clockwise around the normal.
    for (i, links) in adj.iter_mut().enumerate() {
        let helper = if n[i][0].abs() < 0.6 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let s = unit(cross(n[i], helper));
        let t = cross(n[i], s);
        let angle = |j: u32| {
            let d = sub(p[j as usize], p[i]);
            dot(t, d).atan2(dot(s, d))
        };
        links.sort_by(|&a, &b| angle(b).total_cmp(&angle(a)).then(a.cmp(&b)));
    }
    let mut used: Vec<Vec<bool>> = adj.iter().map(|l| vec![false; l.len()]).collect();
    let mut faces = Vec::new();
    // 0 stands for any size.
    for size in [4usize, 3, 5, 6, 7, 8, 0] {
        for start in 0..adj.len() {
            if start % 1024 == 0 && stop() {
                return faces;
            }
            for first in 0..adj[start].len() {
                let (mut at, mut k) = (start, first);
                let mut walk: Vec<(usize, usize)> = Vec::new();
                let closed = loop {
                    if used[at][k] || size > 0 && walk.len() >= size || walk.len() > 4 * adj.len() {
                        break false;
                    }
                    walk.push((at, k));
                    let next = adj[at][k] as usize;
                    let back = adj[next].iter().position(|&x| x as usize == at).unwrap();
                    (at, k) = (next, (back + 1) % adj[next].len());
                    // Closed when the walk is about to repeat its first edge (any size), or is back at its first corner.
                    if if size > 0 { at == start } else { (at, k) == (start, first) } {
                        break size == 0 || walk.len() == size;
                    }
                };
                if closed {
                    for &(i, k) in &walk {
                        used[i][k] = true;
                    }
                    simple_loops(&walk.iter().map(|w| w.0 as u32).collect::<Vec<_>>(), &mut faces);
                }
            }
        }
    }
    faces
}

/// Cuts a loop of more than four corners into quads (the squarest corner run first) and a last triangle or quad.
/// `edges` keeps a cut from doubling an edge that is already there.
fn cut_polygon(positions: &mut Vec<V3>, mut ring: Vec<u32>, edges: &mut HashSet<(u32, u32)>, faces: &mut Vec<Vec<u32>>) {
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    while ring.len() > 4 {
        let n = ring.len();
        let score = |i: usize| {
            (0..4)
                .map(|k| {
                    // The corners of the quad ring[i..i + 4].
                    let corner = |m: usize| positions[ring[(i + m % 4) % n] as usize];
                    let (a, b, c) = (corner(k), corner(k + 1), corner(k + 2));
                    (dot(unit(sub(a, b)), unit(sub(c, b))).clamp(-1.0, 1.0).acos() - std::f64::consts::FRAC_PI_2).abs()
                })
                .sum::<f64>()
        };
        let best = (0..n).filter(|&i| !edges.contains(&key(ring[i], ring[(i + 3) % n]))).map(|i| (score(i), i)).min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, i)) = best else {
            // Every cut doubles an edge: a fan around a new middle point.
            let middle = mul(ring.iter().fold([0.0; 3], |s, &v| add(s, positions[v as usize])), 1.0 / n as f64);
            let m = positions.len() as u32;
            positions.push(middle);
            for k in 0..n {
                faces.push(vec![ring[k], ring[(k + 1) % n], m]);
                edges.insert(key(ring[k], m));
            }
            return;
        };
        let quad: Vec<u32> = (0..4).map(|k| ring[(i + k) % n]).collect();
        edges.insert(key(quad[0], quad[3]));
        ring.retain(|v| *v != quad[1] && *v != quad[2]);
        faces.push(quad);
    }
    faces.push(ring);
}

/// The loops along the open edges, each running the way a face filling it would.
fn holes(faces: &[Vec<u32>]) -> Vec<Vec<u32>> {
    let mut count: HashMap<(u32, u32), i32> = HashMap::new();
    let mut order = Vec::new();
    for f in faces {
        for k in 0..f.len() {
            let (a, b) = (f[k], f[(k + 1) % f.len()]);
            let c = count.entry((a.min(b), a.max(b))).or_insert_with(|| {
                order.push((a.min(b), a.max(b)));
                0
            });
            *c += if a < b { 1 } else { -1 };
        }
    }
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut starts = Vec::new();
    for (lo, hi) in order {
        let c = count[&(lo, hi)];
        // A face ran lo to hi once too often: the hole runs hi to lo.
        for _ in 0..c.abs() {
            let (a, b) = if c > 0 { (hi, lo) } else { (lo, hi) };
            next.entry(a).or_default().push(b);
            starts.push(a);
        }
    }
    let mut loops = Vec::new();
    for start in starts {
        let mut walk = Vec::new();
        let mut at = start;
        while let Some(to) = next.get_mut(&at).and_then(|l| l.pop()) {
            walk.push(at);
            at = to;
            if at == start {
                break;
            }
        }
        if at == start && !walk.is_empty() {
            simple_loops(&walk, &mut loops);
        }
    }
    loops
}

/// Drops the vertices no face uses.
fn compact(mesh: &mut Polygons) {
    let mut index = vec![u32::MAX; mesh.positions.len()];
    let mut positions = Vec::new();
    for f in &mut mesh.faces {
        for v in f {
            if index[*v as usize] == u32::MAX {
                index[*v as usize] = positions.len() as u32;
                positions.push(mesh.positions[*v as usize]);
            }
            *v = index[*v as usize];
        }
    }
    mesh.positions = positions;
}

/// Removes pieces of fewer than five faces (flaps and specks).
fn drop_specks(mesh: &mut Polygons) {
    let mut parent: Vec<u32> = (0..mesh.positions.len() as u32).collect();
    for f in &mesh.faces {
        for &v in &f[1..] {
            let (a, b) = (find(&mut parent, f[0]), find(&mut parent, v));
            parent[a as usize] = b;
        }
    }
    let mut size: HashMap<u32, usize> = HashMap::new();
    for f in &mesh.faces {
        *size.entry(find(&mut parent, f[0])).or_default() += 1;
    }
    mesh.faces.retain(|f| size[&find(&mut parent, f[0])] >= 5);
}

/// The polygon mesh of solved fields, holes filled; with `pure`, every polygon is split once into quads around its middle.
pub fn extract(level: &Level, scale: f64, pure: bool) -> Polygons {
    let (positions, normals, mut adj) = extract_graph(level, scale);
    let traced = trace_faces(&positions, &normals, &mut adj);
    let mut mesh = Polygons { positions, faces: Vec::new() };
    let mut edges: HashSet<(u32, u32)> = HashSet::new();
    for (i, links) in adj.iter().enumerate() {
        edges.extend(links.iter().map(|&j| ((i as u32).min(j), (i as u32).max(j))));
    }
    for ring in traced {
        if stop() {
            break;
        }
        cut_polygon(&mut mesh.positions, ring, &mut edges, &mut mesh.faces);
    }
    for ring in holes(&mesh.faces) {
        cut_polygon(&mut mesh.positions, ring, &mut edges, &mut mesh.faces);
    }
    remove_doublets(&mut mesh.faces);
    for ring in std::mem::take(&mut mesh.faces) {
        cut_polygon(&mut mesh.positions, ring, &mut edges, &mut mesh.faces);
    }
    drop_specks(&mut mesh);
    if pure {
        subdivide(&mut mesh);
    }
    compact(&mut mesh);
    mesh
}

/// Two faces around a vertex that no third face uses share two edges: they become one face without it.
fn remove_doublets(faces: &mut Vec<Vec<u32>>) {
    while !stop() {
        let mut around: HashMap<u32, Vec<usize>> = HashMap::new();
        for (n, f) in faces.iter().enumerate() {
            for &v in f {
                around.entry(v).or_default().push(n);
            }
        }
        let mut doublets: Vec<(u32, usize, usize)> = around.into_iter().filter(|(_, f)| f.len() == 2 && f[0] != f[1]).map(|(v, f)| (v, f[0], f[1])).collect();
        doublets.sort_unstable();
        let mut changed = vec![false; faces.len()];
        for (v, a, b) in doublets {
            if changed[a] || changed[b] || faces[a].len() + faces[b].len() < 7 {
                continue;
            }
            let from = |f: &[u32]| {
                let k = f.iter().position(|&x| x == v).unwrap();
                (0..f.len()).map(|i| f[(k + i) % f.len()]).collect::<Vec<u32>>()
            };
            let (x, y) = (from(&faces[a]), from(&faces[b]));
            // `x` runs v, p, ..., q; `y` runs v, q, ..., p: together they run p, ..., q, ..., back to p.
            if x[1] != y[y.len() - 1] || y[1] != x[x.len() - 1] {
                continue;
            }
            let merged: Vec<u32> = x[1..].iter().chain(&y[2..y.len() - 1]).copied().collect();
            if merged.iter().collect::<HashSet<_>>().len() != merged.len() {
                continue;
            }
            faces[a] = merged;
            faces[b].clear();
            (changed[a], changed[b]) = (true, true);
        }
        if !changed.contains(&true) {
            return;
        }
        faces.retain(|f| !f.is_empty());
    }
}

fn subdivide(mesh: &mut Polygons) {
    let mut middles: HashMap<(u32, u32), u32> = HashMap::new();
    let mut faces = Vec::new();
    for f in std::mem::take(&mut mesh.faces) {
        let n = f.len();
        let centre = mul(f.iter().fold([0.0; 3], |s, &v| add(s, mesh.positions[v as usize])), 1.0 / n as f64);
        let c = mesh.positions.len() as u32;
        mesh.positions.push(centre);
        let mids: Vec<u32> = (0..n)
            .map(|k| {
                let (a, b) = (f[k], f[(k + 1) % n]);
                *middles.entry((a.min(b), a.max(b))).or_insert_with(|| {
                    let m = mul(add(mesh.positions[a as usize], mesh.positions[b as usize]), 0.5);
                    mesh.positions.push(m);
                    mesh.positions.len() as u32 - 1
                })
            })
            .collect();
        for k in 0..n {
            faces.push(vec![f[k], mids[k], c, mids[(k + n - 1) % n]]);
        }
    }
    mesh.faces = faces;
}

/// The corners that lie next to a crease.
fn creases(mesh: &Polygons, distance: &(dyn Fn(V3) -> Option<f64> + Sync), scale: f64) -> Vec<Option<crease::Line>> {
    mesh.positions
        .par_iter()
        .map(|&p| {
            if stop() {
                return None;
            }
            let (x, along) = crease::find(distance, p, CREASE_RADIUS * scale)?;
            let d = sub(p, x);
            (len(sub(d, mul(along, dot(along, d)))) < SNAP_REACH * scale).then_some((x, along))
        })
        .collect()
}

/// Wherever the creases left a face squashed, turned or no longer one quad for the Mesh output, compared with `plain` (the
/// same mesh finished without them), the corner that strayed furthest goes back there, until no face is the worse.
fn keep_shapes(mesh: &mut Polygons, plain: &[V3], distance: &(dyn Fn(V3) -> Option<f64> + Sync), scale: f64) {
    let step = scale * 1e-3;
    let quad = |p: &[V3], f: &[u32]| f.len() != 4 || crate::polymesh::quad_quality(std::array::from_fn(|k| p[f[k] as usize].map(|v| v as f32))) > 0.0;
    let measure = |p: &[V3], f: &[u32]| shape(&f.iter().map(|&v| p[v as usize]).collect::<Vec<_>>());
    // Under the limit: much less than it was, or newly under what counts as collapsed.
    let lost = |now: f64, was: f64, low: f64, collapsed: f64| now < (KEEP_SHAPE * was).min(low) || now < collapsed && was >= collapsed;
    let plainly = Polygons { positions: plain.to_vec(), faces: Vec::new() };
    let worse = |mesh: &Polygons, f: &[u32]| {
        if f.iter().all(|&v| mesh.positions[v as usize] == plain[v as usize]) {
            return false;
        }
        let ((height, area), (was_height, was_area)) = (measure(&mesh.positions, f), measure(plain, f));
        lost(height, was_height, LOW * scale, COLLAPSED * scale)
            || lost(area, was_area, SMALL * scale * scale, COLLAPSED * scale * scale)
            || !quad(&mesh.positions, f) && quad(plain, f)
            // A bent quad is written as two triangles, so the halves count too.
            || f.len() == 4 && [[0, 1, 2], [0, 2, 3], [0, 1, 3], [1, 2, 3]].iter().any(|h| {
                let half = h.map(|k| f[k]);
                lost(measure(&mesh.positions, &half).1, measure(plain, &half).1, 0.0, COLLAPSED * scale * scale)
            })
            || is_turned(mesh, f, distance, step) && !is_turned(&plainly, f, distance, step)
    };
    // Every pass that goes on has put a corner back, and with all of them back nothing is worse.
    while !stop() {
        let bad: Vec<usize> = (0..mesh.faces.len()).into_par_iter().filter(|&i| worse(mesh, &mesh.faces[i])).collect();
        let mut changed = false;
        for i in bad {
            while worse(mesh, &mesh.faces[i]) {
                let strayed = |v: u32| len(sub(mesh.positions[v as usize], plain[v as usize]));
                let Some(v) = mesh.faces[i].iter().copied().filter(|&v| strayed(v) > 0.0).max_by(|&a, &b| strayed(a).total_cmp(&strayed(b))) else { break };
                mesh.positions[v as usize] = plain[v as usize];
                changed = true;
            }
        }
        if !changed {
            return;
        }
    }
}

/// Moves the corners with a line onto it, then evens all of them twice (each toward the mean of its neighbours, those
/// with a line only along it) and puts them on the surface.
fn relax(mesh: &Polygons, distance: &(dyn Fn(V3) -> Option<f64> + Sync), scale: f64, lines: &[Option<crease::Line>]) -> Vec<V3> {
    let step = scale * 1e-3;
    let mut positions = mesh.positions.clone();
    for (p, line) in positions.iter_mut().zip(lines) {
        if let &Some((x, along)) = line {
            *p = project_safe(distance, add(x, mul(along, dot(along, sub(*p, x)))), step);
        }
    }
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); positions.len()];
    for f in &mesh.faces {
        for k in 0..f.len() {
            link(&mut adj, f[k], f[(k + 1) % f.len()]);
        }
    }
    for _ in 0..2 {
        if stop() {
            break;
        }
        positions = (0..positions.len())
            .into_par_iter()
            .map(|i| {
                let here = positions[i];
                let mean = mul(adj[i].iter().fold([0.0; 3], |s, &j| add(s, positions[j as usize])), 1.0 / adj[i].len().max(1) as f64);
                if let Some((_, along)) = lines[i] {
                    let on = project_safe(distance, add(here, mul(along, dot(along, sub(mean, here)))), step);
                    return if len(sub(on, here)) < 0.5 * scale { on } else { here };
                }
                let there = project_safe(distance, mean, step);
                // A projection that jumps to another sheet is not an improvement.
                if !adj[i].is_empty() && len(sub(there, mean)) < 0.5 * scale && dot(gradient(&|p| distance(p), there, step), gradient(&|p| distance(p), here, step)) > 0.0 { there } else { project_safe(distance, here, step) }
            })
            .collect();
    }
    positions
}

/// A face's smallest height (a corner to a side it is not on) and its area.
fn shape(corners: &[V3]) -> (f64, f64) {
    let n = corners.len();
    let mut height = f64::INFINITY;
    for k in 0..n {
        let (a, ab) = (corners[k], sub(corners[(k + 1) % n], corners[k]));
        for j in 2..n {
            let ap = sub(corners[(k + j) % n], a);
            let t = (dot(ap, ab) / dot(ab, ab).max(1e-300)).clamp(0.0, 1.0);
            height = height.min(len(sub(ap, mul(ab, t))));
        }
    }
    let twice = (0..n).fold([0.0; 3], |s, k| add(s, cross(sub(corners[k], corners[0]), sub(corners[(k + 1) % n], corners[0]))));
    (height, 0.5 * len(twice))
}

/// Faces facing into the shape (a viewer paints them red): their corners move to the middle of their neighbours, on the
/// surface, for a few rounds. Kept only if fewer are turned
/// afterwards. Returns how many were turned to begin with.
fn untangle(mesh: &mut Polygons, distance: &(dyn Fn(V3) -> Option<f64> + Sync), scale: f64) -> usize {
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); mesh.positions.len()];
    for f in &mesh.faces {
        for k in 0..f.len() {
            link(&mut adj, f[k], f[(k + 1) % f.len()]);
        }
    }
    let step = scale * 1e-3;
    let find_turned = |mesh: &Polygons| (0..mesh.faces.len()).into_par_iter().filter(|&i| is_turned(mesh, &mesh.faces[i], distance, step)).collect::<Vec<usize>>();
    let before = mesh.positions.clone();
    let first = find_turned(mesh).len();
    for _ in 0..UNTANGLE_ROUNDS {
        let turned = find_turned(mesh);
        if turned.is_empty() || stop() {
            break;
        }
        let corners: std::collections::BTreeSet<u32> = turned.iter().flat_map(|&i| mesh.faces[i].iter().copied()).collect();
        for v in corners {
            let around = &adj[v as usize];
            let mean = mul(around.iter().fold([0.0; 3], |s, &j| add(s, mesh.positions[j as usize])), 1.0 / around.len().max(1) as f64);
            let there = project_safe(distance, mean, step);
            if len(sub(there, mesh.positions[v as usize])) < scale {
                mesh.positions[v as usize] = there;
            }
        }
    }
    // Where the faces are longer than the shape's features, easing only spreads the damage: then nothing moves.
    if find_turned(mesh).len() >= first {
        mesh.positions = before;
    }
    first
}

/// The face as a whole, or either triangle it will be written as (`triangulate` cuts the shorter diagonal).
fn is_turned(mesh: &Polygons, f: &[u32], distance: &(dyn Fn(V3) -> Option<f64> + Sync), step: f64) -> bool {
    let turned = |corners: &[u32]| {
        let at = |k: usize| mesh.positions[corners[k % corners.len()] as usize];
        let normal = (0..corners.len()).fold([0.0; 3], |s, k| add(s, cross(at(k), at(k + 1))));
        let middle = mul((0..corners.len()).fold([0.0; 3], |s, k| add(s, at(k))), 1.0 / corners.len() as f64);
        dot(normal, gradient(&|p| distance(p), middle, step)) < 0.0
    };
    if f.len() != 4 {
        return turned(f);
    }
    let d = |a: usize, b: usize| len(sub(mesh.positions[f[a] as usize], mesh.positions[f[b] as usize]));
    let halves = if d(0, 2) <= d(1, 3) { [[f[0], f[1], f[2]], [f[0], f[2], f[3]]] } else { [[f[1], f[2], f[3]], [f[1], f[3], f[0]]] };
    turned(f) || halves.iter().any(|t| turned(t))
}

// ---- the entry point ---------------------------------------------------------------------------------------------

/// Creases are looked for within this many edges of an output corner, and corners this close to one are put on it.
const CREASE_RADIUS: f64 = 0.6;
const SNAP_REACH: f64 = 0.35;
/// A crease may not leave a face under this share of its height or area without it, once that is under `LOW` edges or
/// `SMALL` edges squared.
const KEEP_SHAPE: f64 = 0.75;
const LOW: f64 = 0.4;
const SMALL: f64 = 0.4;
/// A face under this height (in edges) or area (edges squared) counts as collapsed.
const COLLAPSED: f64 = 0.2;
/// Rounds of easing folded faces.
const UNTANGLE_ROUNDS: usize = 3;
/// Samples per side of a block that may be skipped, and how many half diagonals away from the surface its middle must be.
const BLOCK: usize = 8;
const FAR_BLOCK: f64 = 2.0;
/// The most samples along the longest side of the dense grid.
const MOST_CELLS: f64 = 500.0;
/// Under this many dense cells per solved edge the mesh falls apart (Vase02 at 1.3: 30% irregular vertices, 455 faces turned
/// in; at 2.1 it is clean).
const FEWEST_CELLS_PER_EDGE: f64 = 2.0;
/// The most quads taken on, as the patch mesher does.
const MOST_QUADS: f64 = 250_000.0;

/// The surface of one SDF (negative inside, within `bounds`) as polygons with edges of about `edge`.
pub fn mesh_distance(distance: &(dyn Fn(V3) -> Option<f64> + Sync), bounds: (V3, V3), edge: f64, pure: bool, constraint: &Constraint, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<Polygons, String> {
    mesh_stretched(distance, bounds, edge, pure, constraint, &|_| None, log, progress)
}

/// A point's lattice spacing (`Level::stretch`), where it is not square.
type Stretch<'a> = dyn Fn(V3) -> Option<(V3, f64, f64)> + Sync + 'a;

#[allow(clippy::too_many_arguments)]
fn mesh_stretched(distance: &(dyn Fn(V3) -> Option<f64> + Sync), bounds: (V3, V3), edge: f64, pure: bool, constraint: &Constraint, stretch: &Stretch<'_>, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<Polygons, String> {
    let cancelled = || if stop() { Err("cancelled".to_string()) } else { Ok(()) };
    // A stage's share of the bar, in thousandths.
    let stage = |from: f64, to: f64| move |part: f64| progress((from + (to - from) * part) as u32);
    let (mut lo, hi) = bounds;
    let longest = (0..3).map(|a| hi[a] - lo[a]).fold(1e-6, f64::max);
    let mut cell = edge / 3.0;
    if longest / cell > MOST_CELLS {
        cell = longest / MOST_CELLS;
        // Pure quads are solved at twice the edge, so they get by with half the dense resolution.
        let spacing = if pure { 2.0 * edge } else { edge };
        if spacing < FEWEST_CELLS_PER_EDGE * cell {
            let shortest = FEWEST_CELLS_PER_EDGE * cell * edge / spacing;
            return Err(format!("an edge of {edge:.4} is too short for a shape {longest:.2} long (the dense grid stops at {MOST_CELLS:.0} samples): use {shortest:.4} or longer, or mesh one layer"));
        }
        log(&format!("  the dense grid is capped at {MOST_CELLS:.0} samples: cell {cell:.4}, {:.1} per edge", edge / cell));
    }
    for v in &mut lo {
        *v -= 2.5 * cell;
    }
    let [nx, ny, nz]: [usize; 3] = std::array::from_fn(|a| ((hi[a] - lo[a]) / cell).ceil() as usize + 3);
    let t0 = std::time::Instant::now();
    let sampled = stage(0.0, 300.0);
    // Only the sign matters away from the surface: a block whose middle is far from it takes the middle's value.
    // shortcut: trusts the field to change at most FAR_BLOCK times faster than a true distance; raise it if holes show.
    let blocks: [usize; 3] = [nx, ny, nz].map(|n| n.div_ceil(BLOCK));
    let far: Vec<Option<f32>> = (0..blocks[0] * blocks[1] * blocks[2])
        .into_par_iter()
        .map(|b| {
            let at = [b % blocks[0], b / blocks[0] % blocks[1], b / blocks[0] / blocks[1]];
            let middle = std::array::from_fn(|a| lo[a] + (at[a] * BLOCK) as f64 * cell + (BLOCK - 1) as f64 * 0.5 * cell);
            let reach = FAR_BLOCK * (BLOCK as f64 * 0.5 * cell) * 3f64.sqrt();
            distance(middle).filter(|d| !stop() && d.abs() > reach).map(|d| d as f32)
        })
        .collect();
    let raw = surface_nets(nx, ny, nz, |k| {
        sampled(k as f64 / nz as f64);
        let mut values = vec![1.0f32; nx * ny];
        if !stop() {
            values.par_chunks_mut(nx).enumerate().for_each(|(j, row)| {
                for (i, value) in row.iter_mut().enumerate() {
                    let block = i / BLOCK + blocks[0] * (j / BLOCK + blocks[1] * (k / BLOCK));
                    *value = far[block].unwrap_or_else(|| distance([lo[0] + i as f64 * cell, lo[1] + j as f64 * cell, lo[2] + k as f64 * cell]).unwrap_or(1.0) as f32);
                }
            });
        }
        values
    });
    cancelled()?;
    if raw.triangles.is_empty() {
        return Ok(Polygons::default());
    }
    let v: Vec<V3> = raw.positions.iter().map(|p| std::array::from_fn(|a| lo[a] + p[a] as f64 * cell)).collect();
    let n: Vec<V3> = v
        .par_iter()
        .zip(&raw.normals)
        .map(|(&p, fallback)| {
            let g = gradient(&|p| distance(p), p, cell * 0.1);
            if len(g) > 1e-6 { unit(g) } else { unit(fallback.map(|x| x as f64)) }
        })
        .collect();
    log(&format!("  dense mesh: {} vertices, {:.1} s", v.len(), t0.elapsed().as_secs_f32()));
    let t0 = std::time::Instant::now();
    cancelled()?;
    progress(330);
    let mut hierarchy = Hierarchy::new(v, n, &raw.triangles);
    progress(380);
    let level = &mut hierarchy.levels[0];
    let found: Vec<Option<(V3, f64)>> = level.v.par_iter().map(|&p| if stop() { None } else { constraint(p) }).collect();
    for (i, found) in found.into_iter().enumerate() {
        if let Some((direction, weight)) = found {
            let direction = unit(tangent(direction, level.n[i]));
            if len(direction) > 0.5 {
                level.cq[i] = direction;
                level.cqw[i] = weight;
            }
        }
    }
    hierarchy.propagate_constraints();
    for level in &mut hierarchy.levels {
        let found: Vec<Option<(V3, f64, f64)>> = level.v.par_iter().map(|&p| stretch(p)).collect();
        if found.iter().any(Option::is_some) {
            level.stretch = found.into_iter().map(|f| f.unwrap_or(([1.0, 0.0, 0.0], 1.0, 1.0))).collect();
        }
    }
    // Pure quads come from splitting every polygon once, so they are solved at twice the edge.
    let scale = if pure { 2.0 * edge } else { edge };
    cancelled()?;
    progress(450);
    hierarchy.solve_orientation(&stage(450.0, 600.0));
    cancelled()?;
    hierarchy.solve_position(scale, &stage(600.0, 800.0));
    cancelled()?;
    log(&format!("  fields: {} levels, {:.1} s", hierarchy.levels.len(), t0.elapsed().as_secs_f32()));
    let t0 = std::time::Instant::now();
    let mut mesh = extract(&hierarchy.levels[0], scale, pure);
    cancelled()?;
    progress(900);
    // Finished twice, without and with the creases: the second may not squash what the first leaves whole.
    let lines = creases(&mesh, distance, edge);
    let finish = |mesh: &mut Polygons, lines: &[Option<crease::Line>]| {
        mesh.positions = relax(mesh, distance, edge, lines);
        orient_consistently(&mesh.positions, &mut mesh.faces, &|p| gradient(&|p| distance(p), p, edge * 1e-3));
        untangle(mesh, distance, edge)
    };
    let mut plain = Polygons { positions: mesh.positions.clone(), faces: mesh.faces.clone() };
    finish(&mut plain, &vec![None; lines.len()]);
    cancelled()?;
    progress(940);
    let eased = finish(&mut mesh, &lines);
    mesh.faces.clone_from(&plain.faces);
    keep_shapes(&mut mesh, &plain.positions, distance, edge);
    cancelled()?;
    progress(980);
    log(&format!("  {eased} folded faces found"));
    log(&format!("  extraction: {} faces, {:.1} s", mesh.faces.len(), t0.elapsed().as_secs_f32()));
    Ok(mesh)
}

/// Quads (and the odd triangle) as the two triangles each that the OutMesh node pairs back into quads: cut along the
/// shorter diagonal that is not already an edge.
fn triangulate(mesh: &mut Polygons, out: &mut RawMesh) {
    let mut edges: HashSet<(u32, u32)> = HashSet::new();
    for f in &mesh.faces {
        for k in 0..f.len() {
            let (a, b) = (f[k], f[(k + 1) % f.len()]);
            edges.insert((a.min(b), a.max(b)));
        }
    }
    for (index, f) in mesh.faces.iter().enumerate() {
        let mut f = f.clone();
        if f.len() == 4 {
            let d = |a: usize, b: usize| len(sub(mesh.positions[f[a] as usize], mesh.positions[f[b] as usize]));
            let free = |a: usize, b: usize| !edges.contains(&(f[a].min(f[b]), f[a].max(f[b])));
            let (first, second) = (free(0, 2), free(1, 3));
            if !first && !second {
                // Both diagonals are taken: a fan around the middle, so that no edge gets a third face.
                let middle = mul(f.iter().fold([0.0; 3], |s, &v| add(s, mesh.positions[v as usize])), 0.25);
                let m = mesh.positions.len() as u32;
                mesh.positions.push(middle);
                out.triangles.extend((0..4).map(|k| [f[k], f[(k + 1) % 4], m]));
                // shortcut: a fanned quad is four triangles with no quad id, so a writer after another node leaves them.
                out.quad_id.extend([u32::MAX; 4]);
                continue;
            }
            if second && (!first || d(1, 3) < d(0, 2)) {
                f.rotate_left(1);
            }
            edges.insert((f[0].min(f[2]), f[0].max(f[2])));
        }
        for k in 1..f.len() - 1 {
            out.triangles.push([f[0], f[k], f[k + 1]]);
            // The two halves of a quad carry its face index (`RawMesh::quad_id`).
            out.quad_id.push(if f.len() == 4 { index as u32 } else { u32::MAX });
        }
    }
}

/// A layer with round shapes (cylinders, spheres) on one shared line, in assembly coordinates.
struct Revolved<'a> {
    field: &'a crate::sdf_model::LayerField,
    shapes: Vec<crate::sdf_model::Primitive>,
    centre: V3,
    axis: V3,
    /// The radius at which a quad is one edge wide: the mean of the added round shapes'.
    radius: f64,
}

impl<'a> Revolved<'a> {
    fn of(fields: &'a [crate::sdf_model::LayerField]) -> Vec<Revolved<'a>> {
        use crate::sdf_model::{Mode, PrimitiveKind};
        fields
            .iter()
            .filter_map(|field| {
                let shapes = field.primitives();
                let round: Vec<_> = shapes.iter().filter(|p| matches!(p.kind, PrimitiveKind::Cylinder | PrimitiveKind::Sphere) && p.mode == Mode::Add && !p.complicated).collect();
                let first = round.first()?;
                let axis = unit([first.frame[0][1], first.frame[1][1], first.frame[2][1]]);
                let centre = first.centre;
                // shortcut: one axis per layer, and only when every added round shape shares it.
                let shared = round.iter().all(|p| {
                    let d = sub(p.centre, centre);
                    len(sub(d, mul(axis, dot(d, axis)))) < 1e-3 && dot([p.frame[0][1], p.frame[1][1], p.frame[2][1]], axis).abs() > 0.999
                });
                let radius = round.iter().map(|p| p.half[0]).sum::<f64>() / round.len() as f64;
                shared.then_some(Revolved { field, shapes, centre, axis, radius })
            })
            .collect()
    }

    /// The direction round the axis at `p` (file coordinates) and how wide a quad is there, in edges. None off the sides:
    /// on flat ends, and on other added shapes (a handle).
    fn at(&self, p: V3, edge: f64) -> Option<(V3, f64)> {
        use crate::sdf_model::{Mode, PrimitiveKind};
        let a = self.field.to_assembly(p);
        let edge = edge / self.field.layer_scale().max(1e-9);
        let (_, owner) = self.shapes.iter().filter(|s| s.mode == Mode::Add).filter_map(|s| self.field.node_distance(&s.path, a).map(|d| (d.abs(), s))).min_by(|x, y| x.0.total_cmp(&y.0))?;
        if !matches!(owner.kind, PrimitiveKind::Cylinder | PrimitiveKind::Sphere) {
            return None;
        }
        let d = sub(a, self.centre);
        let out = sub(d, mul(self.axis, dot(d, self.axis)));
        let normal = unit(crate::sdf_quads::gradient(&|p| self.field.assembly_distance(p), a, edge * 1e-3));
        if len(out) < 2.0 * edge || dot(normal, self.axis).abs() > 0.7 {
            return None;
        }
        let around = unit(cross(self.axis, out));
        Some((unit(sub(self.field.to_file(around), self.field.to_file([0.0; 3]))), len(out) / self.radius))
    }
}

type Directions = HashMap<[i64; 3], Vec<(V3, V3)>>;

/// The middle and one edge direction of every patch quad (`sdf_quads::patches`), in file coordinates, by cell of `edge`.
fn patch_directions(fields: &[crate::sdf_model::LayerField], edge: f64) -> Directions {
    crate::sdf_quads::FORCE_AUTO.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut grid = Directions::new();
    for field in fields {
        let settings = crate::sdf_quads::QuadSettings { edge: edge / field.layer_scale().max(1e-9), tolerance: 0.05 };
        let found = crate::sdf_quads::patches(field, &field.primitives(), settings);
        for face in &found.faces {
            let c: Vec<V3> = face.iter().map(|&i| field.to_file(found.positions[i as usize])).collect();
            if c.len() != 4 {
                continue;
            }
            let middle = mul(c.iter().fold([0.0; 3], |s, &v| add(s, v)), 0.25);
            let direction = unit(add(sub(c[1], c[0]), sub(c[2], c[3])));
            grid.entry(middle.map(|x| (x / edge).floor() as i64)).or_default().push((middle, direction));
        }
    }
    grid
}

/// The direction of the patch quad whose middle is nearest `p`, if one is within 0.7 of an edge.
fn nearest_direction(grid: &Directions, p: V3, edge: f64) -> Option<V3> {
    let cell = p.map(|x| (x / edge).floor() as i64);
    (0..27)
        .filter_map(|k| grid.get(&[cell[0] + k % 3 - 1, cell[1] + k / 3 % 3 - 1, cell[2] + k / 9 - 1]))
        .flatten()
        .map(|&(m, d)| (len(sub(m, p)), d))
        .filter(|&(far, _)| far < 0.7 * edge)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, d)| d)
}

/// An SDF file as field-aligned quads with edges of about `edge` (in the file's units): one surface around the union of
/// the visible layers (or of the layer named `layer`), `place` applied to every point. The arguments are those of
/// `sdf_quads::mesh_file`; `pure` asks for quads only, `guided` for loops that follow the shapes, `patches` for the directions
/// of the patch method's grids, held firm where it has a quad.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub fn mesh_file(file: &SdfFile, edge: f64, layer: &str, pure: bool, guided: bool, patches: bool, place: &dyn Fn(V3) -> V3, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<RawMesh, String> {
    mesh_file_mirrored(file, edge, layer, pure, guided, patches, &[], place, log, progress).map(|(mesh, _)| mesh)
}

/// `mesh_file` that also gives the faces (quads and the odd triangle) the triangles were made from. With `planes` (axis, coordinate)
/// the file must already be cut to the positive side of them (`crate::symmetry::half_file`): the cap is dropped and the half mirrored.
pub fn mesh_file_mirrored(file: &SdfFile, edge: f64, layer: &str, pure: bool, guided: bool, patches: bool, planes: &[(usize, f64)], place: &dyn Fn(V3) -> V3, log: &mut dyn FnMut(&str), progress: &dyn Fn(u32)) -> Result<(RawMesh, Vec<Vec<u32>>), String> {
    let edge = edge.max(1e-4);
    let area = crate::sdf_mesh::raw_mesh_from_file(file, 48)?.surface_area() as f64;
    let expected = area / (edge * edge);
    if expected > MOST_QUADS {
        return Err(format!("an edge of {edge} makes about {expected:.0} quads (the limit is {MOST_QUADS:.0}): use a longer edge"));
    }
    log(&format!("field-aligned quads, edge {edge:.4}, about {expected:.0} quads"));
    progress(0);
    let fields: Vec<_> = crate::sdf_model::layer_fields(file).into_iter().filter(|f| if layer.is_empty() { !f.hidden } else { f.name == layer }).collect();
    // Overlapping layers meshed on their own would leave surfaces buried in each other: the union is one field.
    let distance = |p: V3| fields.iter().filter_map(|f| f.distance(p)).reduce(f64::min);
    let nothing = || {
        let names: Vec<String> = crate::sdf_model::layer_fields(file).into_iter().map(|f| f.name).collect();
        if layer.is_empty() { "this .sdf file has nothing to draw: no visible shapes".to_string() } else if names.iter().any(|n| n == layer) { format!("layer {layer} has nothing to draw") } else { format!("this .sdf file has no layer called {layer} (its layers: {})", names.join(", ")) }
    };
    let bounds = fields.iter().filter_map(|f| f.world_bounds()).reduce(|a, b| (std::array::from_fn(|i| a.0[i].min(b.0[i])), std::array::from_fn(|i| a.1[i].max(b.1[i])))).ok_or_else(nothing)?;
    let guides = Guides::new(file, layer);
    let grid = patches.then(|| patch_directions(&fields, edge));
    let constraint = |p: V3| {
        let guide = guided.then(|| guides.at(p, edge)).flatten();
        // Intersection curves keep their say: the patches' own grids do not run along them.
        if !guide.as_ref().is_some_and(|g| g.curve)
            && let Some(direction) = grid.as_ref().and_then(|g| nearest_direction(g, p, edge))
        {
            return Some((direction, 1.0));
        }
        let guide = guide?;
        Some((guide.direction, guide.strength * if guide.curve { CURVE_WEIGHT } else { SURFACE_WEIGHT }))
    };
    // shortcut: experiment, off unless GEODE_QUAD_STRETCH gives the most a side may differ from the edge (1.5 = 0.67 to
    // 1.5 edges); make it a setting if it stays.
    let most: Option<f64> = std::env::var("GEODE_QUAD_STRETCH").ok().and_then(|v| v.parse().ok()).filter(|&m| m > 1.0);
    let axes = most.map(|_| Revolved::of(&fields)).unwrap_or_default();
    let stretch = |p: V3| {
        let (around, k) = axes.iter().find_map(|a| a.at(p, edge))?;
        let most = most?;
        Some((around, k.clamp(1.0 / most, most), 1.0))
    };
    // Widths mean nothing unless the loops go round: where they are set, so is the direction (curves still win).
    let held = |p: V3| match stretch(p) {
        Some((around, ..)) if !guided || !guides.at(p, edge).is_some_and(|g| g.curve) => Some((around, 1.0)),
        _ => constraint(p),
    };
    let mut mesh = mesh_stretched(&distance, bounds, edge, pure, &held, &stretch, log, progress)?;
    if !planes.is_empty() {
        let half = mesh.faces.len();
        let mut cut = crate::symmetry::PolyCut { positions: mesh.positions.clone(), faces: mesh.faces.clone(), edges: Vec::new(), merge_twins: true };
        let done = crate::symmetry::mirror_close(&mut cut, planes, edge);
        (mesh.positions, mesh.faces) = (cut.positions, cut.faces);
        let (open, many, one_way) = crate::symmetry::edge_defects(&mesh.faces);
        log(&format!("symmetry: meshed {half} faces, {} cap faces dropped, {} points welded on the planes, {} faces in all ({open} open edges, {many} on 3 or more faces, {one_way} wound twice)", done.removed, done.welded, mesh.faces.len()));
    }
    let mut out = RawMesh::default();
    triangulate(&mut mesh, &mut out);
    out.positions = mesh.positions.iter().map(|p| place(*p).map(|v| v as f32)).collect();
    if out.triangles.is_empty() {
        return Err(format!("an edge of {edge} leaves no faces: it is too long for this shape, use a shorter one"));
    }
    progress(1000);
    out.recompute_normals();
    Ok((out, mesh.faces))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod fill_tests;
