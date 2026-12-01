//! Droplet (particle) erosion: after Sebastian Lague's and Hans Beyer's models. Thousands of droplets are born at
//! random places, each rolls downhill on the height field (inertia keeps its direction), picks up sediment while it is
//! faster than its capacity and drops it where it slows, then evaporates. The carved gullies and ridgelines are sharper
//! than the grid water simulation makes; the two complement each other.
//!
//! A mode of the Erosion node (`ErosionKind::Droplet`). Reads the hardness (scales how much a droplet picks up), the
//! mask (where erosion acts), the rain (the density droplets are born with) and the sediment (loose ground erodes first).
//!
//! The droplets run one after another from one random stream, so the result is the same on every run and machine. What
//! a droplet picks up is dropped again on its way or at the end of its life; only what it carries off the map is lost.

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};
use std::sync::atomic::Ordering;

/// The Droplet mode's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Droplet {
    /// How many droplets run, per cell of the grid (0.1: one droplet for every ten cells), so the same setting does the
    /// same at any resolution.
    pub density: f32,
    /// The most steps a droplet takes.
    pub lifetime: u32,
    /// How much a droplet keeps its direction against the slope, 0 to 1.
    pub inertia: f32,
    /// The sediment a droplet can carry per unit of speed, slope and water.
    pub capacity: f32,
    /// How quickly a droplet picks sediment up, 0 to 1.
    pub erode: f32,
    /// How quickly a droplet drops sediment, 0 to 1.
    pub deposit: f32,
    /// How much water a droplet loses per step, 0 to 1.
    pub evaporation: f32,
    /// The radius a droplet erodes over, in metres (wider rounds the channels).
    pub radius_m: f32,
}

impl Default for Droplet {
    fn default() -> Self {
        Droplet { density: 0.1, lifetime: 60, inertia: 0.3, capacity: 4.0, erode: 0.3, deposit: 0.3, evaporation: 0.02, radius_m: 6.0 }
    }
}

/// How much the speed changes per metre of drop (acceleration by gravity, in the model's own units).
const GRAVITY: f32 = 4.0;
/// The least slope a droplet carries sediment for, in metres per step, so it still picks up a little on flat ground.
const MIN_SLOPE_M: f32 = 0.01;
/// Height differences below this, in metres, count as level.
const FLAT_EPSILON_M: f32 = 1e-4;
/// A droplet with less water than this stops.
const MIN_WATER: f32 = 0.01;
/// How much of its erosion a fully hard cell still takes.
const HARD_ERODIBILITY: f32 = 0.1;

/// A small deterministic random stream (SplitMix64).
struct Rng(u64);

impl Rng {
    fn new(seed: u32) -> Rng {
        Rng((seed as u64) ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A float in 0..1.
    fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32
    }
}

/// The ground the droplets work on.
struct Ground<'a> {
    n: usize,
    /// Heights in metres; the loose layer is part of them.
    heights: Vec<f32>,
    /// The loose layer in metres, never below 0.
    loose: Vec<f32>,
    /// How much of the bedrock's erosion a cell takes (1 soft, 0.1 hard).
    erodibility: Vec<f32>,
    mask: Option<&'a [f32]>,
}

