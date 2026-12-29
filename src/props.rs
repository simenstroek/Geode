//! The side-panel property editors: node parameters, preview settings, curve and pattern widgets.

use crate::graph::{self, Graph, MathOp, NodeKind, Tiling};
use crate::{meshapp, meshgraph_ui, Lighting, Preview, PRIMS};
use eframe::egui;

/// Small icon button that puts `value` back to `default`; disabled while it already is.
pub(crate) fn reset<T: PartialEq>(ui: &mut egui::Ui, value: &mut T, default: T) {
    reset_button(ui, value, default, false);
}

/// `reset`, also enabled while `mixed` (the selected nodes differ in the value, so resetting changes some of them).
pub(crate) fn reset_button<T: PartialEq>(ui: &mut egui::Ui, value: &mut T, default: T, mixed: bool) {
    let icon = egui::Image::new(egui::include_image!("../assets/icons/restart-alt.svg"))
        .fit_to_exact_size(egui::vec2(14.0, 14.0))
        .tint(ui.visuals().text_color());
    let btn = ui.add_enabled(mixed || *value != default, egui::Button::image(icon).frame(false));
    if btn.on_hover_text("Reset to default").clicked() {
        *value = default;
    }
}

/// Draws the controls of the node setting `key` (its path in the node's settings, see `multiedit`). While several nodes
/// are edited together and differ in it, the controls are drawn in the warning tone, and a click on them gives every node
/// the value shown.
pub(crate) fn setting_ui<R>(ui: &mut egui::Ui, key: &str, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    crate::multiedit::seen(key);
    if !crate::multiedit::active() {
        return add_contents(ui);
    }
    // A scope for every setting, mixed or not, so the widgets keep their ids when the setting stops being mixed mid-drag.
    let mixed = crate::multiedit::is_mixed(key);
    let inner = ui.scope(|ui| {
        if mixed {
            ui.visuals_mut().override_text_color = Some(crate::tone::WARNING);
        }
        add_contents(ui)
    });
    if mixed && ui.input(|i| i.pointer.primary_released()) && ui.rect_contains_pointer(inner.response.rect) {
        crate::multiedit::click(key);
    }
    inner.inner
}

/// `row` for the node setting `key` (see `setting_ui`).
pub(crate) fn setting<T: PartialEq>(ui: &mut egui::Ui, key: &str, value: &mut T, default: T, widget: impl FnOnce(&mut egui::Ui, &mut T)) {
    let mixed = crate::multiedit::is_mixed(key);
    setting_ui(ui, key, |ui| {
        ui.horizontal(|ui| {
            reset_button(ui, value, default, mixed);
            widget(ui, value);
        });
    });
}

/// Width of the label column of a `param_row`, so every field of a panel starts at the same x.
const PARAM_LABEL_WIDTH: f32 = 112.0;

/// The label column of a parameter row: `label` in a fixed width (cut short with an ellipsis when it does not fit), with
/// `tip` shown on hover.
pub(crate) fn param_label(ui: &mut egui::Ui, label: &str, tip: &str) -> egui::Response {
    ui.allocate_ui_with_layout(egui::vec2(PARAM_LABEL_WIDTH, ui.spacing().interact_size.y), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(PARAM_LABEL_WIDTH);
        ui.add(egui::Label::new(label).truncate()).on_hover_text(tip)
    })
    .inner
}

/// A row for the node setting `key`: a reset button, `label` in its own column (with `tip` on hover) and the widget
/// beside it, which gets the rest of the row. The label is not inside the field, so every field has the same width.
pub(crate) fn param_row<T: PartialEq>(ui: &mut egui::Ui, key: &str, label: &str, tip: &str, value: &mut T, default: T, widget: impl FnOnce(&mut egui::Ui, &mut T)) {
    let mixed = crate::multiedit::is_mixed(key);
    setting_ui(ui, key, |ui| {
        ui.horizontal(|ui| {
            reset_button(ui, value, default, mixed);
            param_label(ui, label, tip);
            widget(ui, value);
        });
    });
}

/// Adds `widget` over the rest of the row (for the widget of a `param_row`).
pub(crate) fn fill(ui: &mut egui::Ui, widget: impl egui::Widget) -> egui::Response {
    ui.add_sized([ui.available_width(), ui.spacing().interact_size.y], widget)
}

/// A number setting: a drag field over `range`, `speed` per pixel and `suffix` (a unit) after the value.
#[allow(clippy::too_many_arguments)]
pub(crate) fn param<T: PartialEq + egui::emath::Numeric>(ui: &mut egui::Ui, key: &str, label: &str, tip: &str, value: &mut T, default: T, range: std::ops::RangeInclusive<T>, speed: f64, suffix: &str) {
    param_row(ui, key, label, tip, value, default, |ui, v| {
        let size = [ui.available_width(), ui.spacing().interact_size.y];
        ui.add_sized(size, crate::numexpr::drag(v).range(range).speed(speed).suffix(suffix)).on_hover_text(tip);
    });
}

/// A yes/no setting: the label column and a check box.
pub(crate) fn param_bool(ui: &mut egui::Ui, key: &str, label: &str, tip: &str, value: &mut bool, default: bool) {
    param_row(ui, key, label, tip, value, default, |ui, v| _ = ui.checkbox(v, "").on_hover_text(tip));
}

/// A setting chosen from a list: the label column and a drop-down as wide as the rest of the row.
pub(crate) fn param_choice<T: PartialEq + Clone>(ui: &mut egui::Ui, key: &str, label: &str, tip: &str, value: &mut T, default: T, options: &[(T, &str)]) {
    param_row(ui, key, label, tip, value, default, |ui, v| {
        let shown = options.iter().find(|(o, _)| o == v).map_or("", |(_, name)| name);
        egui::ComboBox::from_id_salt(("param", key)).selected_text(shown).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
            for (option, name) in options {
                ui.selectable_value(v, option.clone(), *name);
            }
        })
        .response
        .on_hover_text(tip);
    });
}

/// A row with a reset button in front of the widget.
pub(crate) fn row<T: PartialEq>(ui: &mut egui::Ui, value: &mut T, default: T, widget: impl FnOnce(&mut egui::Ui, &mut T)) {
    ui.horizontal(|ui| {
        reset(ui, value, default);
        widget(ui, value);
    });
}

/// A small button that shows a numeric parameter as an input pin on the node (greying its field out); true while exposed.
pub(crate) fn pin_toggle(ui: &mut egui::Ui, pins: &mut Vec<String>, name: &str) -> bool {
    let on = pins.iter().any(|n| n == name);
    // Some of the selected nodes show the pin and others do not: the button is in the warning tone.
    let mixed = crate::multiedit::pin_is_mixed(name);
    let tip = match (mixed, on) {
        (true, _) => "Some of the selected nodes show this input pin and others do not. Click to show or hide it on all of them.",
        (false, true) => "Exposed as an input pin: the field is the value while nothing is connected. Click to hide the pin.",
        (false, false) => "Show as an input pin",
    };
    let tint = if mixed { crate::tone::WARNING } else { ui.visuals().text_color() };
    let icon = egui::Image::new(egui::include_image!("../assets/icons/input.svg")).fit_to_exact_size(egui::vec2(14.0, 14.0)).tint(tint);
    if ui.add(egui::Button::image(icon).selected(on)).on_hover_text(tip).clicked() {
        if on { pins.retain(|n| n != name) } else { pins.push(name.to_string()) }
    }
    pins.iter().any(|n| n == name)
}

/// The setting a pin's field holds: the pin's name, except for the per-axis counts, which are elements of `counts`.
fn pin_setting(name: &str) -> &str {
    match name {
        "count_x" => "counts/0",
        "count_y" => "counts/1",
        "count_z" => "counts/2",
        name => name,
    }
}

/// `row` for a numeric parameter that can also be an input pin; `name` is the pin's name.
pub(crate) fn prow<T: PartialEq>(ui: &mut egui::Ui, pins: &mut Vec<String>, name: &str, value: &mut T, default: T, widget: impl FnOnce(&mut egui::Ui, &mut T)) {
    let key = pin_setting(name);
    let mixed = crate::multiedit::is_mixed(key);
    setting_ui(ui, key, |ui| {
        ui.horizontal(|ui| {
            reset_button(ui, value, default, mixed);
            let on = pin_toggle(ui, pins, name);
            ui.add_enabled_ui(!on, |ui| widget(ui, value));
        });
    });
}

