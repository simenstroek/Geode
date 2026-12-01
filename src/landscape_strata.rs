//! Strata: layered rock as a hardness map. Hard and soft layers stacked by height, tilted (dip) and bent by noise, so
//! erosion that reads the map carves ledges, mesas and stepped canyon walls.
//!
//! The node is an Erosion node of kind `Strata` (see `landscape_erosion`), shown as its own node. Its one output is the
//! hardness map, 0 (soft) to 1 (hard).

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};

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

/// The hardness map of `inputs.heights` (metres): the layer a point lies in follows its height, plus the dip across the
/// terrain and the warp. `ErosionResult::heights` holds the map (0 to 1), not heights.
pub fn run(inputs: &GridInputs, _p: &Strata, _progress: &Progress) -> Result<ErosionResult, String> {
    // TODO: the layering (a placeholder: everything soft).
    Ok(ErosionResult { heights: vec![0.0; inputs.n * inputs.n], ..Default::default() })
}

/// The node's settings panel.
pub fn ui(_ui: &mut eframe::egui::Ui, _p: &mut Strata) {}