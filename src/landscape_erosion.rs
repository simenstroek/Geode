//! Hydraulic and thermal erosion of a heightfield on the GPU.
//!
//! Hydraulic: the pipe model of Mei, Decaudin and Hu, "Fast Hydraulic Erosion Simulation and Visualization on GPU"
//! (2007). Rain adds water; water flows between neighbouring cells through four pipes driven by the height difference;
//! the flow's speed and the slope give a carrying capacity; water erodes the ground while it carries less than that and
//! drops sediment while it carries more; sediment travels with the water; water evaporates. Heights are in metres, so
//! the settings behave the same at any resolution as long as the cell size is given.
//!
//! Thermal: material slides down to lower neighbours wherever the slope is steeper than the angle of repose.
//!
//! Each iteration is a few compute passes over storage buffers. A pass writes only its own cell, or buffers that its
//! neighbours do not read in the same pass, so there are no races.

use crate::export::Progress;
use eframe::wgpu;
use std::sync::atomic::Ordering;
use wgpu::util::DeviceExt;

/// Which kind of erosion a node does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ErosionKind {
    /// Rain, flowing water and the sediment it carries, then thermal slides (`landscape_erosion`).
    #[default]
    Water,
    /// Saltation by wind: windward faces wear, dunes build in the lee (`landscape_wind`).
    Wind,
    /// Learned detail of real terrain, added to a coarser copy of the input (`landscape_detail`); shown as its own node,
    /// Learned Detail.
    Detail,
    /// A Gaussian blur: softens hard edges (before Learned Detail, say); shown as its own node, Blur.
    Blur,
    /// A new terrain of a learned type, with the input only as a suggestion (`landscape_detail::terrain`); shown as its
    /// own node, Learned Terrain.
    Generate,
    /// Droplets that each run downhill and carve (`landscape_droplet`): sharp, branching gullies.
    Droplet,
    /// Large-scale erosion by stream power and uplift (`landscape_stream`): drainage basins and valleys.
    StreamPower,
    /// Only slides: slopes steeper than the angle of repose give way, with the angle depending on the hardness.
    Thermal,
    /// Layered rock as a hardness map (`landscape_strata`); shown as its own node, Strata.
    Strata,
    /// Fills sinks and works out where the water drains (`landscape_flow`); shown as its own node, Flow.
    Flow,
    /// Waves and the shore (`landscape_coast`): cliffs, beaches and a shelf at the water level; shown as its own node,
    /// Coast.
    Coast,
}

/// One of the maps a node of this family can output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Height,
    Flow,
    Deposition,
    Wear,
    Sediment,
    Water,
    Hardness,
}

impl Slot {
    /// The pin's label.
    pub fn label(self) -> &'static str {
        match self {
            Slot::Height => "Height",
            Slot::Flow => "Flow",
            Slot::Deposition => "Deposition",
            Slot::Wear => "Wear",
            Slot::Sediment => "Sediment",
            Slot::Water => "Water",
            Slot::Hardness => "Hardness",
        }
    }
}

impl ErosionKind {
    /// The input pins, in port order. The order is the same for every kind (a kind has a prefix of it), so changing the
    /// mode of a node keeps the wires to pins both modes have.
    pub fn inputs(self) -> &'static [&'static str] {
        match self {
            ErosionKind::Water => &["Height", "Hardness", "Mask", "Rain", "Sediment"],
            ErosionKind::Droplet | ErosionKind::StreamPower => &["Height", "Hardness", "Mask", "Rain"],
            ErosionKind::Wind | ErosionKind::Thermal | ErosionKind::Coast => &["Height", "Hardness", "Mask"],
            ErosionKind::Detail | ErosionKind::Blur | ErosionKind::Generate | ErosionKind::Strata | ErosionKind::Flow => &["Height"],
        }
    }

    /// The output pins, in port order. The first four of the erosion modes and of the learned nodes are the ones an
    /// Erosion node always had.
    pub fn outputs(self) -> &'static [Slot] {
        match self {
            ErosionKind::Water | ErosionKind::Wind | ErosionKind::Droplet | ErosionKind::StreamPower | ErosionKind::Thermal => &[Slot::Height, Slot::Flow, Slot::Deposition, Slot::Wear, Slot::Sediment],
            ErosionKind::Detail | ErosionKind::Blur | ErosionKind::Generate => &[Slot::Height, Slot::Flow, Slot::Deposition, Slot::Wear],
            ErosionKind::Strata => &[Slot::Hardness],
            ErosionKind::Flow => &[Slot::Height, Slot::Flow, Slot::Water],
            ErosionKind::Coast => &[Slot::Height, Slot::Deposition, Slot::Wear, Slot::Water],
        }
    }

    /// The modes of the Erosion node itself (the others are shown as their own nodes).
    pub const MODES: [ErosionKind; 5] = [ErosionKind::Water, ErosionKind::Wind, ErosionKind::Droplet, ErosionKind::StreamPower, ErosionKind::Thermal];

    /// The mode's name, as the menu and the node's title show it.
    pub fn mode_name(self) -> &'static str {
        match self {
            ErosionKind::Water => "Water",
            ErosionKind::Wind => "Wind",
            ErosionKind::Droplet => "Droplet",
            ErosionKind::StreamPower => "Stream Power",
            ErosionKind::Thermal => "Thermal",
            ErosionKind::Detail => "Learned Detail",
            ErosionKind::Blur => "Blur",
            ErosionKind::Generate => "Learned Terrain",
            ErosionKind::Strata => "Strata",
            ErosionKind::Flow => "Flow",
            ErosionKind::Coast => "Coast",
        }
    }

    /// True for the modes of the Erosion node (they share a preset box and the "Erosion | " menu entries).
    pub fn is_mode(self) -> bool {
        Self::MODES.contains(&self)
    }

    /// True when the result is cheap and always follows its input, so the node has no Run button and never waits.
    pub fn runs_always(self) -> bool {
        matches!(self, ErosionKind::Strata | ErosionKind::Flow)
    }
}

/// What a grid simulation reads: everything on the working grid, with the optional maps from the node's input pins.
// TODO: the mode modules read the maps; remove the allowance when the last one does.
#[allow(dead_code)]
pub struct GridInputs<'a> {
    /// Heights in metres, `n` x `n`, rows along y.
    pub heights: &'a [f32],
    pub n: usize,
    /// The distance between samples, in metres.
    pub cell_m: f32,
    /// 0 (soft) to 1 (hard): how much the ground resists. `None` is 0 everywhere, which is how erosion behaved before the
    /// pin existed.
    pub hardness: Option<&'a [f32]>,
    /// A multiplier on the water arriving per cell, 0 and up. `None` is 1.
    pub rain: Option<&'a [f32]>,
    /// 0 to 1: how much of the effect a cell takes. `None` is 1 everywhere.
    pub mask: Option<&'a [f32]>,
    /// Loose sediment lying on the ground, in metres (it is part of `heights`). `None` is none.
    pub sediment: Option<&'a [f32]>,
    /// The sea level in metres, in the same datum as `heights`. `None`: there is no sea.
    pub water_level_m: Option<f32>,
    pub seed: u32,
}

#[allow(dead_code)]
impl<'a> GridInputs<'a> {
    /// `heights` alone: no maps, no sea, seed 0.
    pub fn new(heights: &'a [f32], n: usize, cell_m: f32) -> GridInputs<'a> {
        GridInputs { heights, n, cell_m, hardness: None, rain: None, mask: None, sediment: None, water_level_m: None, seed: 0 }
    }

    pub fn hardness_at(&self, i: usize) -> f32 {
        self.hardness.map_or(0.0, |m| m[i].clamp(0.0, 1.0))
    }

    pub fn rain_at(&self, i: usize) -> f32 {
        self.rain.map_or(1.0, |m| m[i].max(0.0))
    }

    pub fn mask_at(&self, i: usize) -> f32 {
        self.mask.map_or(1.0, |m| m[i].clamp(0.0, 1.0))
    }

    pub fn sediment_at(&self, i: usize) -> f32 {
        self.sediment.map_or(0.0, |m| m[i].max(0.0))
    }
}

/// The Thermal mode's settings: slides alone. The angle of repose is what a soft cell can stand; a hard one stands up to
/// `hard_repose_deg`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Thermal {
    /// Steps that let slopes steeper than the angle of repose slip.
    pub iterations: u32,
    /// The steepest slope soft ground stands at, in degrees.
    pub repose_deg: f32,
    /// The steepest slope fully hard ground stands at, in degrees (cliffs).
    pub hard_repose_deg: f32,
}

impl Default for Thermal {
    fn default() -> Self {
        Thermal { iterations: 300, repose_deg: 33.0, hard_repose_deg: 70.0 }
    }
}

/// One stage of Learned Detail.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DetailStage {
    pub on: bool,
    /// Sampling steps (more: slower; 8 looked the same as 32 in tests).
    pub steps: u32,
    /// How strongly the chosen terrain type is pushed away from an average one (1: the model as trained; more: the
    /// types differ more and the detail is stronger; each step then costs twice).
    pub guidance: f32,
    /// How much of this stage's added detail is kept: 0 none, 1 all, above 1 strengthened.
    pub amount: f32,
    /// How closely the input's shape is kept: 1 exactly; lower lets the model reshape it (landforms and fine detail).
    pub adherence: f32,
}

impl Default for DetailStage {
    fn default() -> Self {
        DetailStage { on: true, steps: 8, guidance: 2.0, amount: 1.0, adherence: 1.0 }
    }
}