/// A drag field with a pin button in front.
fn pin_drag(ui: &mut egui::Ui, pins: &mut Vec<String>, name: &str, value: &mut f32, prefix: String) {
    let on = pin_toggle(ui, pins, name);
    ui.add_enabled(!on, crate::numexpr::drag_at_least(value, 1.0).update_while_editing(false).range(1.0f32..=64.0f32).speed(0.1).prefix(prefix));
}

/// The lowest noise frequency that can be typed: one cell per 1000 tiles.
const MIN_FREQUENCY: f32 = 0.001;

/// A noise's frequency. The slider covers the usual values and typing goes past either end, down to `MIN_FREQUENCY`.
fn frequency_slider(ui: &mut egui::Ui, v: &mut f32) {
    let slider = crate::numexpr::open_slider(v, 0.01..=32.0, MIN_FREQUENCY as f64).logarithmic(true).text("frequency (cells/tile)");
    let changed = ui.add(slider).on_hover_text("Cells per unit of position. Below 1 the features are larger than a unit: 0.1 makes them about 10 units across. Only whole numbers tile. Type a number to go past the slider's ends.").changed();
    if changed {
        // Dragging the number itself has no lower end.
        *v = v.max(MIN_FREQUENCY);
    }
}

/// The output multiplier of a Noise, Pattern or Grid node (saves a Multiply node, for example for a warp offset).
pub(crate) fn amount_row(ui: &mut egui::Ui, pins: &mut Vec<String>, amount: &mut f32) {
    prow(ui, pins, "amount", amount, 1.0, |ui, v| {
        ui.add(crate::numexpr::drag(v).update_while_editing(false).range(-1000.0f32..=1000.0f32).speed(0.005).prefix("amplitude × "))
            .on_hover_text("The node's output is multiplied by this: 0.01 gives a small offset for domain warping without a Multiply node.");
    });
}

/// The tabs of the side panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum SideTab {
    #[default]
    View3d,
    Slice,
    Mesh,
}

impl SideTab {
    pub(crate) fn icon(self) -> &'static str {
        match self {
            SideTab::View3d => "view_3d",
            SideTab::Slice => "slice",
            SideTab::Mesh => "mesh",
        }
    }

    pub(crate) const ALL: [(SideTab, &'static str); 3] = [(SideTab::View3d, "3D view"), (SideTab::Slice, "Slice"), (SideTab::Mesh, "Mesh")];
}

/// The viewport settings of one tab (the Mesh tab is drawn by `App::mesh_props`).
pub(crate) fn preview_props(ui: &mut egui::Ui, pv: &mut Preview, mesh_loaded: bool, has_color: bool, tab: SideTab) {
    let d = Preview::default();
    match tab {
        SideTab::View3d => {
    row(ui, &mut pv.cloud, d.cloud, |ui, v| {
        ui.selectable_value(v, false, "Solid");
        ui.selectable_value(v, true, "Cloud");
    });
    row(ui, &mut pv.prim, d.prim, |ui, v| {
        let shown = PRIMS.get(*v as usize).copied().unwrap_or("Mesh");
        egui::ComboBox::from_label("shape").selected_text(shown).show_ui(ui, |ui| {
            for (i, name) in PRIMS.iter().enumerate() {
                ui.selectable_value(v, i as u32, *name);
            }
            if mesh_loaded {
                ui.selectable_value(v, meshapp::MESH_PRIM, "Mesh");
            }
        });
    });
    row(ui, &mut pv.prim_size, d.prim_size, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.25..=2.0).text("shape size")));
    row(ui, &mut pv.amount, d.amount, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).clamping(egui::SliderClamping::Never).text("displacement")));
    row(ui, &mut pv.tile_size, d.tile_size, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.25..=4.0).logarithmic(true).clamping(egui::SliderClamping::Never).text("tile size")));
    row(ui, &mut pv.seed, d.seed, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0..=100).text("global seed")));
    if pv.cloud {
        row(ui, &mut pv.cloud_density, d.cloud_density, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.5..=64.0).logarithmic(true).text("cloud density")));
    } else {
        row(ui, &mut pv.step_scale, d.step_scale, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.1..=1.0).text("step safety")));
        row(ui, &mut pv.render_scale, d.render_scale, |ui, v| {
            ui.horizontal(|ui| {
                ui.label("render resolution");
                for (s, label) in [(1.0, "Full"), (0.5, "Half"), (0.25, "Quarter")] {
                    ui.selectable_value(v, s, label);
                }
            });
        });
        row(ui, &mut pv.max_steps, d.max_steps, |ui, v| _ = ui.add(crate::numexpr::slider(v, 32..=600).logarithmic(true).text("max march steps")));
        }
        }
        SideTab::Slice => {
    row(ui, &mut pv.slice_axis, d.slice_axis, |ui, v| {
        ui.label("axis");
        for (i, name) in ["X", "Y", "Z"].iter().enumerate() {
            ui.selectable_value(v, i as u32, *name);
        }
    });
    row(ui, &mut pv.slice_pos, d.slice_pos, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("position")));
    if has_color {
        row(ui, &mut pv.slice_color, d.slice_color, |ui, v| _ = ui.checkbox(v, "colour output").on_hover_text("Show the Colour Output instead of the density."));
    }
    row(ui, &mut pv.heatmap, d.heatmap, |ui, v| {
        ui.selectable_value(v, false, "Grayscale");
        ui.selectable_value(v, true, "Heatmap");
    });
    row(ui, &mut pv.tiles_2x2, d.tiles_2x2, |ui, v| _ = ui.checkbox(v, "show 2×2 tiles"));
        }
        SideTab::Mesh => {}
    }
}

/// A heading of the look menu, with what it applies to at the right.
fn look_heading(ui: &mut egui::Ui, title: &str, scope: &str) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.strong(title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.weak(scope));
    });
    ui.separator();
}

/// A slider and its number over the rest of the row, both named after the row's `label`.
fn slide(ui: &mut egui::Ui, label: egui::Id, value: &mut f32, range: std::ops::RangeInclusive<f32>, suffix: &str) {
    ui.spacing_mut().slider_width = ui.available_width() - 64.0;
    ui.add(egui::Slider::new(value, range.clone()).show_value(false)).labelled_by(label);
    ui.add_sized([ui.available_width(), ui.spacing().interact_size.y], crate::numexpr::drag(value).speed((range.end() - range.start()) * 0.002).range(range).max_decimals(if suffix.is_empty() { 2 } else { 1 }).suffix(suffix)).labelled_by(label);
}

/// A row of the look menu: a reset button, `label` in its own column, and a slider.
fn look_slider(ui: &mut egui::Ui, label: &str, tip: &str, value: &mut f32, default: f32, range: std::ops::RangeInclusive<f32>, suffix: &str) {
    ui.horizontal(|ui| {
        reset(ui, value, default);
        let label = param_label(ui, label, tip);
        slide(ui, label.id, value, range, suffix);
    });
}

/// A colour button. Showing one rounds the colour it is given, so only a picked one is kept.
fn swatch(ui: &mut egui::Ui, color: &mut [f32; 3]) {
    let mut shown = *color;
    if ui.color_edit_button_rgb(&mut shown).changed() {
        *color = shown;
    }
}

