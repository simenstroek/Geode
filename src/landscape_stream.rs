//! Stream power erosion: the large-scale model of Braun and Willett (2013) as used for terrain by Cordonnier et al.
//! (2016). Uplift raises the ground; water drains downhill (every sink filled, so it always has a way out); the rate a
//! river cuts is `K A^m S^n` of its drainage area `A` and slope `S`; hillslopes diffuse. The implicit update is stable
//! for large steps, so a few tens of iterations make drainage basins and branching valleys over kilometres.
//!
//! A mode of the Erosion node (`ErosionKind::StreamPower`). Reads the hardness (it scales the erodibility K), the mask
//! (where uplift and erosion act) and the rain (precipitation, which weights the drainage area). Reuses `landscape_flow`.

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};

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
}

impl Default for StreamPower {
    fn default() -> Self {
        StreamPower { iterations: 40, uplift_m: 4.0, erodibility: 0.4, area_exp: 0.5, slope_exp: 1.0, diffusion: 2.0 }
    }
}

/// Runs the model on `inputs.heights` (metres). `ErosionResult`: `heights`, and `flow` (the final drainage, raw, like the
/// water simulation's flow).
pub fn run(inputs: &GridInputs, _p: &StreamPower, _progress: &Progress) -> Result<ErosionResult, String> {
    // TODO: the model (a placeholder: the input back).
    Ok(ErosionResult { heights: inputs.heights.to_vec(), flow: vec![0.0; inputs.n * inputs.n], ..Default::default() })
}

/// The mode's settings panel.
pub fn ui(_ui: &mut eframe::egui::Ui, _p: &mut StreamPower) {}