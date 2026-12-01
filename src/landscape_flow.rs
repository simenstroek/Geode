//! Flow: fills the sinks of a terrain so water always has a way out, and works out how much water gathers in each cell.
//! The drainage is shared between several downhill neighbours (multiple flow direction), which gives smoother channels
//! than a single steepest path. A river and moisture mask on its own, and the base the stream power and coast code reuse.
//!
//! The node is an Erosion node of kind `Flow`, shown as its own node. Outputs: Height (sinks filled), Flow, Water (the
//! depth of the lakes the filling made).
//!
//! The fill is the priority flood with epsilon of Barnes, Lehman and Mulla (2014, "Priority-flood: an optimal
//! depression-filling and watershed-labeling algorithm"); the accumulation is multiple flow direction in the manner of
//! Freeman (1991) and Quinn et al. (1991). Every cell on the border of the grid is an outlet: water leaves the map there.

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::Ordering;

/// The Flow node's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FlowFill {
    /// Raise the sinks to the level they spill over at (a lake), so every cell drains. Off: water collects in the sinks.
    pub fill_sinks: bool,
    /// Lakes shallower than this are not kept, in metres: the terrain there is left as it was.
    pub min_lake_m: f32,
    /// How much the flow spreads over the downhill neighbours: 1 shares it widely, higher follows the steepest slope.
    pub focus: f32,
}

impl Default for FlowFill {
    fn default() -> Self {
        FlowFill { fill_sinks: true, min_lake_m: 0.0, focus: 2.0 }
    }
}

/// The receiver of an outlet cell (a border cell): it drains out of the map.
pub(crate) const NO_RECEIVER: u32 = u32::MAX;

/// The eight neighbours as (dx, dy, distance in cells).
const NEIGHBOURS: [(i32, i32, f32); 8] = [
    (-1, -1, std::f32::consts::SQRT_2),
    (0, -1, 1.0),
    (1, -1, std::f32::consts::SQRT_2),
    (-1, 0, 1.0),
    (1, 0, 1.0),
    (-1, 1, std::f32::consts::SQRT_2),
    (0, 1, 1.0),
    (1, 1, std::f32::consts::SQRT_2),
];

/// True when the cell lies on the border of the `n` x `n` grid.
pub(crate) fn is_border(i: usize, n: usize) -> bool {
    let (x, y) = (i % n, i / n);
    x == 0 || y == 0 || x + 1 == n || y + 1 == n
}

/// Maps a height to an integer that orders the same way, so the fill works on integer keys and "one epsilon higher" is
/// the next representable height.
fn to_key(h: f32) -> u32 {
    let h = if h.is_nan() { 0.0 } else { h };
    let bits = h.to_bits();
    if bits >> 31 != 0 { !bits } else { bits | 0x8000_0000 }
}

fn from_key(key: u32) -> f32 {
    if key >> 31 != 0 { f32::from_bits(key & 0x7FFF_FFFF) } else { f32::from_bits(!key) }
}

/// A terrain with its sinks filled, and the order the fill visited the cells in.
pub(crate) struct Flooded {
    /// The filled heights in metres. Every cell that is not on the border is strictly higher than at least one neighbour,
    /// so every cell has a way downhill. A cell is raised by the smallest step the `f32` height allows above the cell it
    /// spills to (about 1e-5 m at 100 m), so a flat lake is a very slightly tilted surface and its cell count does not
    /// matter.
    pub filled: Vec<f32>,
    /// Every cell, lowest filled height first. A cell always comes after the neighbours it drains to, so the reverse is an
    /// order in which every cell comes before the cells it drains into.
    pub order: Vec<u32>,
}