/// Equal buttons across the menu, one of them chosen; the index of the one clicked.
pub(crate) fn segments(ui: &mut egui::Ui, names: &[&str], chosen: Option<usize>) -> Option<usize> {
    let mut clicked = None;
    ui.columns(names.len(), |columns| {
        for (i, (ui, name)) in columns.iter_mut().zip(names).enumerate() {
            if ui.add_sized([ui.available_width(), 24.0], egui::Button::new(*name).selected(chosen == Some(i)).frame_when_inactive(true)).clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// The toolbar button whose menu holds the viewport's material and lighting, which every tab's 3D view shares.
/// `matcaps`: the tab's view can show matcaps (the SDF Composer's and the Mesh graph's).
/// `effects`: the view's ambient occlusion and curvature (switch, amount) and whether it is orthographic, for a view that
/// has them.
pub(crate) fn look_button(ui: &mut egui::Ui, pv: &mut Preview, matcaps: bool, effects: Option<(&mut (bool, f32), &mut (bool, f32), &mut bool)>) {
    let button = crate::icons::button(ui, "lighting", "Material and lighting", None, true).on_hover_text("Material and lighting of the 3D view (never exported)");
    crate::toolbar::sticky_menu(&button, |ui| {
        ui.set_width(340.0);
        ui.visuals_mut().slider_trailing_fill = true;
        let matcap = matcaps && pv.matcap > 0;
        if matcaps {
            // The matcap to go back to.
            let last = egui::Id::unique("last matcap");
            if matcap {
                ui.data_mut(|d| d.insert_temp(last, pv.matcap));
            }
            match segments(ui, &["Lit material", "Matcap"], Some(matcap as usize)) {
                Some(0) => pv.matcap = 0,
                Some(_) if !matcap => pv.matcap = ui.data(|d| d.get_temp(last)).unwrap_or(1),
                _ => {}
            }
        }
        if matcap {
            look_heading(ui, "Matcap", "Composer and Mesh graph");
            crate::matcap::picker(ui, &mut pv.matcap);
        } else {
            look_heading(ui, "Material", "All tabs");
            material_props(ui, pv);
            look_heading(ui, "Light", "All tabs");
            lighting_props(ui, pv);
        }
        look_heading(ui, "Background", "All tabs");
        let ld = Lighting::default();
        param_row(ui, "", "Sky", "The background from top to bottom. A lit material also reflects it.", &mut pv.lighting.sky_top, ld.sky_top, swatch);
        param_row(ui, "", "Horizon", "The background's lower colour", &mut pv.lighting.sky_bottom, ld.sky_bottom, swatch);
        if let Some((occlusion, curvature, ortho)) = effects {
            look_heading(ui, "Effects", "This view");
            for (name, tip, (on, amount), default) in [
                ("Ambient occlusion", "Darkens creases and corners (about 0.3 ms a frame)", occlusion, crate::composer_gpu::OCCLUSION),
                ("Curvature", "Lightens ridges and darkens creases, so edges read at a glance", curvature, crate::composer_gpu::CURVATURE),
            ] {
                ui.horizontal(|ui| {
                    reset(ui, amount, default);
                    let label = ui.allocate_ui_with_layout(egui::vec2(140.0, ui.spacing().interact_size.y), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_width(140.0);
                        ui.checkbox(on, name).on_hover_text(tip)
                    });
                    ui.add_enabled_ui(*on, |ui| slide(ui, label.inner.id, amount, 0.0..=1.0, ""));
                });
            }
            look_heading(ui, "Camera", "This view");
            if let Some(i) = segments(ui, &["Perspective", "Orthographic"], Some(*ortho as usize)) {
                *ortho = i == 1;
            }
        }
    });
}

/// The viewport material (every tab's 3D view uses it).
fn material_props(ui: &mut egui::Ui, pv: &mut Preview) {
    let d = Preview::default();
    param_row(ui, "", "Colour", "The surface's colour; a metal's reflections take it too", &mut pv.color, d.color, swatch);
    look_slider(ui, "Roughness", "0: polished, with small sharp highlights. 1: matt.", &mut pv.roughness, d.roughness, 0.0..=1.0, "");
    look_slider(ui, "Metallic", "0: clay, plastic, stone. 1: bare metal.", &mut pv.metallic, d.metallic, 0.0..=1.0, "");
}

/// The viewport lighting (every tab's 3D view uses it).
fn lighting_props(ui: &mut egui::Ui, pv: &mut Preview) {
    let chosen = Lighting::PRESETS.iter().position(|(_, preset)| preset() == pv.lighting);
    if let Some(i) = segments(ui, &Lighting::PRESETS.map(|(name, _)| name), chosen) {
        pv.lighting = Lighting::PRESETS[i].1();
    }
    ui.add_space(4.0);
    let l = &mut pv.lighting;
    let ld = Lighting::default();
    look_slider(ui, "Sun strength", "How bright the sun is", &mut l.sun, ld.sun, 0.0..=3.0, "");
    param_row(ui, "", "Sun colour", "The sunlight's colour", &mut l.sun_color, ld.sun_color, swatch);
    look_slider(ui, "Sun direction", "Where the sun is around the model", &mut l.azimuth, ld.azimuth, 0.0..=360.0, "°");
    look_slider(ui, "Sun height", "How far the sun is above the horizon", &mut l.elevation, ld.elevation, -10.0..=90.0, "°");
    look_slider(ui, "Sky light", "Soft light from all around, and how bright the sky's reflection is", &mut l.ambient, ld.ambient, 0.0..=3.0, "");
    param_bool(ui, "", "Soft shadows", "The sun casts shadows (Noise graph and SDF Composer; slower)", &mut pv.shadows, false);
}

/// The per-node cache controls: preview-only, so they sit apart from the node's own parameters.
pub(crate) fn cache_props(ui: &mut egui::Ui, graph: &mut Graph, id: graph::NodeId, tiling: &std::collections::BTreeMap<graph::NodeId, Tiling>, total_bytes: u64) {
    ui.separator();
    let eligible = graph.cache_eligibility(id, tiling);
    let auto = {
        // Resolution "Auto" would pick, whatever is stored now.
        let mut probe = graph.clone();
        probe.nodes.get_mut(&id).unwrap().cache = Some(0);
        probe.cache_resolution(id)
    };
    let res = graph.cache_resolution(id);
    let node = graph.nodes.get_mut(&id).unwrap();
    let mut on = node.cache.is_some();
    ui.horizontal(|ui| {
        reset(ui, &mut node.cache, None);
        let r = ui.add_enabled(eligible.is_ok(), egui::Checkbox::new(&mut on, "Cache in preview"));
        let tip = match &eligible {
            Ok(()) => "Bakes everything upstream of this node into a 3D texture so the preview stays fast.\nExport always uses the full graph.".to_string(),
            Err(why) => format!("Can't cache: {why}"),
        };
        r.on_hover_text(tip);
    });
    if on != node.cache.is_some() {
        node.cache = on.then_some(0);
    }
    if let (Some(cur), Ok(())) = (node.cache, &eligible) {
        let label = |r: u32| if r == 0 { format!("Auto ({auto}³)") } else { format!("{r}³") };
        let mut sel = cur;
        ui.horizontal(|ui| {
            reset(ui, &mut sel, 0);
            egui::ComboBox::from_label("resolution").selected_text(label(sel)).show_ui(ui, |ui| {
                for r in [0, 32, 64, 128, 256, 512, 1024] {
                    ui.selectable_value(&mut sel, r, label(r));
                }
            });
        });
        node.cache = Some(sel);
        let mb = |b: u64| b as f64 / (1 << 20) as f64;
        ui.weak(format!("{:.0} MB for this cache · {:.0} MB for all", mb((res as u64).pow(3) * 4), mb(total_bytes)));
        if res >= 1024 {
            ui.colored_label(crate::tone::WARNING, "Warning: 1024³ needs 4 GB of GPU memory");
        }
    }
    if let Err(why) = &eligible {
        ui.weak(format!("Not cacheable: {why}"));
    }
}

/// The Mesh graph's cache controls: the field view reads the node from a grid of n³ points (Auto: `CACHE_POINTS`).
pub(crate) fn mesh_cache_props(ui: &mut egui::Ui, graph: &mut Graph, id: graph::NodeId) {
    let eligible = crate::meshgraph::mesh_cacheable(graph, id);
    let node = graph.nodes.get_mut(&id).unwrap();
    if eligible.is_err() && node.cache.is_none() {
        return;
    }
    ui.separator();
    let mut on = node.cache.is_some();
    ui.horizontal(|ui| {
        reset(ui, &mut node.cache, None);
        let tip = match &eligible {
            Ok(()) => "Bake this node's value into a grid the field view reads, so edits after it redraw quickly.\nRemesh, Bake and Run always use the real field.".to_string(),
            Err(why) => format!("Can't cache: {why}"),
        };
        ui.checkbox(&mut on, "Cache in field view").on_hover_text(tip);
    });
    if on != node.cache.is_some() {
        node.cache = on.then_some(0);
    }
    if let Some(cur) = node.cache {
        let auto = crate::meshgraph::CACHE_POINTS.cbrt().round() as u32;
        let label = |r: u32| if r == 0 { format!("Auto (~{auto}³)") } else { format!("{r}³") };
        let mut sel = cur;
        ui.horizontal(|ui| {
            reset(ui, &mut sel, 0);
            egui::ComboBox::from_label("resolution").selected_text(label(sel)).show_ui(ui, |ui| {
                // 256³ is the most one grid can hold in the shader's parameters.
                for r in [0, 64, 128, 192, 256] {
                    ui.selectable_value(&mut sel, r, label(r));
                }
            });
        });
        node.cache = Some(sel);
        let points = if sel == 0 { crate::meshgraph::CACHE_POINTS as f64 } else { (sel as f64).powi(3) };
        ui.weak(format!("{:.0} MB for this cache, over the field's box", points * 4.0 / (1 << 20) as f64));
    }
}

/// The settings of several selected nodes (`ids`, two or more). Nodes of one kind share one panel: a setting changed there
/// is set on all of them, and the settings they differ in are drawn in the warning tone. Nodes of several kinds share only
/// the label (`label`: the panel has a label field).
pub(crate) fn multi_node_props(ui: &mut egui::Ui, graph: &mut Graph, ids: &[graph::NodeId], names: &[String], label: bool) {
    let ids: Vec<graph::NodeId> = ids.iter().copied().filter(|id| graph.nodes.contains_key(id)).collect();
    let Some(&first) = ids.first() else { return };
    let kinds: std::collections::BTreeSet<String> = ids.iter().map(|id| crate::editor::title(&graph.nodes[id].kind)).collect();
    let one_kind = ids.iter().all(|id| crate::multiedit::same_kind(&graph.nodes[id].kind, &graph.nodes[&first].kind));
    if one_kind {
        ui.heading(format!("{} × {}", crate::editor::title(&graph.nodes[&first].kind), ids.len()));
    } else {
        ui.heading(format!("{} nodes of {} kinds", ids.len(), kinds.len()));
    }
    if label {
        multi_label(ui, graph, &ids);
    }
    if !one_kind {
        ui.weak("Select nodes of one kind to edit their settings together.");
        return;
    }
    let scope = crate::multiedit::Scope::new(crate::multiedit::mixed(graph, &ids));
    let node = graph.nodes.get_mut(&first).unwrap();
    let (before, pins_before) = (node.kind.clone(), node.pins.clone());
    node_props(ui, &mut node.kind, &mut node.pins, names);
    let clicked = scope.clicked();
    drop(scope);
    crate::multiedit::spread(graph, first, &ids[1..], &before, &pins_before, &clicked);
}

/// The label field of several nodes: empty with a hint in the warning tone while their labels differ; typing sets all.
fn multi_label(ui: &mut egui::Ui, graph: &mut Graph, ids: &[graph::NodeId]) {
    let labels: std::collections::BTreeSet<Option<String>> = ids.iter().map(|id| graph.nodes[id].label.clone()).collect();
    let mixed = labels.len() > 1;
    let mut text = if mixed { String::new() } else { labels.into_iter().next().flatten().unwrap_or_default() };
    let hint = if mixed { egui::RichText::new("Labels differ: typing sets them all").color(crate::tone::WARNING) } else { egui::RichText::new("Label (shown on the node)") };
    if ui.add(egui::TextEdit::singleline(&mut text).hint_text(hint).desired_width(f32::INFINITY)).changed() {
        for id in ids {
            if let Some(node) = graph.nodes.get_mut(id) {
                node.label = Some(text.clone()).filter(|l| !l.is_empty());
            }
        }
    }
}

/// Properties of one node.
pub(crate) fn node_props(ui: &mut egui::Ui, kind: &mut NodeKind, pins: &mut Vec<String>, names: &[String]) {
    match kind {
        NodeKind::Erosion(e) => crate::landscape_erosion::node_ui(ui, e),
        NodeKind::Float(_) | NodeKind::Vec3(_) => {
            let is_vec = matches!(kind, NodeKind::Vec3(_));
            ui.horizontal(|ui| {
                if ui.selectable_label(!is_vec, "Float").clicked() && is_vec
                    && let NodeKind::Vec3(v) = kind {
                        *kind = NodeKind::Float(v[0]);
                    }
                if ui.selectable_label(is_vec, "Vector").clicked() && !is_vec
                    && let NodeKind::Float(v) = kind {
                        *kind = NodeKind::Vec3([*v; 3]);
                    }
            });
            let drag = |ui: &mut egui::Ui, x: &mut f32| _ = ui.add(crate::numexpr::drag(x).update_while_editing(false).speed(0.01));
            match kind {
                NodeKind::Float(v) => setting(ui, "", v, 1.0, drag),
                NodeKind::Vec3(v) => setting(ui, "", v, [1.0; 3], |ui, v| v.iter_mut().for_each(|x| drag(ui, x))),
                _ => {}
            }
        }
        NodeKind::Math { op, .. } => {
            setting(ui, "op", op, MathOp::Add, |ui, op| {
                egui::ComboBox::from_label("operation").selected_text(op.label()).show_ui(ui, |ui| {
                    for o in MathOp::ALL {
                        ui.selectable_value(op, o, o.label());
                    }
                });
            });
            if *op == MathOp::Ridge {
                ui.weak("1 − |a|. Ridge of noise gives ridged noise; Absolute gives billow.");
            }
        }
        NodeKind::Separate => _ = ui.weak("Splits a vector into X, Y and Z floats: drag from the pin of the component you want. An unconnected vector is 0."),
        NodeKind::Combine { .. } => _ = ui.weak("A vector from three floats. Unconnected inputs use the values on the node."),
        NodeKind::Random { seed, .. } => {
            setting(ui, "seed", seed, None, |ui, seed| {
                let mut locked = seed.is_some();
                ui.checkbox(&mut locked, "seed override");
                if locked {
                    ui.add(crate::numexpr::drag(seed.get_or_insert(0)).update_while_editing(false));
                } else {
                    *seed = None;
                }
            });
            ui.weak("A random number between min and max, the same at every point. It follows the global seed (and differs per node); a seed override pins it.");
        }
        NodeKind::Mix { clamp, .. } => {
            setting(ui, "clamp", clamp, true, |ui, c| _ = ui.checkbox(c, "limit the factor to 0..1"));
            ui.weak("A + (B - A) x Factor. The input values sit on the node.");
        }
        NodeKind::Remap { clamp, .. } => {
            setting(ui, "clamp", clamp, false, |ui, c| _ = ui.checkbox(c, "clamp to the output range"));
            ui.weak("The input values sit on the node.");
        }
        NodeKind::Curve { points, mode } => {
            setting_ui(ui, "mode", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Interpolation");
                    for m in graph::CurveMode::ALL {
                        ui.selectable_value(mode, m, m.label());
                    }
                })
            });
            setting_ui(ui, "points", |ui| {
                curve_plot(ui, points, *mode);
                let mut remove = None;
                for (i, q) in points.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(crate::numexpr::drag(&mut q[0]).update_while_editing(false).speed(0.01).prefix("x "));
                        ui.add(crate::numexpr::drag(&mut q[1]).update_while_editing(false).speed(0.01).prefix("y "));
                        if ui.small_button("x").on_hover_text("Remove point").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove.filter(|_| points.len() > 1) {
                    points.remove(i);
                }
                if points.len() < graph::MAX_CURVE_POINTS && ui.button("Add point").clicked() {
                    let x = points.iter().map(|q| q[0]).fold(f32::MIN, f32::max) + 0.25;
                    let y = points.last().map_or(0.0, |q| q[1]);
                    points.push([x, y]);
                }
            });
            ui.weak("Drag the points in the plot, double-click to add one, right-click a point to remove it. Before the first point and after the last, the output holds the end value.");
        }
        NodeKind::Pattern(p) => {
            pattern_props(ui, pins, p);
            amount_row(ui, pins, &mut p.amount);
        }
        NodeKind::Grid { counts, corners, cubic, amount } => {
            setting(ui, "counts", counts, [8.0; 3], |ui, v| {
                for ((c, label), name) in v.iter_mut().zip(["X ", "Y ", "Z "]).zip(["count_x", "count_y", "count_z"]) {
                    pin_drag(ui, pins, name, c, label.to_string());
                }
            });
            setting(ui, "corners", corners, false, |ui, v| {
                ui.selectable_value(v, false, "Cell centres");
                ui.selectable_value(v, true, "Cell corners");
            });
            setting(ui, "cubic", cubic, false, |ui, v| {
                ui.selectable_value(v, false, "Round");
                ui.selectable_value(v, true, "Cubic").on_hover_text("Sharp-cornered boxes: the largest offset along any axis, abs(0.5 - fract(position * cells))");
            });
            ui.weak("Cells per tile on each axis; whole numbers tile. Outputs the distance to the nearest cell centre (or corner): -1 there, +1 as far from it as the grid gets. Cubic measures it as the largest offset along any axis, so the cells are boxes rather than spheres.");
            amount_row(ui, pins, amount);
        }
        NodeKind::Normal { flip } => setting(ui, "flip", flip, false, |ui, f| _ = ui.checkbox(f, "flip")),
        NodeKind::Mask { name } => {
            // The terrain maps, grouped by where they come from (painted masks today; imports, stamps, erosion and
            // layers as they arrive).
            let names = crate::landscape::mask_names();
            setting_ui(ui, "name", |ui| egui::ComboBox::from_label("map").selected_text(if name.is_empty() { "(none)" } else { name.as_str() }).show_ui(ui, |ui| {
                let mut group = None;
                for (n, source) in &names {
                    if group != Some(*source) {
                        if group.is_some() {
                            ui.separator();
                        }
                        ui.weak(source.label());
                        group = Some(*source);
                    }
                    ui.selectable_value(name, n.clone(), n);
                }
                if names.is_empty() {
                    ui.weak("No maps yet: paint a mask in the Landscape tab");
                }
            }));
            ui.weak("A terrain map from the Landscape tab (a painted mask, for now), 0 to 1. Its input is the position (x and y across the terrain); without one it is the world position.");
        }
        NodeKind::Select { lo, hi, soft } => {
            param_row(ui, "lo", "from", "Where the selection starts: the output is 1 from here up to the \"to\" value. Heights are in the height setting's units (1 = the full height), slopes in degrees, maps 0 to 1.", lo, 0.0, |ui, v| _ = fill(ui, crate::numexpr::drag(v).update_while_editing(false).speed(0.01)));
            param_row(ui, "hi", "to", "Where the selection ends: the output is 1 up to here from the \"from\" value.", hi, 1.0, |ui, v| _ = fill(ui, crate::numexpr::drag(v).update_while_editing(false).speed(0.01)));
            param_row(ui, "soft", "soft edge", "How far beyond either end the output takes to fall from 1 to 0, in the input's units: 0 is a hard edge.", soft, 0.1, |ui, v| _ = fill(ui, crate::numexpr::drag(v).update_while_editing(false).speed(0.005).range(0.0f32..=1.0e6f32)));
            ui.weak("1 where the input is from..to, falling smoothly to 0 over the soft edge beyond either end. Heights are in the height setting's units (1 = the full height), slopes in degrees, maps 0 to 1.");
        }
        NodeKind::Blur { radius } => {
            param_row(ui, "radius", "radius", "How far the blur reaches, in field units (the Gaussian's standard deviation): edges round off by about this much.", radius, 0.05, |ui, v| _ = fill(ui, crate::numexpr::drag_at_least(v, 0.0).update_while_editing(false).range(0.0f32..=1e6f32).speed(0.005)));
            ui.weak("Softens the input field: wire a Load Mesh in for rounded edges, or a mask for soft borders. The input is baked on a grid over the field's box (as a node cache is) and blurred there, so detail finer than the grid is lost.");
        }
        NodeKind::Terrace { steps, sharpness } => {
            param_row(ui, "steps", "steps", "Terraces per unit of the input: for a height, per full height setting.", steps, 8.0, |ui, v| _ = fill(ui, crate::numexpr::drag_at_least(v, 0.5).update_while_editing(false).range(0.5f32..=500.0f32).speed(0.1)));
            param_row(ui, "sharpness", "sharpness", "How sharp the risers between the terraces are: 1 gives gentle steps; 10 is nearly a staircase.", sharpness, 4.0, |ui, v| _ = fill(ui, crate::numexpr::drag_at_least(v, 1.0).update_while_editing(false).range(1.0f32..=50.0f32).speed(0.1)));
            ui.weak("Flat terraces with risers between them. Add some noise to the height first for wobbly strata, or mix the result with the original height for terraces on the slopes only.");
        }
        NodeKind::Craters(c) => {
            let d = graph::CraterParams::default();
            param_row(ui, "cells", "cells", "Cells across the terrain; each holds at most one crater.", &mut c.cells, d.cells, |ui, v| _ = fill(ui, crate::numexpr::drag_at_least(v, 1.0).update_while_editing(false).range(1.0f32..=200.0f32).speed(0.1)));
            param(ui, "depth", "depth", "How deep a crater's floor is below its surroundings, in the graph's units: 1 is the full height setting.", &mut c.depth, d.depth, 0.0..=10.0, 0.001, "");
            param(ui, "rim", "rim", "The rim's height as a fraction of the depth.", &mut c.rim, d.rim, 0.0..=2.0, 0.01, "");
            param(ui, "density", "density", "The chance a cell holds a crater, 0 to 1.", &mut c.density, d.density, 0.0..=1.0, 0.005, "");
            param_row(ui, "size", "size", "The smallest and the largest crater radius, as fractions of half a cell.", &mut c.size, d.size, |ui, v| {
                let each = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
                let height = ui.spacing().interact_size.y;
                for value in v.iter_mut() {
                    ui.add_sized([each, height], crate::numexpr::drag_at_least(value, 0.05).update_while_editing(false).range(0.05f32..=2.0f32).speed(0.01));
                }
            });
            param_row(ui, "seed", "seed", "Which craters: another seed puts them elsewhere.", &mut c.seed, d.seed, |ui, v| _ = fill(ui, crate::numexpr::drag(v).update_while_editing(false)));
            ui.weak("Add the output to a height. The position decides where: wire a Position node (x and y across the terrain).");
        }
        NodeKind::Layer(l) => crate::landscape_layers::node_ui(ui, l),
        NodeKind::TerrainLayer { name } => {
            ui.weak("The terrain's paint layer (a weightmap the Landscape tab wrote beside the heightmap), 0 to 1 at the position. Add the layer to the maps of the terrain's Load Mesh node. Wire it to a Bake node's extra inputs to write the layer's weights per chunk.");
            setting(ui, "name", name, String::new(), |ui, v| {
                ui.label("layer");
                ui.add(egui::TextEdit::singleline(v).hint_text("rock").desired_width(110.0));
            });
        }
        NodeKind::Heightmap(h) => crate::landscape_heightmap::node_ui(ui, h),
        NodeKind::Stamp(s) => crate::landscape_stamp::node_ui(ui, s),
        NodeKind::Slope { .. } => _ = ui.weak("The slope of the input in degrees. In the Landscape tab one unit of the input is one height (the height setting), spread over the size setting; wire the terrain's height in."),
        NodeKind::Noise(n) => {
            let d = graph::NoiseParams::default();
            // Changing the type keeps the other settings; it has no reset since it defines the node.
            setting_ui(ui, "kind", |ui| egui::ComboBox::from_label("type").selected_text(n.kind.name()).show_ui(ui, |ui| {
                for k in graph::NoiseKind::ALL {
                    ui.selectable_value(&mut n.kind, k, k.name());
                }
            }));
            if n.kind == graph::NoiseKind::Worley {
                setting(ui, "feature", &mut n.feature, d.feature, |ui, v| {
                    use graph::WorleyFeature::*;
                    for (f, name) in [(F1, "F1"), (F2, "F2"), (F2MinusF1, "F2 − F1"), (CellValue, "Cell value"), (Edges, "Cell edges")] {
                        ui.selectable_value(v, f, name);
                    }
                });
                prow(ui, pins, "jitter", &mut n.jitter, d.jitter, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("jitter")).on_hover_text("0 puts every point in the middle of its cell (a perfect lattice), 1 anywhere in it"));
                if n.feature != graph::WorleyFeature::Edges {
                    setting(ui, "metric", &mut n.metric, d.metric, |ui, v| {
                        use graph::WorleyMetric::*;
                        ui.selectable_value(v, Euclidean, "Euclidean");
                        ui.selectable_value(v, Manhattan, "Manhattan").on_hover_text("Diamond-shaped cells");
                        ui.selectable_value(v, Chebyshev, "Chebyshev").on_hover_text("Square cells");
                    });
                }
                setting(ui, "fractal", &mut n.fractal, d.fractal, |ui, v| _ = ui.checkbox(v, "fractal (octaves)"));
            }
            prow(ui, pins, "scale", &mut n.scale, d.scale, frequency_slider);
            setting(ui, "normalize", &mut n.normalize, d.normalize, |ui, v| _ = ui.checkbox(v, "normalize 0-1"));
            if n.uses_octaves() {
                prow(ui, pins, "octaves", &mut n.octaves, d.octaves, |ui, v| _ = ui.add(crate::numexpr::slider(v, 1..=8).text("octaves")));
                prow(ui, pins, "lacunarity", &mut n.lacunarity, d.lacunarity, |ui, v| _ = ui.add(crate::numexpr::slider(v, 1.0..=4.0).text("lacunarity")));
                prow(ui, pins, "roughness", &mut n.roughness, d.roughness, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("roughness")));
            }
            prow(ui, pins, "distortion", &mut n.distortion, d.distortion, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=2.0).text("distortion")));
            setting(ui, "seed", &mut n.seed, d.seed, |ui, seed| {
                let mut locked = seed.is_some();
                ui.checkbox(&mut locked, "seed override");
                if locked {
                    ui.add(crate::numexpr::drag(seed.get_or_insert(0)).update_while_editing(false));
                } else {
                    *seed = None;
                }
            });
            amount_row(ui, pins, &mut n.amount);
        }
        NodeKind::Position { scale, origin, rotation } => {
            ui.weak("The world position, measured from the origin along the turned axes and multiplied by X, Y and Z. In the Mesh graph the views show its 0, 0, 0 while it is selected, with handles (W move, E rotate, R scale).");
            let xyz = |ui: &mut egui::Ui, v: &mut [f32; 3], speed: f64, suffix: &str| {
                for (c, label) in v.iter_mut().zip(["X ", "Y ", "Z "]) {
                    ui.add(crate::numexpr::drag(c).update_while_editing(false).speed(speed).prefix(label).suffix(suffix));
                }
            };
            param_row(ui, "origin", "Origin", "Where 0, 0, 0 of this position is", origin, [0.0; 3], |ui, v| xyz(ui, v, 0.01, ""));
            param_row(ui, "rotation", "Rotation", "Turns its axes: about X, then Y, then Z", rotation, [0.0; 3], |ui, v| xyz(ui, v, 0.5, "°"));
            param_row(ui, "scale", "Scale", "Multiplies each axis: 2 makes one unit half as long. A wired pin replaces its number.", scale, [1.0; 3], |ui, v| xyz(ui, v, 0.01, ""));
        }
        NodeKind::Radial(r) => {
            let d = graph::RadialParams::default();
            setting(ui, "mode", &mut r.mode, d.mode, |ui, v| {
                ui.selectable_value(v, graph::RadialMode::Cylindrical, "Cylindrical").on_hover_text("(distance from the axis, angle around it, height along it)");
                ui.selectable_value(v, graph::RadialMode::Spherical, "Spherical").on_hover_text("(distance from the centre, angle around the axis, angle from the axis)");
            });
            setting(ui, "center", &mut r.center, d.center, |ui, v| {
                for (c, label) in v.iter_mut().zip(["Centre X ", "Y ", "Z "]) {
                    ui.add(crate::numexpr::drag(c).update_while_editing(false).speed(0.01).prefix(label));
                }
            });
            setting(ui, "axis", &mut r.axis, d.axis, |ui, v| {
                for (c, label) in v.iter_mut().zip(["Axis X ", "Y ", "Z "]) {
                    ui.add(crate::numexpr::drag(c).update_while_editing(false).speed(0.01).prefix(label));
                }
            });
            ui.weak("The centre line runs through the centre along the axis. Angles are in radians; the angle around the axis jumps from 3.14 to -3.14 on one half plane. Breaks tiling.");
        }
        NodeKind::Reroute => _ = ui.weak("A waypoint on a wire: it passes its input through unchanged."),
        NodeKind::NamedReroute { name, color } => {
            // Named when the typing is done: the nodes that read it follow, and a half-typed name could be another one's.
            setting_ui(ui, "name", |ui| {
                let id = ui.scope_id().with(("reroute name", &*name));
                let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| name.clone());
                let r = ui.add(egui::TextEdit::singleline(&mut text).hint_text("name"));
                if r.lost_focus() {
                    ui.data_mut(|d| d.remove_temp::<String>(id));
                    crate::editor::ask_rename(ui.ctx(), name, &text);
                } else if r.changed() {
                    ui.data_mut(|d| d.insert_temp(id, text));
                }
            });
            setting_ui(ui, "color", |ui| ui.horizontal(|ui| {
                let mut c = color.unwrap_or_else(|| crate::graph::reroute_hue(0.6));
                if ui.color_edit_button_rgb(&mut c).changed() {
                    *color = Some(c);
                }
                ui.label("colour");
            }));
            ui.weak("Passes its input on and gives it a name. The right-click menu lists it: pick it there to read it anywhere, no wire needed. Double-click the node to rename it.");
        }
        NodeKind::NamedRerouteUse { name } => {
            ui.weak("Reads the named reroute with this name, without a wire.");
            setting_ui(ui, "name", |ui| egui::ComboBox::from_label("name").selected_text(name.clone()).show_ui(ui, |ui| {
                for n in names {
                    ui.selectable_value(name, n.clone(), n);
                }
            }));
            if names.is_empty() {
                ui.colored_label(crate::tone::WARNING, "No named reroute exists yet: add one and name it.");
            }
        }
        NodeKind::OutDensity => {}
        NodeKind::OutNormal => _ = ui.weak("Only for a normal that differs from the surface. Without this node (or with nothing wired in) normals come from the density."),
        NodeKind::OutColor => _ = ui.weak("A colour, 0 to 1 for red, green and blue: Combine XYZ makes one from three values. It shows on the surface in the 3D view and in the slice view, and File > Export writes it as an RGB texture."),
        NodeKind::LoadSdf(p) => crate::sdf_node::props(ui, p),
        NodeKind::SplineTree(p) => crate::spline_tree::props(ui, p),
        NodeKind::Scatter(p) => crate::scatter::props(ui, p),
        NodeKind::ScatterSurface(p) => crate::scatter_surface::props(ui, p),
        NodeKind::SurfaceMeasure { unit, radius } => {
            ui.weak("Curvature, occlusion and thickness of the input field's surface, measured at its nearest point (so they do not change along the normal). Wire them through Remap or Curve into a mask, and multiply your noise by it. Measure the Load Mesh field, not the displaced one, or the mask moves with the noise.");
            setting_ui(ui, "unit", |ui| {
                let mut auto = *unit <= 0.0;
                if ui.checkbox(&mut auto, "Unit: the size of the first loaded mesh").on_hover_text("Curvature and thickness are measured in units of the mesh's radius, as the Noise graph tab's mesh masks are, so the same ranges work at any scale").changed() {
                    *unit = if auto { 0.0 } else { 1.0 };
                }
                if !auto {
                    ui.horizontal(|ui| {
                        ui.label("Unit");
                        ui.add(crate::numexpr::drag_at_least(unit, 1e-4).update_while_editing(false).speed(0.01).range(1e-4f32..=1e7f32));
                    });
                }
            });
            setting_ui(ui, "radius", |ui| ui.horizontal(|ui| {
                ui.label("Curvature radius");
                ui.add(crate::numexpr::drag(radius).update_while_editing(false).speed(0.001).range(0.0f32..=1.0f32));
            }))
            .response
            .on_hover_text("How far around each point curvature is measured, in units. Sharp edges read about 1 / radius, so remap curvature from 0 to about that; a larger radius widens and softens the edges. 0: as fine as the field allows.");
        }
        NodeKind::MeshAttr { .. } => {}
        NodeKind::ColorSelect { color, threshold, softness } => {
            ui.weak("1 where the colour wired in is within the threshold of this colour, 0 elsewhere: a mask from a Load SDF's (or a Load Mesh's) Colour output.");
            setting_ui(ui, "color", |ui| ui.horizontal(|ui| {
                ui.label("colour");
                ui.color_edit_button_rgb(color);
            }));
            setting_ui(ui, "threshold", |ui| ui.horizontal(|ui| {
                ui.label("threshold");
                ui.add(crate::numexpr::drag(threshold).update_while_editing(false).speed(0.005).range(0.0f32..=1.8f32));
            }))
            .response
            .on_hover_text("How far the colour may be from this one and still count, as a distance in RGB (each channel 0 to 1; black to white is 1.73).");
            setting_ui(ui, "softness", |ui| ui.horizontal(|ui| {
                ui.label("softness");
                ui.add(crate::numexpr::drag(softness).update_while_editing(false).speed(0.005).range(0.0f32..=1.8f32));
            }))
            .response
            .on_hover_text("How far past the threshold the mask fades to 0. 0: a hard edge.");
        }
        NodeKind::LoadMesh(_) | NodeKind::NoiseGraph(_) | NodeKind::Remesh { .. } | NodeKind::QuadMesh(_) | NodeKind::AutoUv(_) | NodeKind::Bake(_) | NodeKind::OutMesh(_) | NodeKind::OutImage(_) | NodeKind::ImageSplit | NodeKind::ImageCombine | NodeKind::ImageLevels { .. } | NodeKind::TransferUv | NodeKind::Subdivide(_) | NodeKind::Displace(_) => _ = meshgraph_ui::props(ui, kind),
    }
}

