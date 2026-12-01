//! Coast: waves and the shore. Where the terrain meets the sea level, waves cut cliffs into the land (more where the
//! rock is soft and the shore is exposed to open water), and the material they free is carried out and laid down as a
//! beach and a gently sloping shelf under water. Also outputs how deep the sea is.
//!
//! The node is an Erosion node of kind `Coast`, shown as its own node. It reads `GridInputs::water_level_m` (the
//! Landscape's water level, in metres in the heights' datum; `None`: there is no sea and nothing happens), the hardness
//! (hard rock resists the waves) and the mask (where waves act).
//!
//! The sea is the cells at or below the water level that connect to the map's border through such cells; a pit inland is
//! not sea. Every iteration:
//!
//! 1. Exposure: for each shore cell, the share of 16 compass directions in which a ray over the sea runs `FETCH_CELLS`
//!    cells, or off the map, without meeting land.
//! 2. Cut: land within `surf_height_m` above the level that touches the sea is lowered by
//!    `wave_energy * exposure * (1 - 0.9 * hardness) * mask * RATE_M` metres, never below the level.
//! 3. Carry: what was cut is laid down on the sea floor around the cut cell, on cells less than `shelf_depth_m` below
//!    the level, weighted towards the shallows and the shore (linearly with depth and with distance).
//! 4. Relax: the material the waves laid down (the loose beach layer) slides down slopes steeper than `beach_slope_deg`.
//!    Rock is never moved by it, so the relaxing does not dissolve cliffs; only the cut does that.
//!
//! Only land from `surf_height_m` above the level and sea floor from `shelf_depth_m` below it take part, so everything
//! outside that band is returned unchanged. The volume is conserved apart from rounding.

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};
use rayon::prelude::*;
use std::sync::atomic::Ordering;

/// The Coast node's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Coast {
    /// Wave steps.
    pub iterations: u32,
    /// How strongly the waves cut, 0 to 1.
    pub wave_energy: f32,
    /// How far above the water level the waves reach, in metres (the height of the cliffs they undercut).
    pub surf_height_m: f32,
    /// How deep below the water level the waves move material, in metres (the depth of the shelf).
    pub shelf_depth_m: f32,
    /// The slope of the beach and the shelf, in degrees.
    pub beach_slope_deg: f32,
}

impl Default for Coast {
    fn default() -> Self {
        Coast { iterations: 60, wave_energy: 0.5, surf_height_m: 6.0, shelf_depth_m: 20.0, beach_slope_deg: 4.0 }
    }
}

/// The compass directions of the exposure rays.
const RAY_COUNT: usize = 16;
/// How far an exposure ray runs over water before the shore counts as open to the sea, in cells.
const FETCH_CELLS: i32 = 40;
/// The metres a fully exposed, fully soft shore cell is cut per iteration at wave energy 1. A straight shore (about a
/// third of the rays open) at the default energy of 0.5 is cut about 3 m over the default 60 iterations.
const RATE_M: f32 = 0.25;
/// How much of its cutting a fully hard cell still takes.
const HARD_ERODIBILITY: f32 = 0.1;
/// Relaxing steps per iteration.
const RELAX_PASSES: usize = 4;
/// The neighbours a slide goes to, as (dx, dy, distance in cells).
const NEIGHBOURS: [(i32, i32, f32); 8] = [(-1, 0, 1.0), (1, 0, 1.0), (0, -1, 1.0), (0, 1, 1.0), (-1, -1, std::f32::consts::SQRT_2), (1, -1, std::f32::consts::SQRT_2), (-1, 1, std::f32::consts::SQRT_2), (1, 1, std::f32::consts::SQRT_2)];

/// The cells at or below `level` that connect to the border through such cells.
fn sea_mask(heights: &[f32], n: usize, level: f32) -> Vec<bool> {
    let mut sea = vec![false; n * n];
    let mut stack: Vec<usize> = Vec::new();
    let seed = |i: usize, sea: &mut Vec<bool>, stack: &mut Vec<usize>| {
        if heights[i] <= level && !sea[i] {
            sea[i] = true;
            stack.push(i);
        }
    };
    for k in 0..n {
        seed(k, &mut sea, &mut stack);
        seed((n - 1) * n + k, &mut sea, &mut stack);
        seed(k * n, &mut sea, &mut stack);
        seed(k * n + n - 1, &mut sea, &mut stack);
    }
    while let Some(i) = stack.pop() {
        let (x, y) = (i % n, i / n);
        if x > 0 {
            seed(i - 1, &mut sea, &mut stack);
        }
        if x + 1 < n {
            seed(i + 1, &mut sea, &mut stack);
        }
        if y > 0 {
            seed(i - n, &mut sea, &mut stack);
        }
        if y + 1 < n {
            seed(i + n, &mut sea, &mut stack);
        }
    }
    sea
}