impl Ground<'_> {
    fn mask_at(&self, i: usize) -> f32 {
        self.mask.map_or(1.0, |m| m[i].clamp(0.0, 1.0))
    }

    /// The height and the gradient (metres per cell) at (x, y), which must lie inside the map.
    fn sample(&self, x: f32, y: f32) -> (f32, f32, f32) {
        let (xi, yi) = (x as usize, y as usize);
        let (fx, fy) = (x - xi as f32, y - yi as f32);
        let k = yi * self.n + xi;
        let (a, b, c, d) = (self.heights[k], self.heights[k + 1], self.heights[k + self.n], self.heights[k + self.n + 1]);
        let gradient_x = (b - a) * (1.0 - fy) + (d - c) * fy;
        let gradient_y = (c - a) * (1.0 - fx) + (d - b) * fx;
        let height = a * (1.0 - fx) * (1.0 - fy) + b * fx * (1.0 - fy) + c * (1.0 - fx) * fy + d * fx * fy;
        (height, gradient_x, gradient_y)
    }

    /// Lays up to `amount` metres down on the four cells around (x, y), weighted by closeness and by the mask. Returns
    /// what was laid down.
    fn deposit(&mut self, x: f32, y: f32, amount: f32) -> f32 {
        if amount <= 0.0 {
            return 0.0;
        }
        let (xi, yi) = (x as usize, y as usize);
        let (fx, fy) = (x - xi as f32, y - yi as f32);
        let k = yi * self.n + xi;
        let cells = [(k, (1.0 - fx) * (1.0 - fy)), (k + 1, fx * (1.0 - fy)), (k + self.n, (1.0 - fx) * fy), (k + self.n + 1, fx * fy)];
        let mut laid = 0.0;
        for (cell, weight) in cells {
            let part = amount * weight * self.mask_at(cell);
            self.heights[cell] += part;
            self.loose[cell] += part;
            laid += part;
        }
        laid
    }
}

/// The cells a droplet erodes over, relative to the cell it is in, with weights that fall off linearly with distance.
struct Brush {
    radius: i32,
    cells: Vec<(i32, i32, f32)>,
}

impl Brush {
    fn new(radius_cells: f32) -> Brush {
        let radius_cells = radius_cells.max(1.0);
        let reach = radius_cells.ceil() as i32;
        let mut cells = Vec::new();
        let mut total = 0.0;
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let distance = ((dx * dx + dy * dy) as f32).sqrt();
                if distance < radius_cells {
                    let weight = 1.0 - distance / radius_cells;
                    cells.push((dx, dy, weight));
                    total += weight;
                }
            }
        }
        for cell in &mut cells {
            cell.2 /= total;
        }
        Brush { radius: reach, cells }
    }

    /// Takes up to `amount` metres from the cells around (cx, cy). The loose layer goes first, at full erodibility, then
    /// the bedrock, at the cell's. Returns what was taken.
    fn erode(&self, ground: &mut Ground, cx: i32, cy: i32, amount: f32) -> f32 {
        let n = ground.n as i32;
        // Near the edge the part of the brush that falls off the map is dropped and the rest scaled up.
        let scale = if cx - self.radius >= 0 && cy - self.radius >= 0 && cx + self.radius < n && cy + self.radius < n {
            1.0
        } else {
            let inside: f32 = self.cells.iter().filter(|(dx, dy, _)| (0..n).contains(&(cx + dx)) && (0..n).contains(&(cy + dy))).map(|c| c.2).sum();
            if inside <= 0.0 { return 0.0 } else { 1.0 / inside }
        };
        let mut taken = 0.0;
        for &(dx, dy, weight) in &self.cells {
            let (x, y) = (cx + dx, cy + dy);
            if x < 0 || y < 0 || x >= n || y >= n {
                continue;
            }
            let cell = y as usize * ground.n + x as usize;
            let wanted = amount * weight * scale * ground.mask_at(cell);
            let from_loose = wanted.min(ground.loose[cell]);
            let from_bedrock = (wanted - from_loose) * ground.erodibility[cell];
            ground.loose[cell] -= from_loose;
            ground.heights[cell] -= from_loose + from_bedrock;
            taken += from_loose + from_bedrock;
        }
        taken
    }
}

/// The births: a cumulative table over the rain map, or `None` for uniform births.
fn birth_table(inputs: &GridInputs) -> Option<Vec<f64>> {
    inputs.rain?;
    let mut total = 0.0f64;
    Some((0..inputs.n * inputs.n).map(|i| {
        total += inputs.rain_at(i) as f64;
        total
    }).collect())
}

