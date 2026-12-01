//! Flow: fills the sinks of a terrain so water always has a way out, and works out how much water gathers in each cell.
//! The drainage is shared between several downhill neighbours (multiple flow direction), which gives smoother channels
//! than a single steepest path. A river and moisture mask on its own, and the base the stream power and coast code reuse.
//!
//! The node is an Erosion node of kind `Flow`, shown as its own node. Outputs: Height (sinks filled), Flow, Water (the
//! depth of the lakes the filling made).

use crate::export::Progress;
use crate::landscape_erosion::{ErosionResult, GridInputs};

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

/// Fills sinks (priority flood) and accumulates the drainage. `ErosionResult`: `heights` the filled terrain (metres),
/// `flow` the drainage per cell (raw: the node's output is `ln(1 + 100 f)` scaled by its 99th percentile, like the water
/// simulation's flow map), `water` the lake depths in metres.
pub fn run(inputs: &GridInputs, _p: &FlowFill, _progress: &Progress) -> Result<ErosionResult, String> {
    // TODO: the fill and the accumulation (a placeholder: the input back).
    let cells = inputs.n * inputs.n;
    Ok(ErosionResult { heights: inputs.heights.to_vec(), flow: vec![0.0; cells], water: vec![0.0; cells], ..Default::default() })
}

/// The node's settings panel.
pub fn ui(_ui: &mut eframe::egui::Ui, _p: &mut FlowFill) {}