/// Fills the sinks of `heights` (`n` x `n`, row-major) with the priority flood with epsilon, with the border as outlets.
pub(crate) fn flood(heights: &[f32], n: usize) -> Flooded {
    let cells = n * n;
    let mut keys: Vec<u32> = heights.iter().map(|&h| to_key(h)).collect();
    let mut queued = vec![false; cells];
    let mut heap: BinaryHeap<Reverse<u64>> = BinaryHeap::with_capacity(4 * n + 16);
    for i in (0..cells).filter(|&i| is_border(i, n)) {
        queued[i] = true;
        heap.push(Reverse(((keys[i] as u64) << 32) | i as u64));
    }
    let mut order = Vec::with_capacity(cells);
    while let Some(Reverse(packed)) = heap.pop() {
        let cell = (packed & 0xFFFF_FFFF) as usize;
        let key = (packed >> 32) as u32;
        order.push(cell as u32);
        let (x, y) = ((cell % n) as i32, (cell / n) as i32);
        for (dx, dy, _) in NEIGHBOURS {
            let (nx, ny) = (x + dx, y + dy);
            if nx < 0 || ny < 0 || nx >= n as i32 || ny >= n as i32 {
                continue;
            }
            let neighbour = ny as usize * n + nx as usize;
            if queued[neighbour] {
                continue;
            }
            queued[neighbour] = true;
            if keys[neighbour] <= key {
                keys[neighbour] = key.saturating_add(1);
            }
            heap.push(Reverse(((keys[neighbour] as u64) << 32) | neighbour as u64));
        }
    }
    Flooded { filled: keys.into_iter().map(from_key).collect(), order }
}

/// The steepest-descent neighbour of every cell (eight directions, slope = drop / distance), as a cell index;
/// `NO_RECEIVER` for the border. On a filled surface every other cell has one.
pub(crate) fn receivers(filled: &[f32], n: usize, cell_m: f32) -> Vec<u32> {
    let mut out = vec![NO_RECEIVER; n * n];
    out.par_chunks_mut(n).enumerate().for_each(|(y, row)| {
        if y == 0 || y + 1 == n {
            return;
        }
        for x in 1..n - 1 {
            let cell = y * n + x;
            let mut best = 0.0f32;
            for (dx, dy, distance) in NEIGHBOURS {
                let neighbour = (y as i32 + dy) as usize * n + (x as i32 + dx) as usize;
                let slope = (filled[cell] - filled[neighbour]) / (cell_m * distance);
                if slope > best {
                    best = slope;
                    row[x] = neighbour as u32;
                }
            }
        }
    });
    out
}

/// Adds every cell's amount to the cell it drains to, upstream first, so a cell holds its own amount plus all that
/// arrives from above. `order` is `Flooded::order` (lowest first); `amounts` is what each cell starts with.
pub(crate) fn drainage_area(order: &[u32], receivers: &[u32], mut amounts: Vec<f32>) -> Vec<f32> {
    for &cell in order.iter().rev() {
        let receiver = receivers[cell as usize];
        if receiver != NO_RECEIVER {
            amounts[receiver as usize] += amounts[cell as usize];
        }
    }
    amounts
}

/// Multiple flow direction: every cell passes its water on to all strictly lower neighbours of the filled surface, in
/// proportion to `slope^focus`. `water` is what each cell starts with (its rain). The result is the water that went
/// through each cell, itself included; border cells keep what reaches them.
pub(crate) fn accumulate(filled: &[f32], n: usize, cell_m: f32, order: &[u32], mut water: Vec<f32>, focus: f32) -> Vec<f32> {
    let focus = if focus.is_finite() { focus.max(0.0) } else { 1.0 };
    for &cell in order.iter().rev() {
        let cell = cell as usize;
        if is_border(cell, n) {
            continue;
        }
        let (x, y) = (cell % n, cell / n);
        let mut slopes = [0.0f32; 8];
        let mut targets = [0usize; 8];
        let mut count = 0;
        let mut steepest = 0.0f32;
        for (dx, dy, distance) in NEIGHBOURS {
            let neighbour = (y as i32 + dy) as usize * n + (x as i32 + dx) as usize;
            let slope = (filled[cell] - filled[neighbour]) / (cell_m * distance);
            if slope > 0.0 {
                slopes[count] = slope;
                targets[count] = neighbour;
                steepest = steepest.max(slope);
                count += 1;
            }
        }
        if count == 0 {
            continue;
        }
        let mut total = 0.0f32;
        for slope in &mut slopes[..count] {
            *slope = if focus == 1.0 { *slope } else { (*slope / steepest).powf(focus) };
            total += *slope;
        }
        let share = water[cell] / total;
        for k in 0..count {
            water[targets[k]] += share * slopes[k];
        }
    }
    water
}

/// The rain of every cell as a vector (1 where there is no map).
pub(crate) fn rain_map(inputs: &GridInputs) -> Vec<f32> {
    (0..inputs.n * inputs.n).map(|i| inputs.rain_at(i)).collect()
}