/// The settings of an Erosion node (Landscape graph). The grid it erodes on is the terrain's working resolution.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Erosion {
    pub kind: ErosionKind,
    /// Wind: the direction it blows towards, degrees counter-clockwise from the +x side (east) of the terrain.
    pub wind_deg: f32,
    /// Wind iterations (each lifts, carries one hop and settles); thermal iterations follow.
    pub wind_iterations: u32,
    /// Wind: metres lifted per iteration from ground the wind reaches.
    pub wind_lift: f32,
    /// Wind: how far material hops each iteration, in metres.
    pub wind_hop_m: f32,
    /// Wind: the angle of the shadow behind higher ground, in degrees: material settles in it.
    pub wind_shadow_deg: f32,
    /// Wind: the share of airborne material that settles per hop on open ground, 0 to 1.
    pub wind_deposit: f32,
    /// Hydraulic iterations (a fifth more follow with no rain so the sediment settles).
    pub iterations: u32,
    /// Rain in metres of water per second (each iteration is a fixed time step).
    pub rain: f32,
    /// Carrying capacity: how much sediment fast water on a slope can carry.
    pub capacity: f32,
    /// How quickly water picks sediment up, 0 to 1.
    pub dissolve: f32,
    /// How quickly water drops sediment, 0 to 1.
    pub deposit: f32,
    /// Evaporation per second.
    pub evaporation: f32,
    /// Thermal iterations, and the angle of repose in degrees.
    pub thermal_iterations: u32,
    pub talus_deg: f32,
    /// Detail: the kind of real terrain whose detail is learned (one of `landscape_detail::TYPES`).
    pub detail_type: String,
    /// Detail: the stages, coarse to fine: 16x to 4x (landforms), 4x to the grid (fine detail), sharpen (the finest
    /// grain, on the grid itself).
    pub detail_stages: [DetailStage; 3],
    /// Generate: how much is new, 0 (the input back) to 1 (only the input's mean height and relief kept).
    pub gen_strength: f32,
    /// Generate: sampling steps at strength 1 (fewer below), and guidance (as Learned Detail's).
    pub gen_steps: u32,
    pub gen_guidance: f32,
    /// Blur: the Gaussian's radius (standard deviation) in metres.
    pub blur_m: f32,
    /// The settings of the newer modes, one struct each so this one does not grow.
    pub thermal: Thermal,
    pub droplet: crate::landscape_droplet::Droplet,
    pub stream: crate::landscape_stream::StreamPower,
    pub strata: crate::landscape_strata::Strata,
    pub flow_fill: crate::landscape_flow::FlowFill,
    pub coast: crate::landscape_coast::Coast,
    /// Run again by itself when what feeds it changes (otherwise it keeps its last result, marked out of date, until
    /// Run is pressed).
    pub auto: bool,
    /// The preset these settings were loaded from or saved as (shown on the node; empty for none).
    pub preset: String,
}

impl Default for Erosion {
    fn default() -> Self {
        Erosion { kind: ErosionKind::Water, wind_deg: 0.0, wind_iterations: 150, wind_lift: 0.04, wind_hop_m: 24.0, wind_shadow_deg: 12.0, wind_deposit: 0.15, iterations: 1000, rain: 0.04, capacity: 0.05, dissolve: 0.05, deposit: 0.05, evaporation: 0.05, thermal_iterations: 20, talus_deg: 35.0, detail_type: "hills".into(),
                   // Landforms a little loose: 0.9 to 0.7 draws crags and gullies the strict model does not. Sharpen off: on
                   // noise terrains it adds little but grain, and brings out the noise's own grid lines. Fine detail at 4 steps:
                   // half the time of 8 for a little less detail (docs/ml-terrain-results.md).
                   detail_stages: [DetailStage { adherence: 0.8, ..Default::default() }, DetailStage { steps: 4, ..Default::default() }, DetailStage { on: false, ..Default::default() }], gen_strength: 0.8, gen_steps: 16, gen_guidance: 2.0, blur_m: 10.0,
                   thermal: Thermal::default(), droplet: Default::default(), stream: Default::default(), strata: Default::default(), flow_fill: Default::default(), coast: Default::default(), auto: true, preset: String::new() }
    }
}

/// Erosion presets: `.erosion` files (JSON) in the library's Erosion Presets folder, or anywhere. A preset holds how the
/// erosion behaves: not whether the node runs by itself, nor the preset's own name (the file's name is that).
impl Erosion {
    /// Only what shapes the result (for presets, and for the key of a cached run).
    fn simulation(&self) -> Erosion {
        Erosion { auto: true, preset: String::new(), ..self.clone() }
    }

    pub fn to_preset(&self) -> String {
        let mut settings = serde_json::to_value(self.simulation()).unwrap_or_default();
        if let Some(map) = settings.as_object_mut() {
            map.remove("auto");
            map.remove("preset");
        }
        serde_json::to_string_pretty(&serde_json::json!({ "noiser_erosion": 1, "settings": settings })).unwrap_or_default()
    }