/// Runs the droplets and also returns the volume that left the map, in metres summed over the cells.
fn simulate(inputs: &GridInputs, p: &Droplet, progress: &Progress) -> Result<(ErosionResult, f64), String> {
    let n = inputs.n;
    if n < 3 || inputs.heights.len() != n * n {
        return Err("Droplet: the height grid does not match its size.".to_string());
    }
    let mut ground = Ground {
        n,
        heights: inputs.heights.to_vec(),
        loose: (0..n * n).map(|i| inputs.sediment_at(i)).collect(),
        erodibility: (0..n * n).map(|i| 1.0 - (1.0 - HARD_ERODIBILITY) * inputs.hardness_at(i)).collect(),
        mask: inputs.mask,
    };
    let mut flow = vec![0.0f32; n * n];
    let brush = Brush::new(p.radius_m / inputs.cell_m.max(1e-3));
    let births = birth_table(inputs);
    let birth_total = births.as_ref().and_then(|t| t.last().copied()).unwrap_or(0.0);
    let droplets = if births.is_some() && birth_total <= 0.0 { 0 } else { (p.density.max(0.0) as f64 * (n * n) as f64).round() as u64 };
    let (inertia, evaporation) = (p.inertia.clamp(0.0, 1.0), p.evaporation.clamp(0.0, 1.0));
    let (erode, deposit) = (p.erode.clamp(0.0, 1.0), p.deposit.clamp(0.0, 1.0));
    let edge = (n - 1) as f32;
    let mut rng = Rng::new(inputs.seed);
    let mut lost = 0.0f64;
    let report_every = (droplets / 200).max(1);
    for droplet in 0..droplets {
        if droplet % report_every == 0 {
            progress.store((droplet * 1000 / droplets.max(1)).min(999) as u32, Ordering::Relaxed);
        }
        let (mut x, mut y) = match &births {
            Some(table) => {
                let target = rng.next_f32() as f64 * birth_total;
                let cell = table.partition_point(|v| *v <= target).min(n * n - 1);
                (((cell % n) as f32 + rng.next_f32()).min(edge - 1e-3), ((cell / n) as f32 + rng.next_f32()).min(edge - 1e-3))
            }
            None => (rng.next_f32() * (edge - 1e-3), rng.next_f32() * (edge - 1e-3)),
        };
        let (mut direction_x, mut direction_y) = (0.0f32, 0.0f32);
        let (mut speed, mut water, mut sediment) = (1.0f32, 1.0f32, 0.0f32);
        let mut left_map = false;
        for _ in 0..p.lifetime {
            let (height, gradient_x, gradient_y) = ground.sample(x, y);
            let cell_x = ((x + 0.5) as i32).min(n as i32 - 1);
            let cell_y = ((y + 0.5) as i32).min(n as i32 - 1);
            flow[cell_y as usize * n + cell_x as usize] += water;

            direction_x = direction_x * inertia - gradient_x * (1.0 - inertia);
            direction_y = direction_y * inertia - gradient_y * (1.0 - inertia);
            let length = (direction_x * direction_x + direction_y * direction_y).sqrt();
            if length < 1e-9 {
                let angle = rng.next_f32() * std::f32::consts::TAU;
                direction_x = angle.cos();
                direction_y = angle.sin();
            } else {
                direction_x /= length;
                direction_y /= length;
            }
            let (new_x, new_y) = (x + direction_x, y + direction_y);
            if new_x < 0.0 || new_y < 0.0 || new_x >= edge || new_y >= edge {
                left_map = true;
                break;
            }
            let (new_height, _, _) = ground.sample(new_x, new_y);
            // Rounding noise on flat ground is no slope.
            let raw_delta = new_height - height;
            let delta = if raw_delta.abs() < FLAT_EPSILON_M { 0.0 } else { raw_delta };
            let capacity = (-delta).max(MIN_SLOPE_M) * speed * water * p.capacity.max(0.0);
            if sediment > capacity || delta > 0.0 {
                let amount = if delta > 0.0 { delta.min(sediment) } else { (sediment - capacity) * deposit };
                sediment -= ground.deposit(x, y, amount);
            } else {
                let amount = ((capacity - sediment) * erode).min(-delta);
                sediment += brush.erode(&mut ground, cell_x, cell_y, amount);
            }
            speed = (speed * speed - delta * GRAVITY).max(0.0).sqrt();
            water *= 1.0 - evaporation;
            (x, y) = (new_x, new_y);
            if water < MIN_WATER {
                break;
            }
        }
        if !left_map {
            sediment -= ground.deposit(x, y, sediment);
        }
        lost += sediment as f64;
    }
    progress.store(1000, Ordering::Relaxed);
    let result = ErosionResult { heights: ground.heights, flow, sediment: ground.loose, ..Default::default() };
    Ok((result, lost))
}