/// Draws a curve with draggable points: drag a point to move it, double-click empty space to add one,
/// right-click a point to remove it.
pub(crate) fn curve_plot(ui: &mut egui::Ui, points: &mut Vec<[f32; 2]>, mode: graph::CurveMode) {
    let size = egui::Vec2::new(ui.available_width().min(300.0), 150.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, egui::Color32::from_gray(28));
    let sorted = graph::curve_points(points);
    // View: the points extent plus a margin, always including 0..1 so the usual range is visible.
    let (mut x0, mut x1, mut y0, mut y1) = (0.0f32, 1.0f32, 0.0f32, 1.0f32);
    for p in &sorted {
        (x0, x1, y0, y1) = (x0.min(p[0]), x1.max(p[0]), y0.min(p[1]), y1.max(p[1]));
    }
    let (mx, my) = ((x1 - x0) * 0.08, (y1 - y0) * 0.08);
    (x0, x1, y0, y1) = (x0 - mx, x1 + mx, y0 - my, y1 + my);
    let to_screen = |p: [f32; 2]| egui::Pos2::new(rect.left() + (p[0] - x0) / (x1 - x0) * rect.width(), rect.bottom() - (p[1] - y0) / (y1 - y0) * rect.height());
    let to_curve = |s: egui::Pos2| [x0 + (s.x - rect.left()) / rect.width() * (x1 - x0), y0 + (rect.bottom() - s.y) / rect.height() * (y1 - y0)];
    let grid = egui::Stroke::new(1.0, egui::Color32::from_gray(50));
    for v in [0.0f32, 1.0] {
        painter.line_segment([to_screen([x0, v]), to_screen([x1, v])], grid);
        painter.line_segment([to_screen([v, y0]), to_screen([v, y1])], grid);
    }
    let line: Vec<egui::Pos2> = (0..=120)
        .map(|i| {
            let x = x0 + (x1 - x0) * i as f32 / 120.0;
            to_screen([x, graph::curve_value(&sorted, mode, x)])
        })
        .collect();
    painter.add(egui::Shape::line(line, egui::Stroke::new(1.5, egui::Color32::from_rgb(120, 190, 255))));
    let hovered = resp.hover_pos().and_then(|m| points.iter().position(|p| to_screen(*p).distance(m) < 8.0));
    for (i, p) in points.iter().enumerate() {
        let radius = if hovered == Some(i) { 6.0 } else { 4.5 };
        painter.circle(to_screen(*p), radius, egui::Color32::from_rgb(255, 210, 90), egui::Stroke::new(1.0, egui::Color32::BLACK));
    }
    // Which point a drag moves is decided when it starts.
    let id = resp.id.with("drag point");
    if resp.drag_started() {
        let at = resp.interact_pointer_pos().and_then(|m| points.iter().position(|p| to_screen(*p).distance(m) < 10.0));
        ui.memory_mut(|mem| mem.data.insert_temp(id, at));
    }
    if resp.dragged()
        && let (Some(Some(i)), Some(m)) = (ui.memory(|mem| mem.data.get_temp::<Option<usize>>(id)), resp.interact_pointer_pos())
            && let Some(p) = points.get_mut(i) {
                *p = to_curve(m);
            }
    if resp.double_clicked() && points.len() < graph::MAX_CURVE_POINTS
        && let Some(m) = resp.interact_pointer_pos() {
            points.push(to_curve(m));
        }
    if resp.secondary_clicked() && points.len() > 1
        && let Some(i) = resp.interact_pointer_pos().and_then(|m| points.iter().position(|p| to_screen(*p).distance(m) < 10.0)) {
            points.remove(i);
        }
}