    /// These settings with a preset's applied (settings it leaves out take their defaults), named `name`; whether the
    /// node runs by itself stays as it was.
    pub fn with_preset(&self, text: &str, name: &str) -> Result<Erosion, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let settings = v.get("settings").filter(|_| v.get("noiser_erosion").is_some()).ok_or("not an erosion preset")?;
        let preset: Erosion = serde_json::from_value(settings.clone()).map_err(|e| e.to_string())?;
        // A preset made for one of the Erosion modes sets the mode; a node that is not one of them stays what it is.
        let kind = if preset.kind.is_mode() && self.kind.is_mode() { preset.kind } else { self.kind };
        Ok(Erosion { auto: self.auto, preset: name.to_string(), kind, ..preset })
    }

    /// The suggested settings for `detail_type` with a short description: Learned Terrain's strength and guidance
    /// (`suggested_terrain`), or Learned Detail's fine stage alone, for after Learned Terrain (`suggested_detail`). None
    /// for other kinds and untuned types.
    pub fn suggested(&self) -> Option<(Erosion, String)> {
        match self.kind {
            ErosionKind::Generate => {
                let (strength, guidance) = suggested_terrain(&self.detail_type)?;
                Some((Erosion { gen_strength: strength, gen_guidance: guidance, gen_steps: 16, ..self.clone() }, format!("Strength {strength} and guidance {guidance}")))
            }
            ErosionKind::Detail => {
                let (guidance, amount) = suggested_detail(&self.detail_type)?;
                let off = DetailStage { on: false, ..DetailStage::default() };
                let fine = DetailStage { on: true, steps: 4, guidance, amount, adherence: 1.0 };
                Some((Erosion { detail_stages: [off, fine, off], ..self.clone() }, format!("For after Learned Terrain: landforms off (Learned Terrain made them), fine detail at guidance {guidance} and amount {amount}")))
            }
            _ => None,
        }
    }

    /// These settings back at their defaults (whether the node runs by itself, and which mode it is, stay).
    pub fn reset(&self) -> Erosion {
        Erosion { auto: self.auto, kind: self.kind, ..Erosion::default() }
    }

    /// The number of input pins (see `ErosionKind::inputs`).
    pub fn input_count(&self) -> usize {
        self.kind.inputs().len()
    }

    /// The number of output pins (see `ErosionKind::outputs`).
    pub fn output_count(&self) -> usize {
        self.kind.outputs().len()
    }

    /// The same erosion as `other`: the settings that shape the result are equal.
    pub fn same_as(&self, other: &Erosion) -> bool {
        self.simulation() == other.simulation()
    }

    /// A hash of the settings that shape the result.
    pub fn key(&self) -> String {
        serde_json::to_string(&self.simulation()).unwrap_or_default()
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;

    #[test]
    fn every_terrain_type_has_suggested_landforms_settings() {
        for t in crate::landscape_detail::TYPES {
            let e = Erosion { kind: ErosionKind::Generate, detail_type: t.into(), ..Default::default() };
            let (s, _) = e.suggested().unwrap_or_else(|| panic!("{t}"));
            assert!((0.5..=0.9).contains(&s.gen_strength) && (1.0..=3.0).contains(&s.gen_guidance), "{t}");
            assert_eq!(s.detail_type, t, "the type stays");
            let (d, _) = Erosion { kind: ErosionKind::Detail, detail_type: t.into(), ..Default::default() }.suggested().unwrap_or_else(|| panic!("{t}"));
            let [landforms, fine, sharpen] = d.detail_stages;
            assert!(!landforms.on && fine.on && !sharpen.on && (1.0..=3.0).contains(&fine.amount), "{t}: fine stage only");
        }
    }

    #[test]
    fn a_preset_round_trips_without_the_node_s_own_settings() {
        let mine = Erosion { iterations: 3000, rain: 0.1, talus_deg: 30.0, auto: false, preset: "old".into(), ..Default::default() };
        let text = mine.to_preset();
        assert!(!text.contains("auto") && !text.contains("preset"), "a preset holds only how the erosion behaves: {text}");
        let other = Erosion { auto: false, ..Default::default() };
        let loaded = other.with_preset(&text, "dunes").unwrap();
        assert!(loaded.same_as(&mine) && !loaded.auto && loaded.preset == "dunes");
        assert!(other.with_preset("{\"graph\": 1}", "x").is_err(), "a file that is not a preset is refused");
    }

    /// A terrain with ridges, valleys and a slope, in metres.
    fn rolling_terrain(n: usize) -> Vec<f32> {
        (0..n * n)
            .map(|k| {
                let (x, y) = ((k % n) as f32 / n as f32, (k / n) as f32 / n as f32);
                30.0 * (6.0 * x).sin() * (5.0 * y).cos() + 12.0 * (17.0 * x + 3.0 * y).sin() + 40.0 * x + 4.0 * (31.0 * y).sin() * (23.0 * x).cos()
            })
            .collect()
    }

    /// Water erosion with its defaults keeps giving the same terrain: the heights at 24 fixed cells. New inputs and modes
    /// must not change what an Erosion node with nothing wired into them makes.
    #[test]
    fn default_water_erosion_gives_the_recorded_heights() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let n = 64;
        let e = Erosion { iterations: 60, thermal_iterations: 8, ..Default::default() };
        let r = erode(&gpu.device, &gpu.queue, &rolling_terrain(n), n, 4.0, &e, &Default::default()).unwrap();
        let sampled: Vec<f32> = (0..24).map(|k| r.heights[(k * 173 + 11) % (n * n)]).collect();
        let flow: f32 = r.flow.iter().sum();
        if std::env::var_os("NOISER_PRINT_GOLDEN").is_some() {
            eprintln!("GOLDEN heights {sampled:?}\nGOLDEN flow {flow:?}");
        }
        assert_eq!(sampled.len(), GOLDEN_WATER.len());
        for (k, (got, want)) in sampled.iter().zip(GOLDEN_WATER).enumerate() {
            assert!((got - want).abs() < 1e-4, "cell {k}: {got} against {want}");
        }
        assert!((flow - GOLDEN_WATER_FLOW).abs() < GOLDEN_WATER_FLOW * 1e-4, "flow {flow} against {GOLDEN_WATER_FLOW}");
    }

    /// What the optional maps of the water mode do. Runs the rolling terrain on a 64 x 64 grid of 4 m cells.
    fn run_with(gpu: &crate::gpu_tests::Gpu, e: &Erosion, maps: Maps) -> (Vec<f32>, ErosionResult) {
        let n = 64;
        let terrain = rolling_terrain(n);
        let mut inputs = GridInputs::new(&terrain, n, 4.0);
        (inputs.hardness, inputs.rain, inputs.mask, inputs.sediment) = (maps.hardness, maps.rain, maps.mask, maps.sediment);
        let r = erode_inputs(&gpu.device, &gpu.queue, &inputs, e, &Default::default()).unwrap();
        (terrain, r)
    }

    /// The optional maps of a run (on a 64 x 64 grid).
    #[derive(Default, Clone, Copy)]
    struct Maps<'a> {
        hardness: Option<&'a [f32]>,
        rain: Option<&'a [f32]>,
        mask: Option<&'a [f32]>,
        sediment: Option<&'a [f32]>,
    }

    /// The total change of the heights, in metres summed over the cells in `cells`.
    fn change(before: &[f32], after: &[f32], cells: impl Iterator<Item = usize>) -> f32 {
        cells.map(|i| (after[i] - before[i]).abs()).sum()
    }

    #[test]
    fn hard_ground_resists_and_loose_sediment_on_it_does_not() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let n = 64;
        let cells = n * n;
        let e = Erosion { iterations: 60, thermal_iterations: 0, ..Default::default() };
        let (before, soft) = run_with(&gpu, &e, Maps::default());
        let (_, hard) = run_with(&gpu, &e, Maps { hardness: Some(&[1.0; 64 * 64]), ..Default::default() });
        let (soft_change, hard_change) = (change(&before, &soft.heights, 0..cells), change(&before, &hard.heights, 0..cells));
        assert!(hard_change < 0.4 * soft_change, "hard rock erodes far less: {hard_change} against {soft_change}");
        // Loose sediment on hard ground erodes as easily as soft ground does: more changes than on bare hard ground.
        let (_, loose) = run_with(&gpu, &e, Maps { hardness: Some(&[1.0; 64 * 64]), sediment: Some(&[1.0; 64 * 64]), ..Default::default() });
        let loose_change = change(&before, &loose.heights, 0..cells);
        assert!(loose_change > 2.0 * hard_change, "{loose_change} against {hard_change}");
        // The loose layer left is never negative, and where it started it is mostly still there or thinner.
        assert!(loose.sediment.len() == cells && loose.sediment.iter().all(|s| *s >= 0.0 && s.is_finite()));
    }

    #[test]
    fn hard_ground_resists_the_wind_and_the_mask_limits_it() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let cells = 64 * 64;
        let e = Erosion { kind: ErosionKind::Wind, wind_iterations: 60, thermal_iterations: 5, ..Default::default() };
        let (before, soft) = run_with(&gpu, &e, Maps::default());
        let (_, hard) = run_with(&gpu, &e, Maps { hardness: Some(&[1.0; 64 * 64]), ..Default::default() });
        let (soft_change, hard_change) = (change(&before, &soft.heights, 0..cells), change(&before, &hard.heights, 0..cells));
        assert!(hard_change < 0.5 * soft_change, "hard rock wears less: {hard_change} against {soft_change}");
        let (_, none) = run_with(&gpu, &e, Maps { mask: Some(&[0.0; 64 * 64]), ..Default::default() });
        assert!(change(&before, &none.heights, 0..cells) < 1e-3, "a mask of 0 leaves the terrain alone");
    }

    #[test]
    fn the_rain_map_scales_the_water_and_no_rain_means_no_change() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let cells = 64 * 64;
        let e = Erosion { iterations: 60, thermal_iterations: 0, ..Default::default() };
        let (before, dry) = run_with(&gpu, &e, Maps { rain: Some(&[0.0; 64 * 64]), ..Default::default() });
        assert!(change(&before, &dry.heights, 0..cells) < 1e-3, "nothing falls, nothing flows, nothing changes");
        let (_, one) = run_with(&gpu, &e, Maps::default());
        let (_, wet) = run_with(&gpu, &e, Maps { rain: Some(&[2.0; 64 * 64]), ..Default::default() });
        assert!(change(&before, &wet.heights, 0..cells) > change(&before, &one.heights, 0..cells), "twice the rain cuts more");
    }

    #[test]
    fn the_mask_limits_where_erosion_acts() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let n = 64;
        let e = Erosion { iterations: 60, thermal_iterations: 10, ..Default::default() };
        let (before, none) = run_with(&gpu, &e, Maps { mask: Some(&[0.0; 64 * 64]), ..Default::default() });
        assert!(change(&before, &none.heights, 0..n * n) < 1e-3, "a mask of 0 everywhere leaves the terrain alone");
        let half: Vec<f32> = (0..n * n).map(|k| if k % n < n / 2 { 0.0 } else { 1.0 }).collect();
        let (_, some) = run_with(&gpu, &e, Maps { mask: Some(&half), ..Default::default() });
        let left = change(&before, &some.heights, (0..n * n).filter(|k| k % n < n / 2));
        let right = change(&before, &some.heights, (0..n * n).filter(|k| k % n >= n / 2));
        assert!(left < 0.5 * right, "the unmasked half takes the erosion: {left} against {right}");
    }

    #[test]
    fn the_loose_layer_is_passed_on_and_hard_cliffs_stand_steeper() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let n = 64;
        // A node that does nothing hands the loose layer it was given on unchanged (that is how two erosions chain).
        let idle = Erosion { iterations: 0, thermal_iterations: 0, ..Default::default() };
        let layer: Vec<f32> = (0..n * n).map(|k| (k % 7) as f32 * 0.1).collect();
        let (_, passed) = run_with(&gpu, &idle, Maps { sediment: Some(&layer), ..Default::default() });
        assert!(passed.sediment.iter().zip(&layer).all(|(a, b)| (a - b).abs() < 1e-6), "thickness out equals thickness in");
        // A 20 m cliff: soft ground slides down to the angle of repose, hard rock keeps a much steeper face.
        let step: Vec<f32> = (0..n * n).map(|k| if k % n < n / 2 { 0.0 } else { 20.0 }).collect();
        let slides = Erosion { kind: ErosionKind::Thermal, thermal: Thermal { iterations: 600, repose_deg: 33.0, hard_repose_deg: 70.0 }, ..Default::default() };
        let steepest = |r: &ErosionResult| (0..n * n).filter(|k| k % n + 1 < n).map(|k| (r.heights[k + 1] - r.heights[k]).abs()).fold(0.0f32, f32::max);
        let run_step = |hardness: Option<&[f32]>| {
            let mut inputs = GridInputs::new(&step, n, 4.0);
            inputs.hardness = hardness;
            erode_inputs(&gpu.device, &gpu.queue, &inputs, &slides, &Default::default()).unwrap()
        };
        let (soft, hard) = (steepest(&run_step(None)), steepest(&run_step(Some(&vec![1.0; n * n]))));
        assert!(soft < 4.0, "soft ground ends near the angle of repose: a step of {soft} m between cells");
        assert!(hard > 2.5 * soft, "hard rock keeps its face: {hard} m against {soft} m");
    }

    /// The same for wind erosion and for thermal erosion alone (the hydraulic iterations at 0).
    #[test]
    fn default_wind_and_thermal_erosion_give_the_recorded_heights() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let n = 64;
        let terrain = rolling_terrain(n);
        let wind = Erosion { kind: ErosionKind::Wind, wind_iterations: 40, thermal_iterations: 5, ..Default::default() };
        let thermal = Erosion { iterations: 0, thermal_iterations: 30, ..Default::default() };
        for (name, e, want) in [("wind", wind, GOLDEN_WIND), ("thermal", thermal, GOLDEN_THERMAL)] {
            let r = erode(&gpu.device, &gpu.queue, &terrain, n, 4.0, &e, &Default::default()).unwrap();
            let sampled: Vec<f32> = (0..16).map(|k| r.heights[(k * 251 + 7) % (n * n)]).collect();
            if std::env::var_os("NOISER_PRINT_GOLDEN").is_some() {
                eprintln!("GOLDEN {name} {sampled:?}");
            }
            for (k, (got, want)) in sampled.iter().zip(want).enumerate() {
                assert!((got - want).abs() < 1e-4, "{name} cell {k}: {got} against {want}");
            }
        }
    }

    const GOLDEN_WIND: [f32; 16] = [
        32.2906, 14.295662, 15.911753, 20.898745, 33.471153, 29.800438, 23.688568, 15.163122, 10.844922, 10.536546, -5.890107, -16.437155,
        -24.395721, -14.69837, 5.9531236, 36.040436,
    ];
    const GOLDEN_THERMAL: [f32; 16] = [
        31.862782, 16.634768, 16.600292, 20.96975, 34.0739, 31.368725, 25.928156, 16.052345, 11.367149, 11.422029, -4.9629536, -16.56504,
        -24.395721, -13.768458, 3.8864555, 38.221447,
    ];

    const GOLDEN_WATER: [f32; 24] = [
        35.22765, 18.580023, 9.593505, 21.81974, 22.727137, 11.303399, 29.516539, 11.949415, 42.69978, 14.76417, -18.404716, 39.436146,
        29.244453, -8.770294, 6.0726132, 66.29516, -0.5447983, -22.79191, 46.39505, 11.001486, -0.70780194, 36.897274, 38.11885, 24.906078,
    ];
    const GOLDEN_WATER_FLOW: f32 = 9084.396;

    #[test]
    fn blur_softens_a_step_and_keeps_flat_ground() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return eprintln!("no GPU adapter; skipping") };
        let n = 64;
        let step: Vec<f32> = (0..n * n).map(|k| if k % n < n / 2 { 0.0 } else { 10.0 }).collect();
        let e = Erosion { kind: ErosionKind::Blur, blur_m: 4.0, ..Default::default() };
        let r = erode(&gpu.device, &gpu.queue, &step, n, 1.0, &e, &Default::default()).unwrap();
        let row = &r.heights[10 * n..11 * n];
        assert!((row[0] - 0.0).abs() < 1e-4 && (row[n - 1] - 10.0).abs() < 1e-4, "far from the step stays put");
        assert!(row[n / 2 - 2] > 1.0 && row[n / 2 + 1] < 9.0, "the step is softened: {:?}", &row[n / 2 - 3..n / 2 + 3]);
    }

    #[test]
    fn reset_and_presets_keep_the_mode_and_old_files_still_load() {
        let wind = Erosion { kind: ErosionKind::Wind, wind_deg: 90.0, auto: false, ..Default::default() };
        let reset = wind.reset();
        assert_eq!((reset.kind, reset.auto, reset.wind_deg), (ErosionKind::Wind, false, Erosion::default().wind_deg), "reset keeps the mode");
        // A node that is not one of the Erosion modes keeps what it is when a preset is loaded onto it.
        let coast = Erosion { kind: ErosionKind::Coast, ..Default::default() };
        let loaded = coast.with_preset(&wind.to_preset(), "dunes").unwrap();
        assert_eq!(loaded.kind, ErosionKind::Coast);
        // A mode loads a preset of another mode (that is how a preset sets the mode).
        assert_eq!(Erosion::default().with_preset(&wind.to_preset(), "dunes").unwrap().kind, ErosionKind::Wind);
        // A node saved before the newer modes existed has none of their settings and loads with the defaults.
        let old: Erosion = serde_json::from_str(r#"{"kind":"Blur","blur_m":4.0,"auto":false,"preset":""}"#).unwrap();
        assert_eq!((old.kind, old.blur_m, old.thermal.clone(), old.coast.clone()), (ErosionKind::Blur, 4.0, Thermal::default(), Default::default()));
        assert_eq!((old.input_count(), old.output_count()), (1, 4), "a Blur node has the pins it always had");
        assert_eq!((Erosion::default().input_count(), Erosion::default().output_count()), (5, 5), "water takes the new pins and gives sediment");
    }

    #[test]
    fn a_preset_missing_settings_gets_the_defaults_and_reset_keeps_auto() {
        let base = Erosion { iterations: 7, auto: false, ..Default::default() };
        let loaded = base.with_preset("{\"noiser_erosion\": 1, \"settings\": {\"rain\": 0.2, \"resolution\": 4096}}", "p").unwrap();
        assert_eq!((loaded.rain, loaded.iterations), (0.2, Erosion::default().iterations));
        let reset = base.reset();
        assert!(reset.same_as(&Erosion::default()) && !reset.auto);
    }
}
/// The tooltip of the "run by itself" setting.
const AUTO_TIP: &str = "Run again when what feeds this node changes. Off: the last result stays (marked out of date) until you press Run.";

