//! Stream power erosion: the large-scale model of Braun and Willett (2013) as used for terrain by Cordonnier et al.
//! (2016). Uplift raises the ground; water drains downhill (every sink filled, so it always has a way out); the rate a
//! river cuts is `K A^m S^n` of its drainage area `A` and slope `S`; hillslopes diffuse. The implicit update is stable
//! for large steps, so a few tens of iterations make drainage basins and branching valleys over kilometres.
//!
//! A mode of the Erosion node (`ErosionKind::StreamPower`). Reads the hardness (it scales the erodibility K), the mask
//! (where uplift and erosion act) and the rain (precipitation, which weights the drainage area). Reuses `landscape_flow`.
//!
//! Every cell on the border of the grid is an outlet and keeps its height: it is the base level the valleys cut down to.

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};
use crate::landscape_flow::{self, NO_RECEIVER};
use rayon::prelude::*;
use std::sync::atomic::Ordering;

/// The Stream Power mode's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StreamPower {
    /// Time steps (each: uplift, then erosion).
    pub iterations: u32,
    /// Uplift per step, in metres (a uniform rise; the mask scales it).
    pub uplift_m: f32,
    /// The erodibility K: how fast water cuts per step at unit drainage area and slope.
    pub erodibility: f32,
    /// The drainage area exponent m (about 0.5).
    pub area_exp: f32,
    /// The slope exponent n (about 1; others are solved by Newton iteration).
    pub slope_exp: f32,
    /// Hillslope diffusion per step, in square metres: rounds ridges and fills the gaps between valleys.
    pub diffusion: f32,
    /// The sinks are filled and the drainage worked out again every this many steps; in between the same drainage tree is
    /// reused. 1 is the exact model; higher is faster and changes the result little, since the tree moves slowly.
    pub reroute_interval: u32,
}

impl Default for StreamPower {
    fn default() -> Self {
        StreamPower { iterations: 40, uplift_m: 1.0, erodibility: 0.2, area_exp: 0.5, slope_exp: 1.0, diffusion: 2.0, reroute_interval: 1 }
    }
}

/// The largest `D dt / cell^2` one explicit diffusion sub-step may have (the stability limit of the four-neighbour
/// Laplacian is 0.25).
const MAXIMUM_DIFFUSION_NUMBER: f32 = 0.2;

/// The most diffusion sub-steps one iteration takes; beyond it the diffusion is capped instead of unstable.
const MAXIMUM_DIFFUSION_SUBSTEPS: u32 = 100;

/// Newton steps for a slope exponent other than 1.
const NEWTON_STEPS: u32 = 8;

/// The drainage tree the implicit step runs over.
struct Routing {
    /// Cells, lowest filled height first: a cell's receiver always comes before it.
    order: Vec<u32>,
    receivers: Vec<u32>,
    /// The distance to the receiver in metres.
    distances: Vec<f32>,
    /// The drainage in cells of rain.
    area: Vec<f32>,
    /// `K A^m` per cell, in metres per step at unit slope.
    incision: Vec<f32>,
}

/// Fills the sinks of `heights` and works out the drainage tree, areas and incision rates.
fn route(heights: &[f32], n: usize, cell_m: f32, rain: &[f32], erodibility: &[f32], area_exp: f32) -> Routing {
    let flooded = landscape_flow::flood(heights, n);
    let receivers = landscape_flow::receivers(&flooded.filled, n, cell_m);
    let area = landscape_flow::drainage_area(&flooded.order, &receivers, rain.to_vec());
    let cell_area = cell_m * cell_m;
    let distances: Vec<f32> = receivers
        .iter()
        .enumerate()
        .map(|(cell, &receiver)| {
            if receiver == NO_RECEIVER {
                return cell_m;
            }
            let receiver = receiver as usize;
            let diagonal = cell % n != receiver % n && cell / n != receiver / n;
            if diagonal { cell_m * std::f32::consts::SQRT_2 } else { cell_m }
        })
        .collect();
    let incision: Vec<f32> = (0..n * n).into_par_iter().map(|cell| erodibility[cell] * (area[cell] * cell_area).powf(area_exp)).collect();
    Routing { order: flooded.order, receivers, distances, area, incision }
}

