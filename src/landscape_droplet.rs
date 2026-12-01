//! Droplet (particle) erosion: after Sebastian Lague's and Hans Beyer's models. Thousands of droplets are born at
//! random places, each rolls downhill on the height field (inertia keeps its direction), picks up sediment while it is
//! faster than its capacity and drops it where it slows, then evaporates. The carved gullies and ridgelines are sharper
//! than the grid water simulation makes; the two complement each other.
//!
//! A mode of the Erosion node (`ErosionKind::Droplet`). Reads the hardness (scales how much a droplet picks up), the
//! mask (where erosion acts), the rain (the density droplets are born with) and the sediment (loose ground erodes first).

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};

/// The Droplet mode's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Droplet {
    /// How many droplets, in thousands.
    pub droplets_k: u32,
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
        Droplet { droplets_k: 200, lifetime: 60, inertia: 0.3, capacity: 4.0, erode: 0.3, deposit: 0.3, evaporation: 0.02, radius_m: 6.0 }
    }
}

/// Runs the droplets on `inputs.heights` (metres), deterministically from `inputs.seed`. `ErosionResult`: `heights`,
/// `flow` (how many droplets crossed each cell, raw), `sediment` (the loose layer in metres after the run: droplets drop
/// into it and take from it first).
pub fn run(inputs: &GridInputs, _p: &Droplet, _progress: &Progress) -> Result<ErosionResult, String> {
    // TODO: the droplets (a placeholder: the input back).
    Ok(ErosionResult { heights: inputs.heights.to_vec(), flow: vec![0.0; inputs.n * inputs.n], ..Default::default() })
}

/// The mode's settings panel.
pub fn ui(_ui: &mut eframe::egui::Ui, _p: &mut Droplet) {}