//! Strata: layered rock as a hardness map. Hard and soft layers stacked by height, tilted (dip) and bent by noise, so
//! erosion that reads the map carves ledges, mesas and stepped canyon walls.
//!
//! The node is an Erosion node of kind `Strata` (see `landscape_erosion`), shown as its own node. Its one output is the
//! hardness map, 0 (soft) to 1 (hard).

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};
use rayon::prelude::*;
use std::sync::atomic::Ordering;

/// The Strata node's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Strata {
    /// The thickness of one hard layer and the soft one under it together, in metres.
    pub layer_m: f32,
    /// The share of each layer that is hard, 0 to 1.
    pub hard_share: f32,
    /// How steeply the layers tilt, in degrees (0: level).
    pub dip_deg: f32,
    /// The direction the layers fall towards when tilted, degrees counter-clockwise from east.
    pub dip_dir_deg: f32,
    /// How far noise bends the layers up and down, in metres.
    pub warp_m: f32,
    /// The size of the bends, in metres.
    pub warp_scale_m: f32,
    /// How sharp the change from hard to soft is: 0 smooth, 1 a step.
    pub sharpness: f32,
}

impl Default for Strata {
    fn default() -> Self {
        Strata { layer_m: 30.0, hard_share: 0.5, dip_deg: 0.0, dip_dir_deg: 0.0, warp_m: 8.0, warp_scale_m: 500.0, sharpness: 0.8 }
    }
}