/// Whether the land cell `i` has a sea cell among its four neighbours.
fn touches_sea(sea: &[bool], n: usize, i: usize) -> bool {
    let (x, y) = (i % n, i / n);
    (x > 0 && sea[i - 1]) || (x + 1 < n && sea[i + 1]) || (y > 0 && sea[i - n]) || (y + 1 < n && sea[i + n])
}

/// The share of the rays from cell (x, y) that run over the sea for `FETCH_CELLS` cells or off the map.
fn exposure(sea: &[bool], n: usize, x: usize, y: usize, rays: &[(f32, f32); RAY_COUNT]) -> f32 {
    let mut open = 0;
    for &(dx, dy) in rays {
        let mut clear = true;
        for step in 1..=FETCH_CELLS {
            let sx = (x as f32 + dx * step as f32).round();
            let sy = (y as f32 + dy * step as f32).round();
            if sx < 0.0 || sy < 0.0 || sx >= n as f32 || sy >= n as f32 {
                break;
            }
            if !sea[sy as usize * n + sx as usize] {
                clear = false;
                break;
            }
        }
        if clear {
            open += 1;
        }
    }
    open as f32 / RAY_COUNT as f32
}

/// What a relaxing step needs to know about the sea and the band it works in.
struct Band<'a> {
    n: usize,
    sea: &'a [bool],
    /// The lowest and highest heights that take part.
    bottom: f32,
    top: f32,
    level: f32,
    /// The steepest stable height difference per cell of distance.
    stable_slope: f32,
}

impl Band<'_> {
    /// Whether cell `i` at height `height` takes part: inside the band, and not an inland pit.
    fn takes_part(&self, i: usize, height: f32) -> bool {
        height >= self.bottom && height <= self.top && (height > self.level || self.sea[i])
    }

    /// How much steeper than stable the slope from cell `from` down to cell `to` is, in metres (0 when it is not a
    /// slide).
    fn excess(&self, from: usize, to: usize, distance: f32, heights: &[f32]) -> f32 {
        if !self.takes_part(to, heights[to]) {
            return 0.0;
        }
        ((heights[from] - heights[to]) - self.stable_slope * distance).max(0.0)
    }
}

/// One relaxing step: loose material slides to the lower neighbours of a cell in proportion to how much steeper than
/// stable each slope is. Reads `heights` and `loose`, writes `next_heights` and `next_loose`. `outflow` and `weights`
/// are scratch.
#[allow(clippy::too_many_arguments)]
fn relax_pass(band: &Band, heights: &[f32], loose: &[f32], strength: &[f32], outflow: &mut [f32], weights: &mut [f32], next_heights: &mut [f32], next_loose: &mut [f32]) {
    let n = band.n;
    outflow.par_iter_mut().zip(weights.par_iter_mut()).enumerate().for_each(|(i, (out, weight))| {
        *out = 0.0;
        *weight = 0.0;
        if loose[i] <= 0.0 || strength[i] <= 0.0 || !band.takes_part(i, heights[i]) {
            return;
        }
        let (x, y) = ((i % n) as i32, (i / n) as i32);
        let (mut total, mut biggest) = (0.0f32, 0.0f32);
        for (dx, dy, distance) in NEIGHBOURS {
            let (nx, ny) = (x + dx, y + dy);
            if nx < 0 || ny < 0 || nx >= n as i32 || ny >= n as i32 {
                continue;
            }
            let e = band.excess(i, ny as usize * n + nx as usize, distance, heights);
            total += e;
            biggest = biggest.max(e);
        }
        if total > 0.0 {
            *out = (0.5 * biggest).min(loose[i]) * strength[i];
            *weight = total;
        }
    });
    let (outflow, weights) = (&*outflow, &*weights);
    next_heights.par_chunks_mut(n).zip(next_loose.par_chunks_mut(n)).enumerate().for_each(|(y, (height_row, loose_row))| {
        for x in 0..n {
            let i = y * n + x;
            let mut inflow = 0.0;
            for (dx, dy, distance) in NEIGHBOURS {
                let (sx, sy) = (x as i32 + dx, y as i32 + dy);
                if sx < 0 || sy < 0 || sx >= n as i32 || sy >= n as i32 {
                    continue;
                }
                let source = sy as usize * n + sx as usize;
                if outflow[source] > 0.0 {
                    inflow += outflow[source] * band.excess(source, i, distance, heights) / weights[source];
                }
            }
            height_row[x] = heights[i] - outflow[i] + inflow;
            loose_row[x] = loose[i] - outflow[i] + inflow;
        }
    });
}