/// A row of cell counts for the axes a pattern uses, labelled by what they count.
pub(crate) fn pattern_counts(ui: &mut egui::Ui, pins: &mut Vec<String>, p: &mut graph::PatternParams, labels: [&str; 3]) {
    let d = graph::PatternParams::for_kind(p.kind);
    let used = p.used_axes();
    let names = ["X", "Y", "Z"];
    setting(ui, "counts", &mut p.counts, d.counts, |ui, c| {
        for a in used {
            pin_drag(ui, pins, ["count_x", "count_y", "count_z"][a], &mut c[a], format!("{} ({}) ", labels[a], names[a]));
        }
    });
}

pub(crate) fn pattern_2d(ui: &mut egui::Ui, p: &mut graph::PatternParams) {
    let d = graph::PatternParams::for_kind(p.kind);
    setting(ui, "mode2d", &mut p.mode2d, d.mode2d, |ui, v| _ = ui.checkbox(v, "2D (extruded)"));
    if p.mode2d {
        setting(ui, "axis", &mut p.axis, d.axis, |ui, v| {
            ui.label("extrude along");
            for (a, name) in [(0, "X"), (1, "Y"), (2, "Z")] {
                ui.selectable_value(v, a, name);
            }
        });
    }
}

/// The controls of a Pattern node: the kind, then the settings that kind has.
pub(crate) fn pattern_props(ui: &mut egui::Ui, pins: &mut Vec<String>, p: &mut graph::PatternParams) {
    use graph::{PatternKind, PatternOutput::*};
    let before = p.kind;
    setting_ui(ui, "kind", |ui| egui::ComboBox::from_label("pattern").selected_text(p.kind.name()).show_ui(ui, |ui| {
        for k in PatternKind::ALL {
            ui.selectable_value(&mut p.kind, k, k.name());
        }
    }));
    if p.kind != before {
        p.switch_kind(p.kind);
    }
    let d = graph::PatternParams::for_kind(p.kind);
    match p.kind {
        PatternKind::Bricks => {
            pattern_2d(ui, p);
            let (row_axis, stack_axis, layer_axis) = p.axes();
            let names = ["X", "Y", "Z"];
            setting(ui, "counts", &mut p.counts, d.counts, |ui, c| {
                let mut count = |ui: &mut egui::Ui, axis: usize, what: &str| {
                    pin_drag(ui, pins, ["count_x", "count_y", "count_z"][axis], &mut c[axis], format!("{what} ({}) ", names[axis]));
                };
                count(ui, row_axis, "per row");
                count(ui, stack_axis, "rows");
                if let Some(l) = layer_axis {
                    count(ui, l, "layers");
                }
            });
            prow(ui, pins, "steps", &mut p.steps, d.steps, |ui, v| {
                ui.add(crate::numexpr::slider(v, 1..=4).text("row offset steps"))
                    .on_hover_text("1 stacks the bricks in a grid, 2 is a running bond (each row shifted half a brick), 3 shifts by thirds.\nThe number of rows must be a multiple of this to tile.");
            });
            setting(ui, "output", &mut p.output, d.output, |ui, v| {
                ui.selectable_value(v, Distance, "Distance");
                ui.selectable_value(v, Shape, "Shape");
                ui.selectable_value(v, CellValue, "Cell value");
            });
            match p.output {
                Distance => _ = ui.weak("Distance to the centre of the brick: -1 at the centre, +1 at the corners."),
                Shape => {
                    prow(ui, pins, "gap", &mut p.gap, d.gap, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=0.5).text("mortar gap")));
                    prow(ui, pins, "bevel", &mut p.bevel, d.bevel, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=0.5).text("edge softness")));
                    ui.weak("-1 on the brick face, +1 in the mortar.");
                }
                CellValue => {
                    pattern_seed(ui, p, &d);
                    ui.weak("A flat random value per brick.");
                }
            }
        }
        PatternKind::Dimples => {
            pattern_counts(ui, pins, p, ["cells", "cells", "cells"]);
            setting(ui, "variant", &mut p.variant, d.variant, |ui, v| {
                ui.selectable_value(v, 0, "Cubic");
                ui.selectable_value(v, 1, "Body-centred");
                ui.selectable_value(v, 2, "Face-centred");
            });
            setting(ui, "output", &mut p.output, d.output, |ui, v| {
                ui.selectable_value(v, Distance, "Distance");
                ui.selectable_value(v, Shape, "Dimples");
            });
            if p.output == Shape {
                prow(ui, pins, "radius", &mut p.radius, d.radius, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.1..=1.2).text("radius")).on_hover_text("1 makes neighbouring dimples touch"));
                setting(ui, "profile", &mut p.profile, d.profile, |ui, v| {
                    ui.selectable_value(v, 0, "Sphere cap");
                    ui.selectable_value(v, 1, "Cone");
                    ui.selectable_value(v, 2, "Smooth bowl");
                    ui.selectable_value(v, 3, "Flat disc");
                });
                ui.weak("-1 at the centre of a dimple, +1 on the flat between them. A body-centred or face-centred lattice with a radius near 0.9 is a golf ball.");
            } else {
                ui.weak("Distance to the nearest lattice point: -1 at a point, +1 as far from any as the lattice gets.");
            }
        }
        PatternKind::Checker => {
            pattern_2d(ui, p);
            pattern_counts(ui, pins, p, ["cells", "cells", "cells"]);
            prow(ui, pins, "softness", &mut p.softness, d.softness, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("edge softness")));
            ui.weak("+1 and -1 cells. Every used count must be even to tile.");
        }
        PatternKind::Stripes => {
            prow(ui, pins, "count_x", &mut p.counts[0], d.counts[0], |ui, v| _ = ui.add(crate::numexpr::drag_at_least(v, 1.0).update_while_editing(false).range(1.0f32..=64.0f32).speed(0.1).prefix("stripes per tile ")));
            setting(ui, "dir", &mut p.dir, d.dir, |ui, v| {
                for (c, name) in v.iter_mut().zip(["X ", "Y ", "Z "]) {
                    ui.add(crate::numexpr::drag(c).update_while_editing(false).range(-8.0f32..=8.0f32).speed(0.1).prefix(name));
                }
            });
            ui.weak("Direction the stripes run along; whole numbers tile, (1, 1, 0) is a diagonal.");
            setting(ui, "variant", &mut p.variant, d.variant, |ui, v| {
                ui.selectable_value(v, 0, "Sine");
                ui.selectable_value(v, 1, "Triangle");
                ui.selectable_value(v, 2, "Sawtooth");
                ui.selectable_value(v, 3, "Square");
            });
            if p.variant == 3 {
                prow(ui, pins, "width", &mut p.width, d.width, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("width")));
                prow(ui, pins, "softness", &mut p.softness, d.softness, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("edge softness")));
            }
        }
        PatternKind::Fractal => {
            pattern_counts(ui, pins, p, ["cells", "cells", "cells"]);
            setting(ui, "variant", &mut p.variant, d.variant, |ui, v| {
                ui.selectable_value(v, 0, "Menger sponge");
                ui.selectable_value(v, 1, "Sierpinski tetrahedron");
            });
            prow(ui, pins, "iterations", &mut p.iterations, d.iterations, |ui, v| _ = ui.add(crate::numexpr::slider(v, 1..=6).text("iterations")));
            ui.weak("-1 in the solid, +1 in the empty space, from a distance estimate. Changing the iterations does not recompile the shader.");
        }
        PatternKind::Truchet => {
            setting(ui, "variant", &mut p.variant, d.variant, |ui, v| {
                ui.selectable_value(v, 0, "Arcs");
                ui.selectable_value(v, 1, "Diagonals");
                ui.selectable_value(v, 2, "Pipes (3D)");
            });
            if p.variant < 2 {
                pattern_2d(ui, p);
            }
            pattern_counts(ui, pins, p, ["cells", "cells", "cells"]);
            prow(ui, pins, "width", &mut p.width, d.width, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("line width")));
            prow(ui, pins, "softness", &mut p.softness, d.softness, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("edge softness")));
            pattern_seed(ui, p, &d);
            ui.weak("-1 on the line, +1 away from it. Each cell is flipped at random; the lines join across cells.");
        }
        PatternKind::Honeycomb => {
            let before = p.variant;
            setting(ui, "variant", &mut p.variant, d.variant, |ui, v| {
                ui.selectable_value(v, 0, "Hexagons (2D)");
                ui.selectable_value(v, 1, "Body-centred cells");
                ui.selectable_value(v, 2, "Face-centred cells");
                ui.selectable_value(v, 3, "Triangles (2D)");
            });
            if p.variant != before {
                p.mode2d = p.variant == 0 || p.variant == 3; // hexagons and triangles are flat; the lattice cells are 3D
            }
            if p.variant == 0 || p.variant == 3 {
                setting(ui, "axis", &mut p.axis, d.axis, |ui, v| {
                    ui.label("extrude along");
                    for (a, name) in [(0, "X"), (1, "Y"), (2, "Z")] {
                        ui.selectable_value(v, a, name);
                    }
                });
            }
            pattern_counts(ui, pins, p, ["cells", "cells", "cells"]);
            if p.variant == 0 {
                ui.weak("Hexagons are regular when the cell counts are in the ratio 1 : 0.577: 7 × 4, 12 × 7, 26 × 15.");
            }
            if p.variant == 3 {
                ui.weak("Triangles are equilateral when the second count is 1.155 × the first and even: 6 × 7 is close, 12 × 14, 26 × 30.");
            }
            setting(ui, "output", &mut p.output, d.output, |ui, v| {
                ui.selectable_value(v, Distance, "Distance");
                ui.selectable_value(v, Shape, "Walls");
                ui.selectable_value(v, CellValue, "Cell value");
            });
            match p.output {
                Distance => _ = ui.weak("-1 at a wall, +1 at the centre of a cell."),
                Shape => {
                    prow(ui, pins, "gap", &mut p.gap, d.gap, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("wall width")));
                    prow(ui, pins, "bevel", &mut p.bevel, d.bevel, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("edge softness")));
                    ui.weak("+1 on the walls, -1 inside the cells.");
                }
                CellValue => {
                    pattern_seed(ui, p, &d);
                    ui.weak("A flat random value per cell.");
                }
            }
        }
        PatternKind::Gyroid => {
            pattern_counts(ui, pins, p, ["periods", "periods", "periods"]);
            setting(ui, "variant", &mut p.variant, d.variant, |ui, v| {
                ui.selectable_value(v, 0, "Gyroid");
                ui.selectable_value(v, 1, "Schwarz P");
                ui.selectable_value(v, 2, "Diamond");
            });
            setting(ui, "output", &mut p.output, d.output, |ui, v| {
                ui.selectable_value(v, Distance, "Field");
                ui.selectable_value(v, Shape, "Shell");
            });
            if p.output == Shape {
                prow(ui, pins, "width", &mut p.width, d.width, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=0.95).text("thickness")));
                ui.weak("-1 in a thin sheet around the surface, +1 away from it.");
            } else {
                ui.weak("The field itself, scaled to -1..1; its zero level is the surface.");
            }
        }
    }
}