/// The implicit update of one cell: solves `x + c x^n = x0` for the height `x` above the receiver after the step, where
/// `x0` is the height above it before and `c = incision / distance^n`. The result lies between 0 and `x0`.
fn implicit_excess(x0: f32, incision: f32, distance: f32, slope_exp: f32) -> f32 {
    if slope_exp == 1.0 {
        return x0 / (1.0 + incision / distance);
    }
    let c = incision / distance.powf(slope_exp);
    let mut x = x0;
    for _ in 0..NEWTON_STEPS {
        let power = x.powf(slope_exp - 1.0);
        let value = x + c * power * x - x0;
        let slope = 1.0 + c * slope_exp * power;
        x = (x - value / slope).clamp(0.0, x0);
    }
    x
}

/// Hillslope diffusion: `heights` relax towards the average of their four neighbours with the coefficient `diffusion`
/// (square metres per step) times the cell's mask. Border cells keep their height.
fn diffuse(heights: &mut Vec<f32>, scratch: &mut Vec<f32>, n: usize, cell_m: f32, diffusion: f32, mask: &[f32]) {
    if diffusion <= 0.0 || n < 3 {
        return;
    }
    let number = diffusion / (cell_m * cell_m);
    let substeps = ((number / MAXIMUM_DIFFUSION_NUMBER).ceil() as u32).clamp(1, MAXIMUM_DIFFUSION_SUBSTEPS);
    let per_substep = (number / substeps as f32).min(MAXIMUM_DIFFUSION_NUMBER);
    for _ in 0..substeps {
        let source: &[f32] = heights;
        scratch.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let cell = y * n + x;
                *out = source[cell];
                if x == 0 || y == 0 || x + 1 == n || y + 1 == n {
                    continue;
                }
                let around = source[cell - 1] + source[cell + 1] + source[cell - n] + source[cell + n] - 4.0 * source[cell];
                *out += per_substep * mask[cell] * around;
            }
        });
        std::mem::swap(heights, scratch);
    }
}

/// Runs the model on `inputs.heights` (metres). `ErosionResult`: `heights`, and `flow` (the final drainage in cells of
/// rain, like the water simulation's flow).
pub fn run(inputs: &GridInputs, p: &StreamPower, progress: &Progress) -> Result<ErosionResult, String> {
    let n = inputs.n;
    let cells = n * n;
    if inputs.heights.len() != cells {
        return Err(format!("The height grid has {} samples, expected {} x {}.", inputs.heights.len(), n, n));
    }
    progress.store(0, Ordering::Relaxed);
    let mask: Vec<f32> = (0..cells).map(|i| inputs.mask_at(i)).collect();
    let erodibility: Vec<f32> = (0..cells).map(|i| p.erodibility.max(0.0) * (1.0 - 0.9 * inputs.hardness_at(i)) * mask[i]).collect();
    let uplift: Vec<f32> = (0..cells).map(|i| if landscape_flow::is_border(i, n) { 0.0 } else { p.uplift_m * mask[i] }).collect();
    let rain = landscape_flow::rain_map(inputs);
    let interval = p.reroute_interval.max(1);
    let area_exp = p.area_exp.max(0.0);
    let slope_exp = p.slope_exp.max(0.05);

    let mut heights = inputs.heights.to_vec();
    let mut scratch = vec![0.0f32; cells];
    let mut routing: Option<Routing> = None;
    for iteration in 0..p.iterations {
        heights.par_iter_mut().zip(uplift.par_iter()).for_each(|(h, u)| *h += u);
        if iteration % interval == 0 || routing.is_none() {
            routing = Some(route(&heights, n, inputs.cell_m, &rain, &erodibility, area_exp));
        }
        let tree = routing.as_ref().expect("routed above");
        for &cell in &tree.order {
            let cell = cell as usize;
            let receiver = tree.receivers[cell];
            if receiver == NO_RECEIVER || tree.incision[cell] <= 0.0 {
                continue;
            }
            let receiver_height = heights[receiver as usize];
            let excess = heights[cell] - receiver_height;
            if excess > 0.0 {
                let lowered = receiver_height + implicit_excess(excess, tree.incision[cell], tree.distances[cell], slope_exp);
                heights[cell] = lowered.min(heights[cell]);
            }
        }
        diffuse(&mut heights, &mut scratch, n, inputs.cell_m, p.diffusion, &mask);
        progress.store(((iteration + 1) as u64 * 1000 / p.iterations as u64) as u32, Ordering::Relaxed);
    }
    let flow = match routing {
        Some(tree) => tree.area,
        None => {
            let flooded = landscape_flow::flood(&heights, n);
            let receivers = landscape_flow::receivers(&flooded.filled, n, inputs.cell_m);
            landscape_flow::drainage_area(&flooded.order, &receivers, rain)
        }
    };
    progress.store(1000, Ordering::Relaxed);
    Ok(ErosionResult { heights, flow, ..Default::default() })
}