/// The "run by itself" row (the nodes that always follow their input do not have one).
fn auto_row(ui: &mut eframe::egui::Ui, e: &mut Erosion) {
    if !e.kind.runs_always() {
        crate::param_bool(ui, "auto", "run by itself", AUTO_TIP, &mut e.auto, true);
    }
}

/// What the pins of a mode take and give, as a hint under its settings.
fn pins_note(kind: ErosionKind) -> &'static str {
    match kind {
        ErosionKind::Water => "Inputs: Height, then optional Hardness (0 soft to 1 hard rock: hard ground resists the water and stands steeper), Mask (0 to 1: where erosion acts), Rain (a multiplier on the rain per cell) and Sediment (loose ground, from another erosion's Sediment output: it washes away first). Outputs: the eroded height (in the input's units), then flow, deposition and wear (0 to 1), and the loose sediment left (in height units).",
        ErosionKind::Wind => "Inputs: Height, then optional Hardness (hard ground resists the wind) and Mask (0 to 1: where the wind acts). Outputs: the eroded height (in the input's units), then flow, deposition and wear (0 to 1), and the loose sediment left.",
        ErosionKind::Droplet => "Inputs: Height, then optional Hardness (hard ground resists the droplets), Mask (0 to 1: where erosion acts) and Rain (where droplets are born: more rain, more droplets). Outputs: the eroded height (in the input's units), then how many droplets crossed (flow), deposition and wear (0 to 1), and the loose sediment left.",
        ErosionKind::StreamPower => "Inputs: Height, then optional Hardness (hard ground erodes slowly), Mask (0 to 1: where uplift and erosion act) and Rain (precipitation: wetter ground drains more water). Outputs: the eroded height (in the input's units), then drainage (flow), deposition and wear (0 to 1), and the loose sediment left.",
        ErosionKind::Thermal => "Inputs: Height, then optional Hardness (0 soft to 1 hard rock: hard ground stands steeper) and Mask (0 to 1: where slides happen). Outputs: the eroded height (in the input's units), then flow (none), deposition (scree) and wear (0 to 1), and the loose sediment left.",
        _ => "",
    }
}

/// The preset row of the erosion modes: pick one from the library, load one from a file, save these settings, reset.
fn preset_row(ui: &mut eframe::egui::Ui, e: &mut Erosion, d: &Erosion) {
    use eframe::egui;
    crate::setting_ui(ui, "preset", |ui| ui.horizontal(|ui| {
        let shown = if !e.preset.is_empty() { e.preset.clone() } else if e.same_as(d) { "default".to_string() } else { "custom".to_string() };
        let mut pick = None;
        egui::ComboBox::from_id_salt("erosion preset").selected_text(shown).width(130.0).show_ui(ui, |ui| {
            // Read when the list opens, not every frame: the library may be on a network drive.
            let presets = library_presets();
            if presets.is_empty() {
                ui.weak(if crate::library::root().is_some() { "No presets in the library yet" } else { "No library folder set (Preferences)" });
            }
            for (name, path) in presets {
                if ui.selectable_label(false, name).clicked() {
                    pick = Some(path);
                }
            }
        }).response.on_hover_text("Erosion presets in the library's Erosion Presets folder");
        if crate::icons::button(ui, "open", "Load erosion preset", None, true).on_hover_text("Load an erosion preset file from anywhere").clicked() {
            pick = crate::library::dialog(crate::library::Kind::Erosion, rfd::FileDialog::new().add_filter("Erosion preset", &["erosion"])).pick_file();
        }
        if let Some(path) = pick {
            let name = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
            if let Ok(loaded) = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| e.with_preset(&text, &name)) {
                *e = loaded;
                crate::multiedit::click("");
            }
        }
        if crate::icons::button(ui, "save", "Save erosion preset", None, true).on_hover_text("Save these settings as a preset (in the library's Erosion Presets folder unless you pick another)").clicked() {
            if let Some(dir) = crate::library::dir(crate::library::Kind::Erosion) {
                let _ = std::fs::create_dir_all(dir);
            }
            let start = if e.preset.is_empty() { "erosion".to_string() } else { e.preset.clone() };
            let dialog = rfd::FileDialog::new().add_filter("Erosion preset", &["erosion"]).set_file_name(format!("{start}.erosion"));
            if let Some(path) = crate::library::dialog(crate::library::Kind::Erosion, dialog).save_file()
                && std::fs::write(&path, e.to_preset()).is_ok() {
                    e.preset = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
                }
        }
        if crate::icons::button(ui, "reset", "Reset erosion", None, !e.same_as(d)).on_hover_text("Put every erosion setting back to its default").clicked() {
            *e = e.reset();
            crate::multiedit::click("");
        }
    }));
}

/// The Erosion node's settings: its preset (pick from the library, save, load, reset), the mode, whether it runs by
/// itself, and the settings of the mode. Whether its result is up to date, and Run, are shown by the Landscape tab beside
/// this. The nodes that are an Erosion underneath but shown as their own (Strata, Flow, Coast, Blur and the learned ones)
/// have their own panels.
pub fn node_ui(ui: &mut eframe::egui::Ui, e: &mut Erosion) {
    match e.kind {
        ErosionKind::Detail => return detail_ui(ui, e),
        ErosionKind::Blur => return blur_ui(ui, e),
        ErosionKind::Generate => return generate_ui(ui, e),
        ErosionKind::Strata => return crate::landscape_strata::ui(ui, &mut e.strata),
        ErosionKind::Flow => return crate::landscape_flow::ui(ui, &mut e.flow_fill),
        ErosionKind::Coast => {
            auto_row(ui, e);
            return crate::landscape_coast::ui(ui, &mut e.coast);
        }
        _ => {}
    }
    let d = Erosion::default();
    let before = e.clone();
    preset_row(ui, e, &d);
    let modes = ErosionKind::MODES.map(|k| (k, k.mode_name()));
    crate::param_choice(ui, "kind", "mode", "Water: rain, rivers and slides. Wind: dunes and wear. Droplet: droplets that carve sharp gullies. Stream Power: valleys and drainage basins over kilometres. Thermal: only slides, steeper where the rock is hard.", &mut e.kind, d.kind, &modes);
    auto_row(ui, e);
    match e.kind {
        ErosionKind::Wind => wind_ui(ui, e, &d),
        ErosionKind::Droplet => crate::landscape_droplet::ui(ui, &mut e.droplet),
        ErosionKind::StreamPower => crate::landscape_stream::ui(ui, &mut e.stream),
        ErosionKind::Thermal => thermal_ui(ui, e),
        _ => water_ui(ui, e, &d),
    }
    // Changed by hand: no longer the preset it was.
    if !e.same_as(&before) && e.preset == before.preset {
        e.preset.clear();
    }
    ui.weak(pins_note(e.kind));
}

