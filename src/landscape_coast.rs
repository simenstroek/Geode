//! Coast: waves and the shore. Where the terrain meets the sea level, waves cut cliffs into the land (more where the
//! rock is soft and the shore is exposed to open water), and the material they free is carried out and laid down as a
//! beach and a gently sloping shelf under water. Also outputs how deep the sea is.
//!
//! The node is an Erosion node of kind `Coast`, shown as its own node. It reads `GridInputs::water_level_m` (the
//! Landscape's water level, in metres in the heights' datum; `None`: there is no sea and nothing happens), the hardness
//! (hard rock resists the waves) and the mask (where waves act).

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};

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

/// Runs the waves on `inputs.heights` (metres). `ErosionResult`: `heights` and `water` (the sea's depth in metres where
/// the ground is below the water level).
pub fn run(inputs: &GridInputs, _p: &Coast, _progress: &Progress) -> Result<ErosionResult, String> {
    // TODO: the waves (a placeholder: the input back, with the sea's depth).
    let water = match inputs.water_level_m {
        Some(level) => inputs.heights.iter().map(|h| (level - h).max(0.0)).collect(),
        None => vec![0.0; inputs.n * inputs.n],
    };
    Ok(ErosionResult { heights: inputs.heights.to_vec(), water, ..Default::default() })
}

/// The node's settings panel.
pub fn ui(_ui: &mut eframe::egui::Ui, _p: &mut Coast) {}