/// The mode's settings panel.
pub fn ui(ui: &mut eframe::egui::Ui, p: &mut StreamPower) {
    let d = StreamPower::default();
    crate::param(ui, "stream/iterations", "iterations", "Time steps of the model, each one uplift followed by erosion. More steps cut deeper, better connected valleys and take longer.", &mut p.iterations, d.iterations, 0..=2000, 1.0, "");
    crate::param(ui, "stream/uplift_m", "uplift", "How far the ground rises per step, in metres (scaled by the Mask input). Uplift and erosion balance: more uplift gives higher, steeper terrain between the valleys.", &mut p.uplift_m, d.uplift_m, 0.0..=100.0, 0.02, " m");
    crate::param(ui, "stream/erodibility", "erodibility", "The erodibility K: how fast water cuts per step, for the drainage area in square metres to the area exponent and a slope of 1. Higher cuts deeper and faster; a Hardness input lowers it down to a tenth.", &mut p.erodibility, d.erodibility, 0.0..=10.0, 0.001, "");
    crate::param(ui, "stream/area_exp", "area exponent", "The exponent m of the drainage area: how much more bigger rivers cut than small ones. About 0.5; higher makes the main rivers dominate and carve deep trunk valleys.", &mut p.area_exp, d.area_exp, 0.0..=2.0, 0.005, "");
    crate::param(ui, "stream/slope_exp", "slope exponent", "The exponent n of the slope in the cutting rate. 1 is the classic, fast-to-solve model; above 1 steep reaches cut much faster than gentle ones, below 1 the reverse.", &mut p.slope_exp, d.slope_exp, 0.3..=3.0, 0.01, "");
    crate::param(ui, "stream/diffusion", "diffusion", "Hillslope diffusion per step, in square metres: it rounds the ridges and the slopes between valleys. 0 leaves them as sharp as the rivers cut them.", &mut p.diffusion, d.diffusion, 0.0..=1000.0, 0.1, " m²");
    crate::param(ui, "stream/reroute_interval", "reroute every", "The sinks are filled and the drainage worked out again every this many steps (1: every step, the exact model). Higher values run faster and change the result little.", &mut p.reroute_interval, d.reroute_interval, 1..=64, 0.2, " steps");
    ui.weak("Stream power: uplift raises the ground, rivers cut it at K A^m S^n of their drainage area and slope, hillslopes diffuse. The border is the outlet. Outputs: Height and Flow (the drainage).");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    fn progress() -> Progress {
        Arc::new(AtomicU32::new(0))
    }

    fn hash(x: i32, y: i32, seed: u32) -> f32 {
        let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA6B) ^ seed.wrapping_mul(0xC2B2_AE35);
        h ^= h >> 15;
        h = h.wrapping_mul(0x2C1B_3C6D);
        h ^= h >> 12;
        h = h.wrapping_mul(0x297A_2D39);
        h ^= h >> 15;
        (h >> 8) as f32 / (1 << 24) as f32
    }

    fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
        let (xi, yi) = (x0 as i32, y0 as i32);
        let a = hash(xi, yi, seed) + (hash(xi + 1, yi, seed) - hash(xi, yi, seed)) * sx;
        let b = hash(xi, yi + 1, seed) + (hash(xi + 1, yi + 1, seed) - hash(xi, yi + 1, seed)) * sx;
        a + (b - a) * sy
    }

    /// A rolling test terrain: a few octaves of noise, `relief` metres tall.
    fn noise_terrain(n: usize, relief: f32) -> Vec<f32> {
        let mut out = vec![0.0; n * n];
        for y in 0..n {
            for x in 0..n {
                let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
                let mut amplitude = 1.0;
                let mut frequency = 4.0;
                let mut sum = 0.0;
                let mut norm = 0.0;
                for octave in 0..5 {
                    sum += amplitude * value_noise(u * frequency, v * frequency, octave);
                    norm += amplitude;
                    amplitude *= 0.5;
                    frequency *= 2.0;
                }
                out[y * n + x] = relief * sum / norm;
            }
        }
        out
    }

    fn volume(heights: &[f32]) -> f64 {
        heights.iter().map(|&h| h as f64).sum()
    }

    fn model(inputs: &GridInputs, p: &StreamPower) -> ErosionResult {
        run(inputs, p, &progress()).unwrap()
    }

    fn erosion_only() -> StreamPower {
        StreamPower { uplift_m: 0.0, diffusion: 0.0, ..Default::default() }
    }

    #[test]
    fn erosion_only_lowers() {
        let n = 96;
        let h = noise_terrain(n, 200.0);
        let r = model(&GridInputs::new(&h, n, 4.0), &erosion_only());
        assert!(r.heights.iter().zip(&h).all(|(after, before)| after <= before), "a cell rose");
        assert!(volume(&r.heights) < volume(&h) - 1.0);
    }

    #[test]
    fn concavity_appears() {
        let n = 128;
        let cell_m = 8.0;
        let mut h = noise_terrain(n, 60.0);
        for y in 0..n {
            for x in 0..n {
                h[y * n + x] += (y as f32) * 0.8;
            }
        }
        let p = StreamPower { iterations: 60, ..Default::default() };
        let r = model(&GridInputs::new(&h, n, cell_m), &p);
        let flooded = landscape_flow::flood(&r.heights, n);
        let receivers = landscape_flow::receivers(&flooded.filled, n, cell_m);
        let area = landscape_flow::drainage_area(&flooded.order, &receivers, vec![1.0; n * n]);
        let mut sums = [0.0f64; 3];
        let mut counts = [0usize; 3];
        for cell in 0..n * n {
            let receiver = receivers[cell];
            if receiver == NO_RECEIVER {
                continue;
            }
            let drop = (flooded.filled[cell] - flooded.filled[receiver as usize]) as f64;
            let slope = drop / cell_m as f64;
            let bin = if area[cell] < 4.0 { 0 } else if area[cell] < 64.0 { 1 } else { 2 };
            sums[bin] += slope;
            counts[bin] += 1;
        }
        let mean: Vec<f64> = (0..3).map(|b| sums[b] / counts[b].max(1) as f64).collect();
        println!("mean slope by drainage area (<4, <64, more cells): {mean:?}, cells {counts:?}");
        assert!(counts.iter().all(|&c| c > 5));
        assert!(mean[0] > mean[1] && mean[1] > mean[2], "slope does not fall with area: {mean:?}");
    }

    #[test]
    fn hard_rock_erodes_less() {
        let n = 96;
        let h = noise_terrain(n, 200.0);
        let hard = vec![1.0f32; n * n];
        let mut soft_inputs = GridInputs::new(&h, n, 4.0);
        let soft = model(&soft_inputs, &erosion_only());
        soft_inputs.hardness = Some(&hard);
        let rock = model(&soft_inputs, &erosion_only());
        let removed_soft = volume(&h) - volume(&soft.heights);
        let removed_hard = volume(&h) - volume(&rock.heights);
        assert!(removed_hard > 0.0 && removed_hard < 0.5 * removed_soft, "soft {removed_soft}, hard {removed_hard}");
    }

    #[test]
    fn masked_cells_keep_their_height() {
        let n = 64;
        let h = noise_terrain(n, 100.0);
        let mask: Vec<f32> = (0..n * n).map(|i| if (i % n) < n / 2 { 0.0 } else { 1.0 }).collect();
        let mut inputs = GridInputs::new(&h, n, 4.0);
        inputs.mask = Some(&mask);
        let r = model(&inputs, &StreamPower::default());
        for i in 0..n * n {
            if mask[i] == 0.0 {
                assert_eq!(r.heights[i], h[i], "cell {i} moved");
            }
        }
        assert!((0..n * n).any(|i| mask[i] == 1.0 && r.heights[i] != h[i]));
    }

    #[test]
    fn rain_doubles_the_flow() {
        let n = 64;
        let h = noise_terrain(n, 100.0);
        let p = StreamPower { iterations: 3, erodibility: 0.0, ..Default::default() };
        let rain = vec![2.0f32; n * n];
        let mut inputs = GridInputs::new(&h, n, 4.0);
        inputs.rain = Some(&rain);
        let doubled = model(&inputs, &p);
        let reference = model(&GridInputs::new(&h, n, 4.0), &p);
        assert!(reference.flow.iter().any(|&f| f > 1.0));
        for (a, b) in doubled.flow.iter().zip(&reference.flow) {
            assert!((a - 2.0 * b).abs() <= 1e-4 * a.max(1.0), "{a} vs {b}");
        }
    }

    #[test]
    fn deterministic() {
        let n = 64;
        let h = noise_terrain(n, 100.0);
        let inputs = GridInputs::new(&h, n, 4.0);
        let p = StreamPower { slope_exp: 1.5, ..Default::default() };
        let a = model(&inputs, &p);
        let b = model(&inputs, &p);
        assert_eq!(a.heights, b.heights);
        assert_eq!(a.flow, b.flow);
    }

    #[test]
    fn border_is_unchanged() {
        let n = 64;
        let h = noise_terrain(n, 100.0);
        let r = model(&GridInputs::new(&h, n, 4.0), &StreamPower::default());
        for i in (0..n * n).filter(|&i| landscape_flow::is_border(i, n)) {
            assert_eq!(r.heights[i], h[i]);
        }
    }

    #[test]
    fn other_slope_exponents_stay_below_the_start() {
        let n = 64;
        let h = noise_terrain(n, 150.0);
        for slope_exp in [0.5f32, 2.0] {
            let p = StreamPower { slope_exp, ..erosion_only() };
            let r = model(&GridInputs::new(&h, n, 4.0), &p);
            assert!(r.heights.iter().zip(&h).all(|(after, before)| after <= before && after.is_finite()));
            assert!(volume(&r.heights) < volume(&h));
        }
    }

    /// Prints how much the default settings change a terrain, to calibrate the defaults.
    #[test]
    #[ignore = "calibration"]
    fn calibration() {
        for (n, cell_m, relief, k) in [(256usize, 4.0f32, 300.0f32, 0.1f32), (256, 4.0, 300.0, 0.2), (1024, 1.0, 150.0, 0.2), (1024, 4.0, 400.0, 0.2), (1024, 2.0, 250.0, 0.2)] {
            let h = noise_terrain(n, relief);
            let r = model(&GridInputs::new(&h, n, cell_m), &StreamPower { erodibility: k, ..Default::default() });
            let mut diff: Vec<f32> = r.heights.iter().zip(&h).map(|(a, b)| a - b).collect();
            diff.sort_by(f32::total_cmp);
            let pick = |q: f32| diff[((diff.len() - 1) as f32 * q) as usize];
            let (lo, hi) = (h.iter().cloned().fold(f32::MAX, f32::min), h.iter().cloned().fold(f32::MIN, f32::max));
            let (lo2, hi2) = (r.heights.iter().cloned().fold(f32::MAX, f32::min), r.heights.iter().cloned().fold(f32::MIN, f32::max));
            println!("n {n} cell {cell_m} relief {relief} K {k}: range {lo:.0}..{hi:.0} -> {lo2:.0}..{hi2:.0}; change p1 {:.1} p10 {:.1} p50 {:.1} p90 {:.1} p99 {:.1}", pick(0.01), pick(0.1), pick(0.5), pick(0.9), pick(0.99));
        }
    }

    #[test]
    #[ignore = "timing"]
    fn timing() {
        for n in [512usize, 1024, 2048] {
            let h = noise_terrain(n, 300.0);
            let inputs = GridInputs::new(&h, n, 4.0);
            for interval in [1u32, 4] {
                let start = std::time::Instant::now();
                let r = model(&inputs, &StreamPower { reroute_interval: interval, ..Default::default() });
                println!("stream power {n} x {n}, reroute {interval}: {:?} (flow max {})", start.elapsed(), r.flow.iter().cloned().fold(0.0, f32::max));
            }
        }
    }
}