pub(crate) fn pattern_seed(ui: &mut egui::Ui, p: &mut graph::PatternParams, d: &graph::PatternParams) {
    setting(ui, "seed", &mut p.seed, d.seed, |ui, seed| {
        let mut locked = seed.is_some();
        ui.checkbox(&mut locked, "seed override");
        if locked {
            ui.add(crate::numexpr::drag(seed.get_or_insert(0)).update_while_editing(false));
        } else {
            *seed = None;
        }
    });
}

#[cfg(test)]
mod param_tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};

    #[test]
    fn a_noise_frequency_can_be_typed_past_the_slider_s_ends_but_not_0() {
        for (typed, want) in [("0.05", 0.05), ("0.002", 0.002), ("100", 100.0), ("0", 4.0), ("-3", 4.0)] {
            let mut h = Harness::builder().with_size(egui::vec2(500.0, 100.0)).build_ui_state(frequency_slider, 4.0f32);
            h.run();
            let field = h.get_by_role(egui::accesskit::Role::SpinButton).rect().center();
            h.hover_at(field);
            h.run();
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: field, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
                h.step();
            }
            h.run();
            for c in typed.chars() {
                h.event(egui::Event::Text(c.into()));
                h.run();
            }
            h.key_press(egui::Key::Enter);
            h.run();
            assert_eq!(*h.state(), want, "typed {typed}");
        }
    }

    /// Fields start and end at the same x whatever their label says, and a label that does not fit is cut short.
    #[test]
    fn parameter_fields_line_up_whatever_the_label_says() {
        let (mut a, mut b, mut c) = (0.04f32, 1000u32, 7.5f64);
        let mut h = Harness::builder().with_size(egui::vec2(340.0, 260.0)).build_ui(move |ui| {
            egui_extras::install_image_loaders(ui.ctx());
            param(ui, "a", "rain", "Rain in metres per second.", &mut a, 0.04, 0.0..=1.0, 0.001, " m/s");
            param(ui, "b", "slide iterations that go on for a very long time", "Steps that let slopes slip.", &mut b, 20, 0..=5000, 1.0, "");
            param(ui, "c", "repose", "The angle of repose.", &mut c, 35.0, 1.0..=89.0, 0.5, "°");
        });
        h.run();
        let fields: Vec<_> = h.get_all_by_role(egui::accesskit::Role::SpinButton).map(|n| n.rect()).collect();
        assert_eq!(fields.len(), 3);
        for f in &fields[1..] {
            assert!((f.left() - fields[0].left()).abs() < 0.5 && (f.right() - fields[0].right()).abs() < 0.5, "{fields:?}");
        }
    }
}