/// Runs the droplets on `inputs.heights` (metres), deterministically from `inputs.seed`. `ErosionResult`: `heights`,
/// `flow` (how many droplets crossed each cell, raw), `sediment` (the loose layer in metres after the run: droplets drop
/// into it and take from it first).
pub fn run(inputs: &GridInputs, p: &Droplet, progress: &Progress) -> Result<ErosionResult, String> {
    simulate(inputs, p, progress).map(|(result, _)| result)
}

/// The mode's settings panel.
pub fn ui(ui: &mut eframe::egui::Ui, p: &mut Droplet) {
    let d = Droplet::default();
    crate::param(ui, "droplet/density", "droplets per cell", "How many droplets run, per cell of the grid: 0.1 is one droplet for every ten cells. More carves more and deeper gullies but takes proportionally longer; a terrain of a few hundred metres is cut right through above about 1.", &mut p.density, d.density, 0.0..=4.0, 0.005, "");
    crate::param(ui, "droplet/lifetime", "lifetime", "The most steps (one cell each) a droplet takes before it settles. Longer lets gullies run further downhill.", &mut p.lifetime, d.lifetime, 1..=500, 1.0, "");
    crate::param(ui, "droplet/inertia", "inertia", "How much a droplet keeps its direction against the slope, 0 to 1. Low follows the steepest way down and cuts straight gullies; high makes it wander and smooths them.", &mut p.inertia, d.inertia, 0.0..=1.0, 0.005, "");
    crate::param(ui, "droplet/capacity", "capacity", "The sediment a droplet can carry per unit of speed, slope and water. Higher lets it carry, and so cut, more.", &mut p.capacity, d.capacity, 0.0..=50.0, 0.05, "");
    crate::param(ui, "droplet/erode", "erode", "How quickly a droplet picks sediment up while it carries less than it could, 0 to 1. Higher cuts deeper per droplet.", &mut p.erode, d.erode, 0.0..=1.0, 0.005, "");
    crate::param(ui, "droplet/deposit", "deposit", "How quickly a droplet drops sediment while it carries more than it could, 0 to 1. Higher builds fans and banks sooner.", &mut p.deposit, d.deposit, 0.0..=1.0, 0.005, "");
    crate::param(ui, "droplet/evaporation", "evaporation", "The share of its water a droplet loses per step, 0 to 1. Higher makes it carry less and stop sooner.", &mut p.evaporation, d.evaporation, 0.0..=1.0, 0.001, "");
    crate::param(ui, "droplet/radius_m", "radius", "The radius a droplet erodes over, in metres (at least one cell). Wider rounds the channels and makes them shallower; small cuts sharp, narrow gullies.", &mut p.radius_m, d.radius_m, 0.0..=100.0, 0.1, " m");
    ui.weak("Reads Hardness (resists cutting), Mask (where it acts), Rain (where droplets are born) and Sediment (loose ground cuts first).");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    fn progress() -> Progress {
        Arc::new(AtomicU32::new(0))
    }

    /// A slope falling along +y with a bump in the middle, 1 m cells.
    fn ramp_with_bump(n: usize) -> Vec<f32> {
        let centre = n as f32 / 2.0;
        (0..n * n)
            .map(|k| {
                let (x, y) = ((k % n) as f32, (k / n) as f32);
                let bump = 6.0 * (-((x - centre).powi(2) + (y - centre).powi(2)) / 60.0).exp();
                40.0 - 0.25 * y + bump
            })
            .collect()
    }

    /// The default droplets, `thousands` thousand of them on an `n` x `n` grid.
    fn settings(thousands: u32, n: usize) -> Droplet {
        Droplet { density: thousands as f32 * 1000.0 / (n * n) as f32, ..Droplet::default() }
    }

    fn total(heights: &[f32]) -> f64 {
        heights.iter().map(|h| *h as f64).sum()
    }

    fn change(a: &[f32], b: &[f32]) -> f64 {
        a.iter().zip(b).map(|(x, y)| (x - y).abs() as f64).sum()
    }

    #[test]
    fn flat_terrain_is_unchanged() {
        let n = 64;
        let heights = vec![12.0f32; n * n];
        let out = run(&GridInputs::new(&heights, n, 1.0), &settings(5, n), &progress()).unwrap();
        assert_eq!(out.heights, heights);
    }

    #[test]
    fn bump_erodes_and_a_channel_forms() {
        let n = 128;
        let heights = ramp_with_bump(n);
        let inputs = GridInputs::new(&heights, n, 1.0);
        let (out, lost) = simulate(&inputs, &settings(40, n), &progress()).unwrap();
        let centre = n / 2 * n + n / 2;
        assert!(out.heights[centre] < heights[centre] - 0.05, "the bump got lower");
        let carved = (0..n * n).filter(|k| out.heights[*k] < heights[*k] - 0.02).count();
        assert!(carved > 200, "channels were carved: {carved} cells lower");
        let change_in_sum = total(&out.heights) - total(&heights);
        assert!(lost > 1.0, "sediment left the map: {lost}");
        assert!((change_in_sum + lost).abs() < 0.01 * lost, "the sum changed by {change_in_sum}, sediment lost {lost}");
        assert!(out.flow.iter().sum::<f32>() > 0.0);
    }

    #[test]
    fn mask_zero_changes_nothing() {
        let n = 96;
        let heights = ramp_with_bump(n);
        let mask = vec![0.0f32; n * n];
        let mut inputs = GridInputs::new(&heights, n, 1.0);
        inputs.mask = Some(&mask);
        let out = run(&inputs, &settings(20, n), &progress()).unwrap();
        assert_eq!(out.heights, heights);
        assert!(out.sediment.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn hardness_resists() {
        let n = 96;
        let heights = ramp_with_bump(n);
        let hard = vec![1.0f32; n * n];
        let soft = run(&GridInputs::new(&heights, n, 1.0), &settings(20, n), &progress()).unwrap();
        let mut inputs = GridInputs::new(&heights, n, 1.0);
        inputs.hardness = Some(&hard);
        let resisted = run(&inputs, &settings(20, n), &progress()).unwrap();
        let (soft_change, hard_change) = (change(&heights, &soft.heights), change(&heights, &resisted.heights));
        assert!(hard_change < 0.4 * soft_change, "hard {hard_change} against soft {soft_change}");
    }

    #[test]
    fn deterministic_per_seed() {
        let n = 64;
        let heights = ramp_with_bump(n);
        let mut inputs = GridInputs::new(&heights, n, 1.0);
        inputs.seed = 7;
        let a = run(&inputs, &settings(10, n), &progress()).unwrap();
        let b = run(&inputs, &settings(10, n), &progress()).unwrap();
        assert_eq!(a.heights, b.heights);
        assert_eq!(a.flow, b.flow);
        inputs.seed = 8;
        assert_ne!(a.heights, run(&inputs, &settings(10, n), &progress()).unwrap().heights);
    }

    #[test]
    fn rain_map_steers_the_births() {
        let n = 96;
        let heights: Vec<f32> = (0..n * n).map(|k| 60.0 - 0.3 * (k / n) as f32).collect();
        let rain: Vec<f32> = (0..n * n).map(|k| if k % n < n / 2 { 1.0 } else { 0.0 }).collect();
        let mut inputs = GridInputs::new(&heights, n, 1.0);
        inputs.rain = Some(&rain);
        let out = run(&inputs, &settings(10, n), &progress()).unwrap();
        let left: f32 = (0..n * n).filter(|k| k % n < n / 2).map(|k| out.flow[k]).sum();
        let all: f32 = out.flow.iter().sum();
        assert!(left > 0.95 * all, "{left} of {all} in the rainy half");
    }

    #[test]
    fn loose_layer_goes_first_and_stays_positive() {
        let n = 96;
        let heights = ramp_with_bump(n);
        let loose = vec![100.0f32; n * n];
        let bedrock_before: Vec<f32> = heights.iter().zip(&loose).map(|(h, s)| h - s).collect();
        let mut inputs = GridInputs::new(&heights, n, 1.0);
        inputs.sediment = Some(&loose);
        let out = run(&inputs, &settings(2, n), &progress()).unwrap();
        assert!(out.sediment.iter().all(|s| *s >= 0.0));
        assert!(out.sediment.iter().zip(&loose).any(|(after, before)| *after < before - 0.01), "the loose layer was eroded");
        for k in 0..n * n {
            let bedrock_after = out.heights[k] - out.sediment[k];
            assert!((bedrock_after - bedrock_before[k]).abs() < 0.02, "cell {k}: bedrock {bedrock_before_k} to {bedrock_after} while {} m of loose ground remained", out.sediment[k], bedrock_before_k = bedrock_before[k]);
        }
        let bare = run(&GridInputs::new(&heights, n, 1.0), &settings(20, n), &progress()).unwrap();
        assert!(change(&heights, &bare.heights) > 0.0);
    }

    #[test]
    #[ignore]
    fn timing() {
        let n = 1024;
        let centre = n as f32 / 2.0;
        let heights: Vec<f32> = (0..n * n)
            .map(|k| {
                let (x, y) = ((k % n) as f32, (k / n) as f32);
                200.0 - 0.1 * y + 30.0 * ((x * 0.013).sin() * (y * 0.017).cos()) + 20.0 * (-((x - centre).powi(2) + (y - centre).powi(2)) / 40000.0).exp()
            })
            .collect();
        let start = std::time::Instant::now();
        let out = run(&GridInputs::new(&heights, n, 1.0), &Droplet::default(), &progress()).unwrap();
        println!("200k droplets x 60 steps at 1024 x 1024: {:?}", start.elapsed());
        assert_eq!(out.heights.len(), n * n);
    }

    /// A mountainous terrain of `n` x `n` samples, 400 m of relief over about 2 km (4 m cells at 512).
    fn mountains(n: usize) -> Vec<f32> {
        (0..n * n)
            .map(|k| {
                let (x, y) = ((k % n) as f32 / n as f32, (k / n) as f32 / n as f32);
                let mut h = 0.0;
                let (mut amplitude, mut frequency) = (1.0, 2.0);
                for octave in 0..6 {
                    h += amplitude * ((frequency * 6.28 * x + octave as f32).sin() * (frequency * 6.28 * y * 1.3 + 2.0 * octave as f32).cos());
                    amplitude *= 0.5;
                    frequency *= 2.1;
                }
                h * 120.0
            })
            .collect()
    }

    /// Prints how much the default droplets change a mountain terrain: `cargo test --release droplet_calibration --
    /// --ignored --nocapture`.
    #[test]
    #[ignore]
    fn droplet_calibration() {
        let n = 512;
        let terrain = mountains(n);
        let (lo, hi) = terrain.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        eprintln!("terrain {lo:.0} .. {hi:.0} m");
        for (name, p) in [("default 0.1", Droplet::default()), ("0.4", Droplet { density: 0.4, ..Default::default() }), ("1.5", Droplet { density: 1.5, ..Default::default() })] {
            let inputs = GridInputs::new(&terrain, n, 3.9);
            let r = run(&inputs, &p, &Default::default()).unwrap();
            let mut change: Vec<f32> = r.heights.iter().zip(&terrain).map(|(a, b)| a - b).collect();
            let sum: f64 = change.iter().map(|c| *c as f64).sum();
            change.sort_by(|a, b| a.total_cmp(b));
            let at = |f: f32| change[((change.len() - 1) as f32 * f) as usize];
            eprintln!("{name}: change p0 {:.1} p1 {:.2} p50 {:.3} p99 {:.2} p100 {:.1} m, mean {:.4} m", at(0.0), at(0.01), at(0.5), at(0.99), at(1.0), sum / change.len() as f64);
        }
    }
}