/// Runs the waves on `inputs.heights` (metres). `ErosionResult`: `heights` and `water` (the sea's depth in metres where
/// the ground is below the water level).
pub fn run(inputs: &GridInputs, p: &Coast, progress: &Progress) -> Result<ErosionResult, String> {
    let n = inputs.n;
    if n == 0 || inputs.heights.len() != n * n {
        return Err("Coast: the height grid does not match its size.".to_string());
    }
    let mut heights = inputs.heights.to_vec();
    let Some(level) = inputs.water_level_m else {
        return Ok(ErosionResult { heights, water: vec![0.0; n * n], ..Default::default() });
    };
    let surf = p.surf_height_m.max(0.0);
    let shelf = p.shelf_depth_m.max(0.0);
    let energy = p.wave_energy.clamp(0.0, 1.0);
    let rays: [(f32, f32); RAY_COUNT] = std::array::from_fn(|k| {
        let angle = k as f32 / RAY_COUNT as f32 * std::f32::consts::TAU;
        (angle.cos(), angle.sin())
    });
    let carry_radius = ((0.5 * shelf / inputs.cell_m.max(1e-3)).round() as i32).clamp(2, 12);
    let strength: Vec<f32> = (0..n * n).map(|i| inputs.mask_at(i)).collect();
    let mut loose = vec![0.0f32; n * n];
    let mut scratch = (vec![0.0f32; n * n], vec![0.0f32; n * n], vec![0.0f32; n * n], vec![0.0f32; n * n]);

    for iteration in 0..p.iterations {
        let sea = sea_mask(&heights, n, level);
        let candidates: Vec<usize> = (0..n * n).into_par_iter().filter(|&i| heights[i] > level && heights[i] <= level + surf && touches_sea(&sea, n, i)).collect();
        let exposures: Vec<f32> = candidates.par_iter().map(|&i| exposure(&sea, n, i % n, i / n, &rays)).collect();

        for (&i, &open) in candidates.iter().zip(&exposures) {
            let wanted = energy * open * (1.0 - (1.0 - HARD_ERODIBILITY) * inputs.hardness_at(i)) * strength[i] * RATE_M;
            let cut = wanted.min(heights[i] - level);
            if cut <= 0.0 {
                continue;
            }
            // The cut is made only when there is sea floor to carry it to.
            let (x, y) = ((i % n) as i32, (i / n) as i32);
            let mut total = 0.0;
            for pass in 0..2 {
                for dy in -carry_radius..=carry_radius {
                    for dx in -carry_radius..=carry_radius {
                        let (sx, sy) = (x + dx, y + dy);
                        if sx < 0 || sy < 0 || sx >= n as i32 || sy >= n as i32 {
                            continue;
                        }
                        let target = sy as usize * n + sx as usize;
                        if !sea[target] {
                            continue;
                        }
                        let near = 1.0 - ((dx * dx + dy * dy) as f32).sqrt() / (carry_radius as f32 + 0.5);
                        let depth = (level - heights[target]).max(0.0);
                        let weight = near * (1.0 - depth / shelf.max(1e-3)) * strength[target];
                        if weight <= 0.0 {
                            continue;
                        }
                        if pass == 0 {
                            total += weight;
                        } else {
                            let laid = cut * weight / total;
                            heights[target] += laid;
                            loose[target] += laid;
                        }
                    }
                }
                if pass == 0 && total <= 0.0 {
                    break;
                }
            }
            if total > 0.0 {
                heights[i] -= cut;
                loose[i] = (loose[i] - cut).max(0.0);
            }
        }

        let band = Band { n, sea: &sea, bottom: level - shelf, top: level + surf, level, stable_slope: p.beach_slope_deg.clamp(0.1, 89.0).to_radians().tan() * inputs.cell_m };
        for _ in 0..RELAX_PASSES {
            let (outflow, weights, next_heights, next_loose) = &mut scratch;
            relax_pass(&band, &heights, &loose, &strength, outflow, weights, next_heights, next_loose);
            std::mem::swap(&mut heights, next_heights);
            std::mem::swap(&mut loose, next_loose);
        }
        progress.store((iteration as u64 * 1000 / p.iterations.max(1) as u64) as u32, Ordering::Relaxed);
    }

    let sea = sea_mask(&heights, n, level);
    let water = (0..n * n).map(|i| if sea[i] { (level - heights[i]).max(0.0) } else { 0.0 }).collect();
    progress.store(1000, Ordering::Relaxed);
    Ok(ErosionResult { heights, water, ..Default::default() })
}