/// Fills sinks (priority flood) and accumulates the drainage. `ErosionResult`: `heights` the filled terrain (metres),
/// `flow` the drainage per cell in cells of rain (a cell's own rain counts; raw: the node's output is `ln(1 + 100 f)`
/// scaled by its 99th percentile, like the water simulation's flow map), `water` the lake depths in metres.
///
/// The drainage always follows the fully filled surface, so all the rain reaches the border whatever `min_lake_m` is.
pub fn run(inputs: &GridInputs, p: &FlowFill, progress: &Progress) -> Result<ErosionResult, String> {
    let n = inputs.n;
    if inputs.heights.len() != n * n {
        return Err(format!("The height grid has {} samples, expected {} x {}.", inputs.heights.len(), n, n));
    }
    progress.store(0, Ordering::Relaxed);
    let flooded = flood(inputs.heights, n);
    progress.store(600, Ordering::Relaxed);
    let flow = accumulate(&flooded.filled, n, inputs.cell_m, &flooded.order, rain_map(inputs), p.focus);
    progress.store(900, Ordering::Relaxed);

    let cells = n * n;
    let mut heights = inputs.heights.to_vec();
    let mut water = vec![0.0; cells];
    if p.fill_sinks {
        let min_lake = p.min_lake_m.max(0.0);
        for i in 0..cells {
            let depth = flooded.filled[i] - inputs.heights[i];
            if depth > 0.0 && depth >= min_lake {
                heights[i] = flooded.filled[i];
                water[i] = depth;
            }
        }
    }
    progress.store(1000, Ordering::Relaxed);
    Ok(ErosionResult { heights, flow, water, ..Default::default() })
}