fn wind_ui(ui: &mut eframe::egui::Ui, e: &mut Erosion, d: &Erosion) {
    crate::param(ui, "wind_deg", "blows towards", "The direction the wind blows towards, in degrees counter-clockwise from east (the +x side of the terrain): 90 blows towards north.", &mut e.wind_deg, d.wind_deg, f32::NEG_INFINITY..=f32::INFINITY, 1.0, "°");
    crate::param(ui, "wind_iterations", "iterations", "Wind steps: each lifts material, carries it one hop and lets it settle. More builds bigger dunes and wears the windward faces further.", &mut e.wind_iterations, d.wind_iterations, 0..=20000, 5.0, "");
    crate::param(ui, "wind_lift", "lift", "How much ground the wind picks up per iteration, in metres, where it reaches it.", &mut e.wind_lift, d.wind_lift, 0.0..=1.0, 0.001, " m");
    crate::param(ui, "wind_hop_m", "hop", "How far the material travels per iteration, in metres: longer hops make longer dunes.", &mut e.wind_hop_m, d.wind_hop_m, 1.0..=500.0, 0.5, " m");
    crate::param(ui, "wind_shadow_deg", "shadow", "The angle of the sheltered zone behind higher ground, in degrees: material settles in it.", &mut e.wind_shadow_deg, d.wind_shadow_deg, 1.0..=60.0, 0.2, "°");
    crate::param(ui, "wind_deposit", "settling", "The share of airborne material that settles per hop on open ground, 0 to 1.", &mut e.wind_deposit, d.wind_deposit, 0.0..=1.0, 0.005, "");
    crate::param(ui, "thermal_iterations", "slide iterations", "Steps that let slopes steeper than the angle of repose slip, after the wind.", &mut e.thermal_iterations, d.thermal_iterations, 0..=5000, 1.0, "");
    crate::param(ui, "talus_deg", "repose", "The angle of repose: the steepest slope loose material stands at, in degrees. Steeper slopes slip during the slide iterations.", &mut e.talus_deg, d.talus_deg, 1.0..=89.0, 0.5, "°");
}

fn water_ui(ui: &mut eframe::egui::Ui, e: &mut Erosion, d: &Erosion) {
    crate::param(ui, "iterations", "iterations", "Steps of the water simulation (a fifth more follow with no rain, so the sediment settles). More gives deeper, better connected channels but takes longer.", &mut e.iterations, d.iterations, 0..=20000, 10.0, "");
    crate::param(ui, "rain", "rain", "Rain in metres of water per second (each step is a fixed time step). More water cuts more.", &mut e.rain, d.rain, 0.0..=1.0, 0.001, " m/s");
    crate::param(ui, "capacity", "capacity", "How much sediment fast water on a slope can carry: more means deeper channels.", &mut e.capacity, d.capacity, 0.0..=1.0, 0.001, "");
    crate::param(ui, "dissolve", "dissolve", "How quickly water picks sediment up, 0 to 1.", &mut e.dissolve, d.dissolve, 0.0..=1.0, 0.005, "");
    crate::param(ui, "deposit", "deposit", "How quickly water drops sediment, 0 to 1.", &mut e.deposit, d.deposit, 0.0..=1.0, 0.005, "");
    crate::param(ui, "evaporation", "evaporation", "How quickly water evaporates, per second: higher, and rivers dry up before they carve far.", &mut e.evaporation, d.evaporation, 0.0..=1.0, 0.001, "");
    crate::param(ui, "thermal_iterations", "thermal iterations", "Steps that let slopes steeper than the angle of repose slip, after the water.", &mut e.thermal_iterations, d.thermal_iterations, 0..=5000, 1.0, "");
    crate::param(ui, "talus_deg", "repose", "The angle of repose: the steepest slope loose material stands at, in degrees. Steeper slopes slip during the thermal iterations.", &mut e.talus_deg, d.talus_deg, 1.0..=89.0, 0.5, "°");
}

fn thermal_ui(ui: &mut eframe::egui::Ui, e: &mut Erosion) {
    let d = Thermal::default();
    crate::param(ui, "thermal/iterations", "iterations", "Steps that let slopes steeper than the angle of repose slip. More lets material travel further down and builds longer scree slopes.", &mut e.thermal.iterations, d.iterations, 0..=5000, 1.0, "");
    crate::param(ui, "thermal/repose_deg", "repose", "The angle of repose: the steepest slope soft ground stands at, in degrees. Steeper slopes slip and pile up as scree at their foot.", &mut e.thermal.repose_deg, d.repose_deg, 1.0..=89.0, 0.5, "°");
    crate::param(ui, "thermal/hard_repose_deg", "hard repose", "The steepest slope fully hard rock stands at, in degrees: with a Hardness input, ledges and cliffs stay steeper than the soft ground around them.", &mut e.thermal.hard_repose_deg, d.hard_repose_deg, 1.0..=89.0, 0.5, "°");
}

/// The presets in the library's folder, by name, sorted.
pub fn library_presets() -> Vec<(String, std::path::PathBuf)> {
    let Some(dir) = crate::library::dir(crate::library::Kind::Erosion) else { return Vec::new() };
    let mut out: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("erosion")))
        .map(|p| (p.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned()), p))
        .collect();
    out.sort_by_key(|(name, _)| name.to_lowercase());
    out
}

/// Resolutions the settings offer.
pub const RESOLUTIONS: [usize; 4] = [512, 1024, 2048, 4096];

/// The largest grid this GPU can hold: the biggest buffer is the flux, four floats a cell.
pub fn max_resolution(device: &wgpu::Device) -> usize {
    let limit = (device.limits().max_storage_buffer_binding_size as u64).min(device.limits().max_buffer_size);
    RESOLUTIONS.iter().rev().copied().find(|n| (*n as u64) * (*n as u64) * 16 <= limit).unwrap_or(512)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    n: u32,
    pad: u32,
    dx: f32,
    dt: f32,
    g: f32,
    rain: f32,
    kc: f32,
    ks: f32,
    kd: f32,
    ke: f32,
    min_tilt: f32,
    max_step: f32,
    talus_h: f32,
    rate: f32,
    damp: f32,
    /// The height difference hard ground stands at next to a neighbour (`talus_h` is the soft ground's).
    talus_h_hard: f32,
}

const SHADER: &str = "
struct P { n: u32, pad: u32, dx: f32, dt: f32, g: f32, rain: f32, kc: f32, ks: f32, kd: f32, ke: f32, min_tilt: f32, max_step: f32, talus_h: f32, rate: f32, damp: f32, talus_h_hard: f32 };
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read_write> b: array<f32>;
@group(0) @binding(2) var<storage, read_write> d: array<f32>;
// The sediment the water holds: x as it is, y as this iteration's erosion leaves it (separate components, so a pass can
// write one while neighbouring cells read the other).
@group(0) @binding(3) var<storage, read_write> ss: array<vec2f>;
@group(0) @binding(4) var<storage, read_write> db: array<f32>;
@group(0) @binding(5) var<storage, read_write> flux: array<vec4f>;
@group(0) @binding(6) var<storage, read_write> vel: array<vec2f>;
// The diagonal pipes: outflows towards (-1,-1), (+1,-1), (-1,+1) and (+1,+1). With them water spreads about equally in
// every direction: four pipes alone cut straight, axis-aligned gullies.
@group(0) @binding(7) var<storage, read_write> flux2: array<vec4f>;
// Per cell: x the hardness (0 soft to 1 hard), y a multiplier on the rain, z the mask (how much of the erosion a cell
// takes), w the loose sediment lying on the ground, in metres. A cell with hardness 0, rain 1, mask 1 and no sediment
// behaves as it did before these existed.
@group(0) @binding(8) var<storage, read_write> m: array<vec4f>;

const DIAG: f32 = 0.70710678;

fn cell(x: i32, y: i32) -> u32 {
    return u32(clamp(y, 0, i32(p.n) - 1)) * p.n + u32(clamp(x, 0, i32(p.n) - 1));
}

// The four outflows of each cell from the height differences of ground plus water.
@compute @workgroup_size(8, 8)
fn flux_pass(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let x = i32(id.x); let y = i32(id.y);
    let i = cell(x, y);
    let h = b[i] + d[i];
    let f = flux[i];
    let k = p.dt * p.g * p.dx;
    let l = max(0.0, f.x * p.damp + k * (h - (b[cell(x - 1, y)] + d[cell(x - 1, y)])));
    let r = max(0.0, f.y * p.damp + k * (h - (b[cell(x + 1, y)] + d[cell(x + 1, y)])));
    let t = max(0.0, f.z * p.damp + k * (h - (b[cell(x, y - 1)] + d[cell(x, y - 1)])));
    let u = max(0.0, f.w * p.damp + k * (h - (b[cell(x, y + 1)] + d[cell(x, y + 1)])));
    let k2 = k * DIAG;
    let f2 = flux2[i];
    let tl = max(0.0, f2.x * p.damp + k2 * (h - (b[cell(x - 1, y - 1)] + d[cell(x - 1, y - 1)])));
    let tr = max(0.0, f2.y * p.damp + k2 * (h - (b[cell(x + 1, y - 1)] + d[cell(x + 1, y - 1)])));
    let bl = max(0.0, f2.z * p.damp + k2 * (h - (b[cell(x - 1, y + 1)] + d[cell(x - 1, y + 1)])));
    let br = max(0.0, f2.w * p.damp + k2 * (h - (b[cell(x + 1, y + 1)] + d[cell(x + 1, y + 1)])));
    let total = l + r + t + u + tl + tr + bl + br;
    // A cell cannot send out more water than it has.
    let scale = select(1.0, min(1.0, d[i] * p.dx * p.dx / (total * p.dt)), total > 0.0);
    flux[i] = vec4f(l, r, t, u) * scale;
    flux2[i] = vec4f(tl, tr, bl, br) * scale;
}