/// The node's settings panel.
pub fn ui(ui: &mut eframe::egui::Ui, p: &mut Coast) {
    let d = Coast::default();
    crate::param(ui, "coast/iterations", "iterations", "Wave steps. Each cuts the exposed shore a little and lays the material down on the sea floor, so more steps cut the cliffs further back and build wider beaches.", &mut p.iterations, d.iterations, 0..=2000, 1.0, "");
    crate::param(ui, "coast/wave_energy", "wave energy", "How strongly the waves cut, 0 to 1. At 1 a fully exposed, soft shore loses 0.25 m of height per step.", &mut p.wave_energy, d.wave_energy, 0.0..=1.0, 0.005, "");
    crate::param(ui, "coast/surf_height_m", "surf height", "How far above the water level the waves reach, in metres: only land up to this height is cut, so higher cliff faces stay as they are.", &mut p.surf_height_m, d.surf_height_m, 0.0..=100.0, 0.1, " m");
    crate::param(ui, "coast/shelf_depth_m", "shelf depth", "How deep below the water level the waves move material, in metres: sea floor deeper than this is left alone, and the cut material is laid down in the shallows above it.", &mut p.shelf_depth_m, d.shelf_depth_m, 0.0..=300.0, 0.5, " m");
    crate::param(ui, "coast/beach_slope_deg", "beach slope", "The slope the laid-down material settles at, in degrees: beaches and the shelf slide down to this angle. Lower gives wider, flatter beaches.", &mut p.beach_slope_deg, d.beach_slope_deg, 0.5..=45.0, 0.1, "°");
    ui.weak("Needs a water level (Landscape settings). Outputs: Height, Deposition (beaches and the shelf), Wear (cliffs cut), Water (the sea's depth).");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    const N: usize = 128;

    fn progress() -> Progress {
        Arc::new(AtomicU32::new(0))
    }

    fn at(x: usize, y: usize) -> usize {
        y * N + x
    }

    /// A plateau at +10 m in the west, a 2 m per cell face down to a floor at -30 m in the east; the sea is the east.
    fn cliff() -> Vec<f32> {
        (0..N * N).map(|k| (10.0 - 2.0 * ((k % N) as f32 - 52.0)).clamp(-30.0, 10.0)).collect()
    }

    /// Land at 4 m in the west with a headland and a narrow cove, a sea floor that deepens by half a metre per cell away
    /// from the land. Returns the heights and the shore cells of the headland and of the cove.
    fn headland_and_cove() -> (Vec<f32>, Vec<usize>, Vec<usize>) {
        let land = |x: usize, y: usize| {
            let cove = (24..48).contains(&x) && y.abs_diff(96) <= 6;
            !cove && (x < 48 || (x < 64 && y.abs_diff(32) <= 6))
        };
        let mut heights = vec![0.0f32; N * N];
        for y in 0..N {
            for x in 0..N {
                if land(x, y) {
                    heights[at(x, y)] = 4.0;
                    continue;
                }
                let mut nearest = f32::MAX;
                for ly in y.saturating_sub(70)..(y + 70).min(N) {
                    for lx in x.saturating_sub(70)..(x + 70).min(N) {
                        if land(lx, ly) {
                            nearest = nearest.min(((lx as f32 - x as f32).powi(2) + (ly as f32 - y as f32).powi(2)).sqrt());
                        }
                    }
                }
                heights[at(x, y)] = -(nearest * 0.5).min(30.0);
            }
        }
        let shore = |region: &dyn Fn(usize, usize) -> bool| -> Vec<usize> {
            (0..N * N).filter(|&i| heights[i] > 0.0 && region(i % N, i / N) && [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dy)| heights[at((i % N).wrapping_add_signed(dx), (i / N).wrapping_add_signed(dy)).min(N * N - 1)] < 0.0)).collect()
        };
        let headland = shore(&|x, y| x >= 50 && y.abs_diff(32) <= 7);
        let cove = shore(&|x, y| (22..50).contains(&x) && y.abs_diff(96) <= 8);
        (heights, headland, cove)
    }

    fn inputs(heights: &[f32]) -> GridInputs<'_> {
        GridInputs { water_level_m: Some(0.0), ..GridInputs::new(heights, N, 1.0) }
    }

    fn total(heights: &[f32]) -> f64 {
        heights.iter().map(|h| *h as f64).sum()
    }

    fn moved(a: &[f32], b: &[f32]) -> f64 {
        a.iter().zip(b).map(|(x, y)| (x - y).abs() as f64).sum::<f64>() / 2.0
    }

    #[test]
    fn cliff_retreats_and_the_shelf_rises() {
        let before = cliff();
        let out = run(&inputs(&before), &Coast::default(), &progress()).unwrap();
        assert!(out.heights[at(56, 60)] < before[at(56, 60)] - 0.5, "the cell just above the water got lower");
        assert!(out.heights[at(55, 60)] < before[at(55, 60)], "the cut reached the next cell");
        let rise: f32 = (57..72).map(|x| out.heights[at(x, 60)] - before[at(x, 60)]).sum();
        assert!(rise > 1.0, "the sea floor near the shore rose: {rise}");
        let volume = total(&out.heights) - total(&before);
        assert!(volume.abs() < 0.01 * moved(&before, &out.heights), "volume changed by {volume}");
    }

    #[test]
    fn nothing_happens_without_a_water_level() {
        let before = cliff();
        let out = run(&GridInputs::new(&before, N, 1.0), &Coast::default(), &progress()).unwrap();
        assert_eq!(out.heights, before);
        assert!(out.water.iter().all(|w| *w == 0.0));
    }

    #[test]
    fn hard_rock_and_a_zero_mask() {
        let before = cliff();
        let soft = run(&inputs(&before), &Coast::default(), &progress()).unwrap();
        let hard = vec![1.0f32; N * N];
        let mut resisted = inputs(&before);
        resisted.hardness = Some(&hard);
        let hard_out = run(&resisted, &Coast::default(), &progress()).unwrap();
        assert!(moved(&before, &hard_out.heights) < 0.25 * moved(&before, &soft.heights));
        let none = vec![0.0f32; N * N];
        let mut masked = inputs(&before);
        masked.mask = Some(&none);
        assert_eq!(run(&masked, &Coast::default(), &progress()).unwrap().heights, before);
    }

    #[test]
    fn headland_retreats_more_than_the_cove() {
        let (before, headland, cove) = headland_and_cove();
        assert!(headland.len() > 20 && cove.len() > 20);
        let p = Coast { iterations: 30, ..Coast::default() };
        let out = run(&inputs(&before), &p, &progress()).unwrap();
        let loss = |cells: &[usize]| cells.iter().map(|&i| before[i] - out.heights[i]).sum::<f32>() / cells.len() as f32;
        let (headland_loss, cove_loss) = (loss(&headland), loss(&cove));
        assert!(headland_loss > 2.0 * cove_loss && headland_loss > 0.5, "headland {headland_loss} m, cove {cove_loss} m");
    }

    #[test]
    fn heights_outside_the_band_are_untouched() {
        let before = cliff();
        let out = run(&inputs(&before), &Coast::default(), &progress()).unwrap();
        for i in 0..N * N {
            if before[i] > 6.0 || before[i] < -20.0 {
                assert_eq!(out.heights[i], before[i], "cell {i} lies outside the band");
            }
        }
    }

    #[test]
    fn inland_pit_is_not_sea() {
        let mut before = cliff();
        for y in 60..66 {
            for x in 20..26 {
                before[at(x, y)] = -5.0;
            }
        }
        let out = run(&inputs(&before), &Coast::default(), &progress()).unwrap();
        assert_eq!(out.water[at(22, 62)], 0.0);
        assert_eq!(out.heights[at(22, 62)], -5.0);
        assert!(out.water[at(100, 60)] > 20.0);
    }

    #[test]
    fn deterministic() {
        let (before, _, _) = headland_and_cove();
        let a = run(&inputs(&before), &Coast::default(), &progress()).unwrap();
        let b = run(&inputs(&before), &Coast::default(), &progress()).unwrap();
        assert_eq!(a.heights, b.heights);
    }

    #[test]
    #[ignore]
    fn timing() {
        let n = 1024;
        let heights: Vec<f32> = (0..n * n)
            .map(|k| {
                let (x, y) = ((k % n) as f32, (k / n) as f32);
                let shore = 500.0 + 80.0 * (y * 0.01).sin() + 30.0 * (y * 0.037).sin();
                ((shore - x) * 0.6).clamp(-40.0, 12.0) + 2.0 * (x * 0.05).sin() * (y * 0.05).cos()
            })
            .collect();
        let start = std::time::Instant::now();
        let out = run(&GridInputs { water_level_m: Some(0.0), ..GridInputs::new(&heights, n, 1.0) }, &Coast::default(), &progress()).unwrap();
        println!("1024 x 1024, 60 iterations: {:?}", start.elapsed());
        assert_eq!(out.heights.len(), n * n);
    }
}