/// A hash of an integer lattice point and a seed, in 0..1.
fn lattice(seed: u32, x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// Smooth value noise at (x, y), in -1..1.
fn value_noise(seed: u32, x: f32, y: f32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (ux, uy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let (ix, iy) = (x0 as i32, y0 as i32);
    let a = lattice(seed, ix, iy);
    let b = lattice(seed, ix + 1, iy);
    let c = lattice(seed, ix, iy + 1);
    let d = lattice(seed, ix + 1, iy + 1);
    let top = a + (b - a) * ux;
    let bottom = c + (d - c) * ux;
    (top + (bottom - top) * uy) * 2.0 - 1.0
}

/// Four octaves of value noise, scaled to stay within -1..1.
fn fbm(seed: u32, x: f32, y: f32) -> f32 {
    let mut sum = 0.0;
    let mut amplitude = 1.0;
    let mut total = 0.0;
    let mut frequency = 1.0;
    for octave in 0..4u32 {
        // The offsets keep the octaves' lattices from lining up.
        sum += amplitude * value_noise(seed.wrapping_add(octave.wrapping_mul(0x51ED_270B)), x * frequency + octave as f32 * 17.3, y * frequency - octave as f32 * 9.1);
        total += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    sum / total
}

/// The hardness (0 to 1) at `phase` (0 to 1, the position inside one layer): hard from 0 up to `hard_share`, with each
/// edge a smooth ramp of half-width `half_width` (in phase units; 0 is a step).
fn layer_hardness(phase: f32, hard_share: f32, half_width: f32) -> f32 {
    if hard_share >= 1.0 {
        return 1.0;
    }
    if hard_share <= 0.0 {
        return 0.0;
    }
    // The signed distance to the nearest edge, positive inside the hard part.
    let depth = if phase < hard_share { phase.min(hard_share - phase) } else { -(phase - hard_share).min(1.0 - phase) };
    if half_width <= 0.0 {
        return if depth >= 0.0 { 1.0 } else { 0.0 };
    }
    let t = (0.5 + depth / (2.0 * half_width)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The hardness map of `inputs.heights` (metres): the layer a point lies in follows its height, plus the dip across the
/// terrain and the warp. `ErosionResult::heights` holds the map (0 to 1), not heights.
pub fn run(inputs: &GridInputs, p: &Strata, progress: &Progress) -> Result<ErosionResult, String> {
    let n = inputs.n;
    if n == 0 || inputs.heights.len() != n * n {
        return Err("Strata: the height grid does not match its size.".to_string());
    }
    let layer_m = p.layer_m.max(0.01);
    let hard_share = p.hard_share.clamp(0.0, 1.0);
    let tilt = p.dip_deg.clamp(0.0, 89.0).to_radians().tan();
    let direction = p.dip_dir_deg.to_radians();
    let (slope_x, slope_y) = (tilt * direction.cos(), tilt * direction.sin());
    let warp_scale = p.warp_scale_m.max(0.01);
    let half_width = (1.0 - p.sharpness.clamp(0.0, 1.0)) * 0.5;
    let seed = inputs.seed;
    let cell_m = inputs.cell_m;
    let mut heights = vec![0.0f32; n * n];
    heights.par_chunks_mut(n).enumerate().for_each(|(j, row)| {
        let y = j as f32 * cell_m;
        for (i, out) in row.iter_mut().enumerate() {
            let x = i as f32 * cell_m;
            let mut s = inputs.heights[j * n + i] + slope_x * x + slope_y * y;
            if p.warp_m != 0.0 {
                s += p.warp_m * fbm(seed, x / warp_scale, y / warp_scale);
            }
            let layers = s / layer_m;
            let phase = layers - layers.floor();
            *out = layer_hardness(phase, hard_share, half_width);
        }
    });
    progress.store(1000, Ordering::Relaxed);
    Ok(ErosionResult { heights, ..Default::default() })
}

/// The node's settings panel.
pub fn ui(ui: &mut eframe::egui::Ui, p: &mut Strata) {
    let d = Strata::default();
    crate::param(ui, "strata/layer_m", "layer", "The thickness of one hard layer and the soft one under it together, in metres. Smaller gives more, thinner bands.", &mut p.layer_m, d.layer_m, 0.5..=500.0, 0.5, " m");
    crate::param(ui, "strata/hard_share", "hard share", "The share of each layer that is hard rock, 0 to 1. More makes wider ledges and thinner soft bands.", &mut p.hard_share, d.hard_share, 0.0..=1.0, 0.005, "");
    crate::param(ui, "strata/dip_deg", "dip", "How steeply the layers tilt, in degrees (0 is level). Tilted layers cut across the contour lines, so ledges climb the slopes.", &mut p.dip_deg, d.dip_deg, 0.0..=60.0, 0.1, "°");
    crate::param(ui, "strata/dip_dir_deg", "dip direction", "The direction the layers fall towards when tilted, in degrees counter-clockwise from east (the +x side of the terrain). Only matters when the dip is above 0.", &mut p.dip_dir_deg, d.dip_dir_deg, f32::NEG_INFINITY..=f32::INFINITY, 1.0, "°");
    crate::param(ui, "strata/warp_m", "warp", "How far noise bends the layers up and down, in metres. 0 keeps them perfectly regular; more makes them wander like folded rock.", &mut p.warp_m, d.warp_m, 0.0..=200.0, 0.2, " m");
    crate::param(ui, "strata/warp_scale_m", "warp scale", "The size of the bends, in metres: larger gives long, gentle undulations, smaller gives tight wrinkles.", &mut p.warp_scale_m, d.warp_scale_m, 1.0..=5000.0, 5.0, " m");
    crate::param(ui, "strata/sharpness", "sharpness", "How sharp the change from hard to soft is: 1 is a step between layers, 0 a smooth ramp across the whole layer.", &mut p.sharpness, d.sharpness, 0.0..=1.0, 0.005, "");
    ui.weak("Output: a hardness map (0 soft to 1 hard). Wire it into the Hardness pin of an Erosion node.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    fn progress() -> Progress {
        Arc::new(AtomicU32::new(0))
    }

    fn ramp(n: usize, rise_per_cell: f32) -> Vec<f32> {
        (0..n * n).map(|k| (k % n) as f32 * rise_per_cell).collect()
    }

    fn level(warp_m: f32) -> Strata {
        Strata { warp_m, sharpness: 1.0, ..Strata::default() }
    }

    fn map(heights: &[f32], n: usize, p: &Strata, seed: u32) -> Vec<f32> {
        let mut inputs = GridInputs::new(heights, n, 1.0);
        inputs.seed = seed;
        run(&inputs, p, &progress()).unwrap().heights
    }

    #[test]
    fn bands_are_layer_tall() {
        let n = 256;
        let heights = ramp(n, 0.7);
        let p = Strata { layer_m: 20.0, hard_share: 0.4, ..level(0.0) };
        let out = map(&heights, n, &p, 1);
        for k in 0..n * n {
            let phase = (heights[k] / 20.0).rem_euclid(1.0);
            if out[k] > 0.5 {
                assert!(phase < 0.4 + 1e-4, "hard cell at phase {phase}");
            } else {
                assert!(phase > 0.4 - 1e-4, "soft cell at phase {phase}");
            }
        }
    }

    #[test]
    fn hard_share_matches_setting() {
        let n = 512;
        let heights = ramp(n, 1.3);
        for share in [0.2f32, 0.5, 0.75] {
            let p = Strata { hard_share: share, ..level(0.0) };
            let out = map(&heights, n, &p, 1);
            let hard = out.iter().filter(|v| **v > 0.5).count() as f32 / out.len() as f32;
            assert!((hard - share).abs() < 0.03, "share {share}: got {hard}");
        }
    }

    #[test]
    fn dip_tilts_the_bands() {
        let n = 128;
        let flat = vec![10.0f32; n * n];
        let p = Strata { dip_deg: 10.0, dip_dir_deg: 0.0, layer_m: 10.0, hard_share: 0.5, ..level(0.0) };
        let tilted = map(&flat, n, &p, 1);
        let row = &tilted[0..n];
        assert!(row.iter().any(|v| *v > 0.5) && row.iter().any(|v| *v < 0.5), "dipping: one height is hard and soft along x");
        let level_map = map(&flat, n, &Strata { dip_deg: 0.0, ..p }, 1);
        assert!(level_map.iter().all(|v| *v == level_map[0]), "level: one height is one value");
    }

    #[test]
    fn sharpness_one_is_a_step_and_range_holds() {
        let n = 128;
        let heights = ramp(n, 0.9);
        let step = map(&heights, n, &Strata { warp_m: 5.0, sharpness: 1.0, ..Strata::default() }, 3);
        assert!(step.iter().all(|v| *v == 0.0 || *v == 1.0));
        for sharpness in [0.0, 0.3, 0.8] {
            let soft = map(&heights, n, &Strata { sharpness, ..Strata::default() }, 3);
            assert!(soft.iter().all(|v| (0.0..=1.0).contains(v)));
        }
        let ramped = map(&heights, n, &Strata { sharpness: 0.0, ..Strata::default() }, 3);
        assert!(ramped.iter().any(|v| *v > 0.05 && *v < 0.95));
    }

    #[test]
    fn deterministic_and_warp_bends() {
        let n = 128;
        let heights = ramp(n, 0.9);
        let p = Strata { warp_m: 10.0, warp_scale_m: 30.0, sharpness: 1.0, ..Strata::default() };
        let a = map(&heights, n, &p, 5);
        assert_eq!(a, map(&heights, n, &p, 5));
        assert_ne!(a, map(&heights, n, &p, 6));
        let plain = map(&heights, n, &Strata { warp_m: 0.0, ..p.clone() }, 5);
        assert_ne!(a, plain);
        let share = |m: &[f32]| m.iter().filter(|v| **v > 0.5).count() as f32 / m.len() as f32;
        assert!((share(&a) - share(&plain)).abs() < 0.06);
    }
}