// New water depth from the flows in and out, and the water's velocity.
@compute @workgroup_size(8, 8)
fn water_pass(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let x = i32(id.x); let y = i32(id.y);
    let i = cell(x, y);
    let f = flux[i];
    let from_l = flux[cell(x - 1, y)].y; let from_r = flux[cell(x + 1, y)].x;
    let from_t = flux[cell(x, y - 1)].w; let from_b = flux[cell(x, y + 1)].z;
    // At the border the neighbour is the cell itself: nothing flows in from outside.
    let edge_l = x == 0; let edge_r = x == i32(p.n) - 1; let edge_t = y == 0; let edge_b = y == i32(p.n) - 1;
    let in_l = select(from_l, 0.0, edge_l); let in_r = select(from_r, 0.0, edge_r);
    let in_t = select(from_t, 0.0, edge_t); let in_b = select(from_b, 0.0, edge_b);
    let out_l = select(f.x, 0.0, edge_l); let out_r = select(f.y, 0.0, edge_r);
    let out_t = select(f.z, 0.0, edge_t); let out_b = select(f.w, 0.0, edge_b);
    let old = d[i];
    // The diagonals: out of the cell towards a corner that exists, and in from the corner cells.
    let ok_l = x > 0; let ok_r = x < i32(p.n) - 1; let ok_t = y > 0; let ok_b = y < i32(p.n) - 1;
    let g2 = flux2[i];
    let o_tl = select(0.0, g2.x, ok_l && ok_t); let o_tr = select(0.0, g2.y, ok_r && ok_t);
    let o_bl = select(0.0, g2.z, ok_l && ok_b); let o_br = select(0.0, g2.w, ok_r && ok_b);
    let i_tl = select(0.0, flux2[cell(x - 1, y - 1)].w, ok_l && ok_t); let i_tr = select(0.0, flux2[cell(x + 1, y - 1)].z, ok_r && ok_t);
    let i_bl = select(0.0, flux2[cell(x - 1, y + 1)].y, ok_l && ok_b); let i_br = select(0.0, flux2[cell(x + 1, y + 1)].x, ok_r && ok_b);
    let now = max(0.0, old + p.dt * (in_l + in_r + in_t + in_b - out_l - out_r - out_t - out_b + i_tl + i_tr + i_bl + i_br - o_tl - o_tr - o_bl - o_br) / (p.dx * p.dx));
    d[i] = now;
    let mean = max(0.5 * (old + now), 0.02);
    let vx = 0.5 * (in_l - out_l + out_r - in_r) + 0.5 * DIAG * (o_tr + o_br - o_tl - o_bl + i_tl + i_bl - i_tr - i_br);
    let vy = 0.5 * (in_t - out_t + out_b - in_b) + 0.5 * DIAG * (o_bl + o_br - o_tl - o_tr + i_tl + i_tr - i_bl - i_br);
    var v = vec2f(vx, vy) / (p.dx * mean);
    // Water never moves a whole cell or more in one step (the sediment would skip cells and be lost), nor faster than a torrent.
    let vmax = min(0.9 * p.dx / p.dt, 5.0);
    let speed = length(v);
    if (speed > vmax) { v = v * (vmax / speed); }
    vel[i] = v;
}

// Erode or deposit by comparing the carrying capacity with the sediment the water holds.
@compute @workgroup_size(8, 8)
fn erode_pass(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let x = i32(id.x); let y = i32(id.y);
    let i = cell(x, y);
    // A Sobel gradient: the plain central difference cannot see a height pattern that alternates cell by cell.
    let gx = ((b[cell(x + 1, y - 1)] + 2.0 * b[cell(x + 1, y)] + b[cell(x + 1, y + 1)]) - (b[cell(x - 1, y - 1)] + 2.0 * b[cell(x - 1, y)] + b[cell(x - 1, y + 1)])) / (8.0 * p.dx);
    let gy = ((b[cell(x - 1, y + 1)] + 2.0 * b[cell(x, y + 1)] + b[cell(x + 1, y + 1)]) - (b[cell(x - 1, y - 1)] + 2.0 * b[cell(x, y - 1)] + b[cell(x + 1, y - 1)])) / (8.0 * p.dx);
    let tilt = max(length(vec2f(gx, gy)) / sqrt(1.0 + gx * gx + gy * gy), p.min_tilt);
    // Little water, little erosion: the capacity fades out below a few centimetres of depth.
    let wet = clamp(d[i] * 20.0, 0.0, 1.0);
    let capacity = p.kc * tilt * length(vel[i]) * wet;
    let held = ss[i].x;
    let mat = m[i];
    // Hard ground resists, loose sediment on it does not: the more loose sediment (up to 20 cm), the less the hardness counts.
    let bed = 1.0 - 0.95 * mat.x;
    let erodibility = bed + (1.0 - bed) * clamp(mat.w / 0.2, 0.0, 1.0);
    if (capacity > held) {
        let amount = min(p.ks * erodibility * (capacity - held), p.max_step) * mat.z;
        db[i] = -amount;
        ss[i].y = held + amount;
    } else {
        let amount = p.kd * (held - capacity) * mat.z;
        db[i] = amount;
        ss[i].y = held - amount;
    }
}

// Sediment moves with the water (looked up where the water came from), the ground takes the change, water evaporates
// and rain falls (here, not in the flux pass: that pass reads its neighbours' water).
@compute @workgroup_size(8, 8)
fn transport_pass(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let x = i32(id.x); let y = i32(id.y);
    let i = cell(x, y);
    let src = vec2f(f32(x), f32(y)) - vel[i] * p.dt / p.dx;
    let fx = clamp(src.x, 0.0, f32(p.n) - 1.001); let fy = clamp(src.y, 0.0, f32(p.n) - 1.001);
    let x0 = i32(fx); let y0 = i32(fy);
    let ax = fx - f32(x0); let ay = fy - f32(y0);
    let top = mix(ss[cell(x0, y0)].y, ss[cell(x0 + 1, y0)].y, ax);
    let bottom = mix(ss[cell(x0, y0 + 1)].y, ss[cell(x0 + 1, y0 + 1)].y, ax);
    ss[i].x = mix(top, bottom, ay);
    let change = db[i];
    b[i] = b[i] + change;
    // What is eroded comes off the loose sediment first; what is laid down joins it.
    m[i].w = max(0.0, m[i].w + change);
    d[i] = d[i] * (1.0 - p.ke * p.dt) + p.rain * m[i].y * p.dt;
}

// Thermal erosion: what each cell gives its lower neighbours and takes from its higher ones, in one go.
fn give(from_h: f32, to_h: f32, talus: f32) -> f32 {
    return max(0.0, from_h - to_h - talus) * p.rate * 0.25;
}

// How much height difference a cell stands next to a neighbour: soft ground at the angle of repose, hard ground steeper.
fn talus_at(i: u32) -> f32 {
    return mix(p.talus_h, p.talus_h_hard, m[i].x);
}

@compute @workgroup_size(8, 8)
fn thermal_calc(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let x = i32(id.x); let y = i32(id.y);
    let i = cell(x, y);
    let h = b[i];
    var delta = 0.0;
    for (var k = 0; k < 4; k = k + 1) {
        let dx = select(0, select(-1, 1, k == 1), k < 2);
        let dy = select(0, select(-1, 1, k == 3), k >= 2);
        let j = cell(x + dx, y + dy);
        if (j == i) { continue; }
        // Both cells of a pair work out the same amount: the steeper stance of the two, and the smaller mask.
        let talus = max(talus_at(i), talus_at(j));
        let take = min(m[i].z, m[j].z);
        delta = delta - give(h, b[j], talus) * take + give(b[j], h, talus) * take;
    }
    db[i] = delta;
}

@compute @workgroup_size(8, 8)
fn thermal_apply(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let i = cell(i32(id.x), i32(id.y));
    b[i] = b[i] + db[i];
}

// Whatever sediment is still in the water goes back onto the ground.
@compute @workgroup_size(8, 8)
fn finish(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let i = cell(i32(id.x), i32(id.y));
    b[i] = b[i] + ss[i].x;
    m[i].w = m[i].w + ss[i].x;
    ss[i].x = 0.0;
}
";

/// How much water passed through each cell: a pass of its own (its own bind group), so the hydraulic passes stay
/// within the default limit of 8 storage buffers.
const FLOW_SHADER: &str = "
struct P { n: u32, pad: u32, dx: f32, dt: f32, g: f32, rain: f32, kc: f32, ks: f32, kd: f32, ke: f32, min_tilt: f32, max_step: f32, talus_h: f32, rate: f32, damp: f32, talus_h_hard: f32 };
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> d: array<f32>;
@group(0) @binding(2) var<storage, read> vel: array<vec2f>;
@group(0) @binding(3) var<storage, read_write> flow: array<f32>;

@compute @workgroup_size(8, 8)
fn flow_pass(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.n || id.y >= p.n) { return; }
    let i = id.y * p.n + id.x;
    flow[i] = flow[i] + d[i] * length(vel[i]) * p.dt;
}
";

/// What an erosion run gives: the eroded heights (metres) and the water that flowed through each cell over the run
/// (metres of depth times metres travelled; see `ErosionMaps` for the 0..1 maps).
#[derive(Default)]
pub struct ErosionResult {
    pub heights: Vec<f32>,
    /// Water that flowed through each cell (empty: none).
    pub flow: Vec<f32>,
    /// Loose sediment left on the ground, in metres (empty: the input's sediment, if any, is passed on).
    pub sediment: Vec<f32>,
    /// Water standing in each cell in metres: lakes and the sea (empty: none).
    pub water: Vec<f32>,
}

/// The Blur node's settings: the radius, and whether it runs by itself.
fn blur_ui(ui: &mut eframe::egui::Ui, e: &mut Erosion) {
    let d = Erosion::default();
    auto_row(ui, e);
    crate::param(ui, "blur_m", "radius", "The Gaussian's radius (standard deviation) in metres: hard edges and steps soften over about twice this.", &mut e.blur_m, d.blur_m, 0.0..=100.0, 0.2, " m");
}

/// Learned Terrain (Landforms) settings per terrain type, (strength, guidance): the ones whose result matched held-out
/// real terrain of the type best, scale by scale from 8 to 64 m (the roughness of each band against the real one's), when
/// the input is the real terrain's large shapes (blurred over 32 m). Searched over strength 0.5 to 0.9 and guidance 1 to
/// 3 (docs/ml-terrain-results.md, "Suggested settings").
fn suggested_terrain(kind: &str) -> Option<(f32, f32)> {
    Some(match kind {
        "alpine" => (0.8, 1.0),
        "desert" => (0.8, 1.5),
        "badlands" => (0.8, 1.0),
        "hills" => (0.5, 3.0),
        "volcanic" => (0.9, 1.0),
        "karst" => (0.7, 1.0),
        "coastal" => (0.8, 1.5),
        "craters" => (0.8, 1.5),
        "fantasy" => (0.8, 1.0),
        "rocky" => (0.7, 1.5),
        "icelandic" => (0.6, 1.0),
        _ => return None,
    })
}