/// The node's settings panel.
pub fn ui(ui: &mut eframe::egui::Ui, p: &mut FlowFill) {
    let d = FlowFill::default();
    crate::param_bool(ui, "flow_fill/fill_sinks", "fill sinks", "Raise every sink to the level it spills over at, so the terrain has lakes instead of pits and every cell drains. Off: the Height output is the input unchanged (the flow is still worked out on the filled surface).", &mut p.fill_sinks, d.fill_sinks);
    crate::param(ui, "flow_fill/min_lake_m", "min lake depth", "Lakes shallower than this, in metres, are not kept: the terrain there is left as it was, and the Water output is 0. The flow still runs through them.", &mut p.min_lake_m, d.min_lake_m, 0.0..=1000.0, 0.05, " m");
    crate::param(ui, "flow_fill/focus", "focus", "How the water of a cell is shared between its lower neighbours, in proportion to slope to this power. 1 spreads it widely (broad, soft channels); higher values follow the steepest slope (thin, sharp rivers).", &mut p.focus, d.focus, 0.1..=16.0, 0.05, "");
    ui.weak("Outputs: Height with the sinks filled, Flow (the drainage), Water (the depth of the lakes).");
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

    /// Smooth value noise at one frequency, 0..1.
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

    fn run_flow(heights: &[f32], n: usize, rain: Option<&[f32]>, p: &FlowFill) -> ErosionResult {
        let mut inputs = GridInputs::new(heights, n, 2.0);
        inputs.rain = rain;
        run(&inputs, p, &progress()).unwrap()
    }

    fn border_total(flow: &[f32], n: usize) -> f64 {
        (0..n * n).filter(|&i| is_border(i, n)).map(|i| flow[i] as f64).sum()
    }

    #[test]
    fn bowl_fills_to_spill_level() {
        let n = 33;
        let mut h = vec![8.0f32; n * n];
        for i in 0..n * n {
            if is_border(i, n) {
                h[i] = 10.0;
            }
        }
        h[16 * n] = 2.0;
        for y in 14..19 {
            for x in 14..19 {
                h[y * n + x] = 0.0;
            }
        }
        let r = run_flow(&h, n, None, &FlowFill::default());
        for y in 14..19 {
            for x in 14..19 {
                let i = y * n + x;
                assert!((r.heights[i] - 8.0).abs() < 1e-2, "filled to {}", r.heights[i]);
                assert!((r.water[i] - (r.heights[i] - h[i])).abs() < 1e-6);
                assert!(r.water[i] > 7.9);
            }
        }
        assert!(r.water[3 * n + 3] < 1e-2, "the plateau is no lake");
    }

    #[test]
    fn tilted_plane_conserves_rain() {
        let n = 33;
        let h: Vec<f32> = (0..n * n).map(|i| (i / n) as f32 * 1.0 + 3.0).collect();
        let r = run_flow(&h, n, None, &FlowFill::default());
        let mut previous = 0.0;
        for y in (1..n - 1).rev() {
            let value = r.flow[y * n + n / 2];
            assert!(value >= previous, "row {y}: {value} < {previous}");
            previous = value;
        }
        let total = border_total(&r.flow, n);
        assert!((total - (n * n) as f64).abs() < 1e-2 * n as f64, "total {total}");

        let rain: Vec<f32> = (0..n * n).map(|i| 0.5 + (i % 5) as f32 * 0.25).collect();
        let r = run_flow(&h, n, Some(&rain), &FlowFill::default());
        let expected: f64 = rain.iter().map(|&v| v as f64).sum();
        assert!((border_total(&r.flow, n) - expected).abs() < 1e-3 * expected);

        let doubled = vec![2.0f32; n * n];
        let r = run_flow(&h, n, Some(&doubled), &FlowFill::default());
        assert!((border_total(&r.flow, n) - 2.0 * (n * n) as f64).abs() < 1e-2 * n as f64);
    }

    #[test]
    fn valley_collects_along_its_centre() {
        let n = 65;
        let c = n as i32 / 2;
        let h: Vec<f32> = (0..n * n).map(|i| ((i % n) as i32 - c).abs() as f32 * 1.0 + (i / n) as f32 * 0.2).collect();
        let r = run_flow(&h, n, None, &FlowFill::default());
        let y = n / 3;
        let centre = r.flow[y * n + c as usize];
        let side = r.flow[y * n + c as usize + 8];
        assert!(centre > 5.0 * side, "centre {centre}, side {side}");
    }

    #[test]
    fn fill_off_keeps_heights() {
        let n = 64;
        let h = noise_terrain(n, 50.0);
        let r = run_flow(&h, n, None, &FlowFill { fill_sinks: false, ..Default::default() });
        assert_eq!(r.heights, h);
        assert!(r.water.iter().all(|&w| w == 0.0));
        assert!(r.flow.iter().any(|&f| f > 1.0));
    }

    #[test]
    fn shallow_lake_is_routed_but_not_kept() {
        let n = 33;
        let mut h = vec![8.0f32; n * n];
        for i in 0..n * n {
            if is_border(i, n) {
                h[i] = 10.0;
            }
        }
        h[16 * n] = 2.0;
        h[16 * n + 16] = 7.5;
        let kept = run_flow(&h, n, None, &FlowFill { min_lake_m: 0.4, ..Default::default() });
        assert!(kept.water[16 * n + 16] > 0.4);
        let dropped = run_flow(&h, n, None, &FlowFill { min_lake_m: 1.0, ..Default::default() });
        assert_eq!(dropped.heights[16 * n + 16], 7.5);
        assert_eq!(dropped.water[16 * n + 16], 0.0);
        assert!(dropped.flow[16 * n + 16] >= 1.0);
        let total = border_total(&dropped.flow, n);
        assert!((total - (n * n) as f64).abs() < 1e-2 * n as f64, "total {total}");
    }

    #[test]
    fn deterministic_and_focus_spreads() {
        let n = 65;
        let h = noise_terrain(n, 80.0);
        let a = run_flow(&h, n, None, &FlowFill::default());
        let b = run_flow(&h, n, None, &FlowFill::default());
        assert_eq!(a.heights, b.heights);
        assert_eq!(a.flow, b.flow);

        let c = n as f32 / 2.0;
        let cone: Vec<f32> = (0..n * n).map(|i| 100.0 - (((i % n) as f32 - c).powi(2) + ((i / n) as f32 - c).powi(2)).sqrt()).collect();
        let mut source = vec![0.0f32; n * n];
        source[(n / 2) * n + n / 2 + 3] = 1.0;
        let wet = |focus: f32| run_flow(&cone, n, Some(&source), &FlowFill { focus, ..Default::default() }).flow.iter().filter(|&&f| f > 0.0).count();
        let (wide, narrow) = (wet(1.0), wet(8.0));
        assert!(wide > narrow, "focus 1: {wide} cells, focus 8: {narrow}");
    }

    #[test]
    #[ignore = "timing"]
    fn timing() {
        for n in [1024usize, 2048] {
            let h = noise_terrain(n, 300.0);
            let start = std::time::Instant::now();
            let r = run_flow(&h, n, None, &FlowFill::default());
            println!("flow {n} x {n}: {:?} (flow max {})", start.elapsed(), r.flow.iter().cloned().fold(0.0, f32::max));
        }
    }
}