/// Learned Detail's fine stage after Learned Terrain (with its suggested settings), per terrain type: (guidance,
/// amount), searched the same way over guidance 1 and 2 and amount 1 to 3, scored on every band from 2 to 64 m.
/// Guidance 1 was within 0.01 of the best everywhere and costs half, so it is the one suggested. Tuned on 1 m grids; on
/// 2 m grids rocky and hills do best at 1 (alpine and desert keep theirs), so those two take 2, close to both.
fn suggested_detail(kind: &str) -> Option<(f32, f32)> {
    Some(match kind {
        "alpine" | "volcanic" | "coastal" | "craters" => (1.0, 3.0),
        "hills" | "rocky" | "badlands" | "fantasy" => (1.0, 2.0),
        "icelandic" => (1.0, 1.5),
        "desert" | "karst" => (1.0, 1.0),
        _ => return None,
    })
}

/// The "Suggested for <type>" button of the learned nodes: sets the node to `Erosion::suggested`.
fn suggest_button(ui: &mut eframe::egui::Ui, e: &mut Erosion) {
    let suggestion = e.suggested();
    let button = ui.add_enabled(suggestion.as_ref().is_some_and(|(s, _)| !s.same_as(e)), eframe::egui::Button::new(format!("Suggested for {}", e.detail_type)));
    let tip = match &suggestion {
        Some((_, what)) => format!("{what}: the settings that came closest to real {} terrain, scale by scale, in tests.", e.detail_type),
        None => "No suggested settings for this type.".into(),
    };
    if button.on_hover_text(tip).on_disabled_hover_text("These are the suggested settings.").clicked()
        && let Some((s, _)) = suggestion
    {
        *e = s;
        crate::multiedit::click("");
    }
}

/// The Learned Terrain node's settings: the terrain type, how much is new, steps and guidance.
fn generate_ui(ui: &mut eframe::egui::Ui, e: &mut Erosion) {
    let d = Erosion::default();
    auto_row(ui, e);
    let types: Vec<(String, &str)> = crate::landscape_detail::TYPES.iter().map(|t| (t.to_string(), *t)).collect();
    crate::param_choice(ui, "detail_type", "terrain type", "The kind of real terrain to make (shrunk 2:1, game scale).", &mut e.detail_type, d.detail_type.clone(), &types);
    suggest_button(ui, e);
    crate::param(ui, "gen_strength", "strength", "How much is new: 0 gives the input back; 0.5 to 0.9 keeps its layout and redraws it as faceted terrain of the type; 1 keeps only its mean height and relief.", &mut e.gen_strength, d.gen_strength, 0.0..=1.0, 0.005, "");
    crate::param(ui, "gen_steps", "steps", "Sampling steps at strength 1 (fewer below it): more is slower.", &mut e.gen_steps, d.gen_steps, 1..=64, 0.2, "");
    crate::param(ui, "gen_guidance", "guidance", "How strongly the terrain type shows: 1 is the model as trained; higher pushes it away from an average terrain. Other than 1, each step costs twice as long.", &mut e.gen_guidance, d.gen_guidance, 0.0..=8.0, 0.01, "");
    ui.label("Made at about 4 m cells and resampled to the grid. Add Learned Detail after it for the fine detail.");
}

/// The Learned Detail node's settings: the terrain type, then each stage on or off with its own steps, guidance and amount.
fn detail_ui(ui: &mut eframe::egui::Ui, e: &mut Erosion) {
    let d = Erosion::default();
    auto_row(ui, e);
    let types: Vec<(String, &str)> = crate::landscape_detail::TYPES.iter().map(|t| (t.to_string(), *t)).collect();
    crate::param_choice(ui, "detail_type", "terrain type", "The kind of real terrain whose detail is added.", &mut e.detail_type, d.detail_type.clone(), &types);
    suggest_button(ui, e);
    let names = [("Landforms: 16x to 4x", "Reads the input 16 times coarser and adds ridges, gullies and slopes back to 4 times coarser. Trained for 4 m output cells."),
                 ("Fine detail: 4x to the grid", "Reads the input (or the stage before) 4 times coarser and adds the finest detail back to the working grid. Trained for 1 m cells (a 1 km terrain at 1024)."),
                 ("Sharpen: finest grain", "Adds the finest grain on the working grid itself (no coarser copy), to the stages above or to the input. Trained for 1 m cells. Experimental: an early model.")];
    for (i, (name, tip)) in names.iter().enumerate() {
        let (s, ds) = (&mut e.detail_stages[i], d.detail_stages[i]);
        ui.separator();
        crate::setting_ui(ui, &format!("detail_stages/{i}/on"), |ui| ui.checkbox(&mut s.on, *name).on_hover_text(*tip));
        ui.add_enabled_ui(s.on, |ui| {
            ui.push_id(i, |ui| {
                crate::param(ui, &format!("detail_stages/{i}/steps"), "steps", "Sampling steps: more is slower.", &mut s.steps, ds.steps, 1..=64, 0.2, "");
                crate::param(ui, &format!("detail_stages/{i}/guidance"), "guidance", "How strongly the terrain type shows: 1 is the model as trained; higher pushes it away from an average terrain, so the types look more different and the detail stronger. Other than 1, each step costs twice as long.", &mut s.guidance, ds.guidance, 0.0..=8.0, 0.01, "");
                crate::param(ui, &format!("detail_stages/{i}/amount"), "amount", "How much of this stage's detail is kept: 0 none, 1 all, above 1 strengthened.", &mut s.amount, ds.amount, 0.0..=3.0, 0.01, "");
                let tip = match i {
                    0 => Some("How closely the input's shape is followed: 1 keeps it exactly; lower lets the model reshape it into landforms of the chosen type. Around 0.9 to 0.7 (default 0.8) the shapes stay and gain crags, gullies and channels; at 0.75 and below, hills up to about a kilometre across are replaced. Below 1 the result no longer matches the input exactly."),
                    1 => Some("How closely the shape this stage reads is followed: 1 keeps it exactly; lower lets the model reshape slopes and crags up to a few hundred metres across. 0.95 to 0.6 adds a pebbly texture; around 0.5 to 0.3 it reshapes into rough ground (on steep input: crags on rocky, faceted slopes elsewhere); towards 0 smoother. 1 is usually best. Below 1 the result no longer matches the input exactly."),
                    _ => None,
                };
                if let Some(tip) = tip {
                    crate::param(ui, &format!("detail_stages/{i}/adherence"), "adherence", tip, &mut s.adherence, ds.adherence, 0.0..=1.0, 0.005, "");
                }
            });
        });
    }
}

/// Erodes `heights` (`n` x `n` metres, rows along y) on a grid whose cells are `cell_m` metres apart, with none of the
/// optional maps.
#[cfg(test)]
pub fn erode(device: &wgpu::Device, queue: &wgpu::Queue, heights: &[f32], n: usize, cell_m: f32, e: &Erosion, progress: &Progress) -> Result<ErosionResult, String> {
    erode_inputs(device, queue, &GridInputs::new(heights, n, cell_m), e, progress)
}

/// Runs the node's mode on `inputs`.
pub fn erode_inputs(device: &wgpu::Device, queue: &wgpu::Queue, inputs: &GridInputs, e: &Erosion, progress: &Progress) -> Result<ErosionResult, String> {
    let (heights, n, cell_m) = (inputs.heights, inputs.n, inputs.cell_m);
    match e.kind {
        ErosionKind::Droplet | ErosionKind::StreamPower | ErosionKind::Strata | ErosionKind::Flow | ErosionKind::Coast if heights.len() != n * n => return Err("the grid has the wrong size".into()),
        ErosionKind::Droplet => return crate::landscape_droplet::run(inputs, &e.droplet, progress),
        ErosionKind::StreamPower => return crate::landscape_stream::run(inputs, &e.stream, progress),
        ErosionKind::Strata => return crate::landscape_strata::run(inputs, &e.strata, progress),
        ErosionKind::Flow => return crate::landscape_flow::run(inputs, &e.flow_fill, progress),
        ErosionKind::Coast => return crate::landscape_coast::run(inputs, &e.coast, progress),
        // Slides alone are the slide passes of the water simulation with no water iterations.
        ErosionKind::Thermal => {
            let slides = Erosion { kind: ErosionKind::Water, iterations: 0, thermal_iterations: e.thermal.iterations, talus_deg: e.thermal.repose_deg, ..e.clone() };
            return hydraulic(device, queue, inputs, &slides, e.thermal.hard_repose_deg, progress);
        }
        _ => {}
    }
    if e.kind == ErosionKind::Wind {
        return crate::landscape_wind::erode_wind(device, queue, inputs, e, progress);
    }
    if e.kind == ErosionKind::Blur {
        let sigma = e.blur_m / cell_m;
        let heights = if sigma < 0.1 || heights.len() != n * n { heights.to_vec() } else { crate::landscape_detail::gauss(heights, n, n, sigma) };
        return Ok(ErosionResult { heights, flow: vec![0.0; n * n], ..Default::default() });
    }
    if e.kind == ErosionKind::Detail {
        return crate::landscape_detail::detail(device, queue, heights, n, cell_m, e, 0, progress);
    }
    if e.kind == ErosionKind::Generate {
        return crate::landscape_detail::terrain(device, queue, heights, n, cell_m, e, 0, progress);
    }
    // Hard ground stands this much steeper than the angle of repose.
    hydraulic(device, queue, inputs, e, (e.talus_deg + HARD_REPOSE_BONUS_DEG).min(85.0), progress)
}

/// How many degrees steeper than the angle of repose fully hard ground stands in the water and wind modes.
pub(crate) const HARD_REPOSE_BONUS_DEG: f32 = 30.0;

/// The water simulation and the slides after it on `inputs` (with no water iterations: slides alone). `hard_repose_deg`
/// is the angle fully hard ground stands at; soft ground stands at `e.talus_deg`.
fn hydraulic(device: &wgpu::Device, queue: &wgpu::Queue, inputs: &GridInputs, e: &Erosion, hard_repose_deg: f32, progress: &Progress) -> Result<ErosionResult, String> {
    let (heights, n, cell_m) = (inputs.heights, inputs.n, inputs.cell_m);
    if heights.len() != n * n {
        return Err("the grid has the wrong size".into());
    }
    if n > max_resolution(device) {
        return Err(format!("{n} x {n} needs buffers larger than this GPU allows; use a smaller working resolution"));
    }
    let cells = (n * n) as u64;
    let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
    let buffer = |per_cell: u64| device.create_buffer(&wgpu::BufferDescriptor { label: None, size: cells * per_cell * 4, usage: storage, mapped_at_creation: false });
    let b = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(heights), usage: storage });
    let (d, ss, db, flux, vel, flux2) = (buffer(1), buffer(2), buffer(1), buffer(4), buffer(2), buffer(4));
    for buf in [&d, &ss, &db, &flux, &vel, &flux2] {
        queue.write_buffer(buf, 0, &vec![0u8; (buf.size()) as usize]);
    }
    // Per cell: hardness, rain multiplier, mask and loose sediment (see the shader).
    let material: Vec<[f32; 4]> = (0..n * n).map(|i| [inputs.hardness_at(i), inputs.rain_at(i), inputs.mask_at(i), inputs.sediment_at(i)]).collect();
    let m = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&material), usage: storage });
    let base = Params {
        n: n as u32,
        pad: 0,
        dx: cell_m,
        dt: 0.1,
        g: 9.81,
        rain: e.rain,
        kc: e.capacity,
        ks: e.dissolve,
        kd: e.deposit,
        ke: e.evaporation,
        min_tilt: 0.05,
        max_step: 0.2,
        talus_h: e.talus_deg.to_radians().tan() * cell_m,
        rate: 1.0,
        damp: 0.995,
        talus_h_hard: hard_repose_deg.to_radians().tan() * cell_m,
    };
    // The last fifth of the iterations has no rain and evaporates faster, so the sediment settles.
    let settle = Params { rain: 0.0, ke: e.evaporation * 4.0, ..base };
    let uniform = |p: &Params| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::bytes_of(p), usage: wgpu::BufferUsages::UNIFORM });
    let (u_rain, u_settle) = (uniform(&base), uniform(&settle));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("erosion"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    let storage_entry = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None }, count: None };
    let mut entries = vec![wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None }];
    entries.extend((1..9).map(storage_entry));
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &entries });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
    let pipeline = |entry: &str| device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: Some(&layout), module: &module, entry_point: Some(entry), compilation_options: Default::default(), cache: None });
    let (flux_pass, water_pass, erode_pass, transport_pass, thermal_calc, thermal_apply, finish) = (pipeline("flux_pass"), pipeline("water_pass"), pipeline("erode_pass"), pipeline("transport_pass"), pipeline("thermal_calc"), pipeline("thermal_apply"), pipeline("finish"));
    let bind = |u: &wgpu::Buffer| {
        let bufs = [u, &b, &d, &ss, &db, &flux, &vel, &flux2, &m];
        let entries: Vec<wgpu::BindGroupEntry> = bufs.iter().enumerate().map(|(k, buf)| wgpu::BindGroupEntry { binding: k as u32, resource: buf.as_entire_binding() }).collect();
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &bgl, entries: &entries })
    };
    let (g_rain, g_settle) = (bind(&u_rain), bind(&u_settle));
    // The flow pass: water depth and velocity read, flow added up.
    let flow = buffer(1);
    queue.write_buffer(&flow, 0, &vec![0u8; flow.size() as usize]);
    let flow_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("erosion flow"), source: wgpu::ShaderSource::Wgsl(FLOW_SHADER.into()) });
    let read_entry = |binding| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }, count: None };
    let flow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("erosion flow"), entries: &[entries[0], read_entry(1), read_entry(2), storage_entry(3)] });
    let flow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("erosion flow"), bind_group_layouts: &[Some(&flow_bgl)], immediate_size: 0 });
    let flow_pass = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some("flow_pass"), layout: Some(&flow_layout), module: &flow_module, entry_point: Some("flow_pass"), compilation_options: Default::default(), cache: None });
    let g_flow = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("erosion flow"),
        layout: &flow_bgl,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: u_rain.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: d.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: vel.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 3, resource: flow.as_entire_binding() },
        ],
    });
    let groups = (n as u32).div_ceil(8);
    let hydraulic = e.iterations;
    let settling = e.iterations / 5;
    let total = hydraulic + settling + e.thermal_iterations;
    let mut done = 0u32;
    while done < total {
        let batch = (total - done).min(20);
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            for it in done..done + batch {
                let thermal = it >= hydraulic + settling;
                if thermal {
                    pass.set_bind_group(0, &g_rain, &[]);
                    for pipe in [&thermal_calc, &thermal_apply] {
                        pass.set_pipeline(pipe);
                        pass.dispatch_workgroups(groups, groups, 1);
                    }
                } else {
                    pass.set_bind_group(0, if it < hydraulic { &g_rain } else { &g_settle }, &[]);
                    for pipe in [&flux_pass, &water_pass, &erode_pass, &transport_pass] {
                        pass.set_pipeline(pipe);
                        pass.dispatch_workgroups(groups, groups, 1);
                    }
                    // Flow is counted while it rains (the settling steps would only add still water).
                    if it < hydraulic {
                        pass.set_bind_group(0, &g_flow, &[]);
                        pass.set_pipeline(&flow_pass);
                        pass.dispatch_workgroups(groups, groups, 1);
                    }
                }
                // The sediment goes back on the ground when the water part is over.
                if it + 1 == hydraulic + settling {
                    pass.set_bind_group(0, &g_rain, &[]);
                    pass.set_pipeline(&finish);
                    pass.dispatch_workgroups(groups, groups, 1);
                }
            }
        }
        queue.submit([enc.finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("{e:?}"))?;
        done += batch;
        progress.store((done * 1000 / total.max(1)) as u32, Ordering::Relaxed);
    }
    let read_back = |src: &wgpu::Buffer| -> Result<Vec<f32>, String> {
        let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: cells * 4, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(src, 0, &read, 0, cells * 4);
        queue.submit([enc.finish()]);
        read.map_async(wgpu::MapMode::Read, .., |r| r.expect("map erosion result"));
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("{e:?}"))?;
        let view = read.get_mapped_range(..).map_err(|e| format!("{e:?}"))?;
        Ok(bytemuck::cast_slice(&view).to_vec())
    };
    // The loose sediment is the fourth component of the material buffer.
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: cells * 16, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(&m, 0, &read, 0, cells * 16);
    queue.submit([enc.finish()]);
    read.map_async(wgpu::MapMode::Read, .., |r| r.expect("map erosion material"));
    device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("{e:?}"))?;
    let sediment: Vec<f32> = {
        let view = read.get_mapped_range(..).map_err(|e| format!("{e:?}"))?;
        bytemuck::cast_slice::<u8, f32>(&view).chunks(4).map(|c| c[3]).collect()
    };
    Ok(ErosionResult { heights: read_back(&b)?, flow: read_back(&flow)?, sediment, ..Default::default() })
}

/// The 0..1 maps an erosion run leaves besides the height: where water ran (flow, on a log scale, since rivers carry
/// orders of magnitude more than slopes), where material was laid down (deposition) and where it was taken away
/// (wear). Deposition and wear come from comparing the heights before and after, so they cover thermal erosion too
/// (scree fans and their sources).
pub struct ErosionMaps {
    pub flow: Vec<f32>,
    pub deposition: Vec<f32>,
    pub wear: Vec<f32>,
}

/// `values` over their 99th percentile, 0 to 1: a high percentile rather than the maximum, so a few extreme cells don't
/// make the rest of a map dark.
fn scaled_by_top(values: Vec<f32>) -> Vec<f32> {
    let top = percentile(&values, 0.99).max(1e-6);
    values.iter().map(|v| (v / top).clamp(0.0, 1.0)).collect()
}

impl ErosionMaps {
    pub fn new(before: &[f32], result: &ErosionResult) -> ErosionMaps {
        let change: Vec<f32> = result.heights.iter().zip(before).map(|(a, b)| a - b).collect();
        // A mode with no water leaves `flow` empty: the map is zero.
        let flow: Vec<f32> = if result.flow.len() == before.len() { result.flow.iter().map(|f| (1.0 + f.max(0.0) * 100.0).ln()).collect() } else { vec![0.0; before.len()] };
        ErosionMaps {
            flow: scaled_by_top(flow),
            deposition: scaled_by_top(change.iter().map(|c| c.max(0.0)).collect()),
            wear: scaled_by_top(change.iter().map(|c| (-c).max(0.0)).collect()),
        }
    }
}

/// The maps a node of `kind` outputs, in the order of its output pins. The height and the sediment are in the graph's
/// units (`k` metres to the unit); flow, deposition, wear and water are 0..1 maps (see `ErosionMaps`); a Strata node's
/// output is its hardness map. `before` is the input's heights and `input_sediment` its loose sediment, both in metres:
/// a mode that leaves the sediment alone passes the input's on.
pub fn outputs(kind: ErosionKind, before: &[f32], input_sediment: Option<&[f32]>, result: &ErosionResult, k: f32) -> Vec<Vec<f32>> {
    let cells = before.len();
    let maps = if kind == ErosionKind::Strata { ErosionMaps { flow: Vec::new(), deposition: Vec::new(), wear: Vec::new() } } else { ErosionMaps::new(before, result) };
    kind.outputs()
        .iter()
        .map(|slot| match slot {
            Slot::Height => result.heights.iter().map(|m| m / k).collect(),
            Slot::Flow => maps.flow.clone(),
            Slot::Deposition => maps.deposition.clone(),
            Slot::Wear => maps.wear.clone(),
            Slot::Sediment => {
                let metres = if result.sediment.len() == cells { Some(&result.sediment[..]) } else { input_sediment };
                metres.map_or_else(|| vec![0.0; cells], |m| m.iter().map(|v| v / k).collect())
            }
            Slot::Water => if result.water.len() == cells { scaled_by_top(result.water.clone()) } else { vec![0.0; cells] },
            Slot::Hardness => result.heights.iter().map(|v| v.clamp(0.0, 1.0)).collect(),
        })
        .collect()
}

/// The value below which `fraction` of the positive values lie (0 when there are none).
fn percentile(values: &[f32], fraction: f32) -> f32 {
    let mut positive: Vec<f32> = values.iter().copied().filter(|v| *v > 0.0).collect();
    if positive.is_empty() {
        return 0.0;
    }
    let k = ((positive.len() - 1) as f32 * fraction) as usize;
    *positive.select_nth_unstable_by(k, |a, b| a.total_cmp(b)).1
}
