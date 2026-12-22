//! The SDF Composer's pie menus (see `pie`): S sets the selected shapes' form, or adds a shape (in place mode) when none
//! is selected; A aligns the selection to its active (green) node; Z sets the operation and blend, D the other details,
//! and Space holds the others with the view's options and the preferences.
//!
//! In place mode the S, Z and D menus set up the shape being placed; otherwise they edit every selected node.

use super::{BRUSHES, Composer, MODES, node_at, node_at_mut};
use super::place::set_brush;
use crate::keymap::{self, Action};
use crate::pie::{Event, Item, Kind, Pie};
use crate::sdf_file::Node;
use eframe::egui;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Menu {
    Shape,
    Align,
    Function,
    Details,
    Main,
}

impl Menu {
    pub const ALL: [Menu; 5] = [Menu::Shape, Menu::Align, Menu::Function, Menu::Details, Menu::Main];

    pub fn key(self) -> Action {
        match self {
            Menu::Shape => Action::PieShape,
            Menu::Align => Action::PieAlign,
            Menu::Function => Action::PieFunction,
            Menu::Details => Action::PieDetails,
            Menu::Main => Action::PieMain,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Menu::Shape => "Shape",
            Menu::Align => "Align to the green",
            Menu::Function => "Function",
            Menu::Details => "Details",
            Menu::Main => "Geode",
        }
    }
}

/// The operations with a radius of their own besides the blend.
const WITH_RADIUS: [&str; 5] = ["push", "avoid", "emboss", "deboss", "shell"];
const QUALITY: [(f32, &str); 3] = [(1.0, "full"), (0.5, "half"), (0.25, "quarter")];
/// The Align menu: which part of the active node the others take, its id and label.
const ALIGN: [(&str, &str, &str); 8] = [
    ("position x", "Position X", "move"),
    ("position y", "Position Y", "move"),
    ("position z", "Position Z", "move"),
    ("position", "Position", "move"),
    ("rotation x", "Rotation X", "rotate"),
    ("rotation y", "Rotation Y", "rotate"),
    ("rotation z", "Rotation Z", "rotate"),
    ("rotation", "Rotation", "rotate"),
];

fn number_of(node: &Node, key: &str, default: f64) -> f64 {
    node.number(key).unwrap_or(default)
}

impl Composer {
    /// What the S, F and D menus show and edit first: the shape being placed, else the first selected node.
    fn pie_subject(&self) -> Option<Node> {
        if let Some(place) = &self.place {
            return Some(place.node.clone());
        }
        let path = self.selection.as_ref()?;
        node_at(self.shapes(), path).cloned()
    }

    /// Changes the shape being placed, or every selected node that has `key` (or a form, for "brush").
    fn edit_pie_subjects(&mut self, edit: impl Fn(&mut Node)) {
        if let Some(place) = &mut self.place {
            edit(&mut place.node);
            return;
        }
        let assembly = self.assembly_index();
        let mut changed = false;
        for path in self.selected_paths() {
            let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) else { continue };
            if node.kind == "control_point" {
                continue;
            }
            let before = node.clone();
            edit(node);
            changed |= *node != before;
        }
        if changed {
            self.touch();
        }
    }

    /// Whether the Shape menu adds a shape: nothing is being placed and no shape is selected.
    pub(super) fn shape_menu_adds(&self) -> bool {
        self.place.is_none() && !self.selected_paths().iter().any(|p| node_at(self.shapes(), p).is_some_and(|n| n.kind == "shape"))
    }

    fn pie_items(&self, menu: Menu, pv: &crate::Preview) -> Vec<Item> {
        let subject = self.pie_subject();
        let shape = subject.as_ref().filter(|n| n.kind == "shape");
        let brush = shape.and_then(|n| n.text("brush")).unwrap_or("");
        match menu {
            Menu::Shape => BRUSHES.iter().map(|(id, label)| Item::button(id, *label).icon(crate::icons::brush_icon(id)).current(brush == *id)).collect(),
            Menu::Align => {
                let several = self.selected_paths().len() > 1;
                if !several {
                    return vec![Item::button("none", "Select two or more: the last one picked (green) is the source").enabled(false)];
                }
                ALIGN.iter().map(|(id, label, icon)| Item::button(id, *label).icon(icon)).collect()
            }
            Menu::Function => {
                let mode = subject.as_ref().and_then(|n| n.text("mode")).unwrap_or("");
                let has = subject.is_some();
                let mut items: Vec<Item> = MODES.iter().map(|(id, label)| Item::button(id, *label).icon(crate::icons::mode_icon(id)).color(crate::icons::mode_color(id)).current(mode == *id).enabled(has)).collect();
                let node = subject.as_ref();
                items.push(Item::number("blend", "Blend range", node.map_or(0.0, |n| number_of(n, "blend", 0.02)), 0.002, 0.0..=10.0, 3).enabled(has));
                items.push(Item::toggle("chamfer", "Blend edge", node.is_some_and(|n| n.flag("chamfer").unwrap_or(false))).enabled(has));
                if WITH_RADIUS.contains(&mode) {
                    items.push(Item::number("blend_strength", "Radius", node.map_or(0.0, |n| number_of(n, "blend_strength", 0.0)), 0.002, 0.0..=10.0, 3));
                }
                items
            }
            Menu::Details => self.detail_items(subject.as_ref()),
            Menu::Main => {
                let quality = QUALITY.iter().find(|(s, _)| *s == self.render_scale).map_or("full", |(_, n)| *n);
                let matcap = if pv.matcap == 0 { "none".to_string() } else { pv.matcap.to_string() };
                vec![
                    Item::submenu("menu shape", "Shape").icon("shape_cube"),
                    Item::submenu("menu align", "Align").icon("arrange"),
                    Item::submenu("menu function", "Function").icon("function"),
                    Item::submenu("menu details", "Details").icon("tune"),
                    Item::toggle("colors", "Colours", self.show_colors),
                    Item::toggle("patches", "Patches", self.show_patches),
                    Item::toggle("occlusion", "Occlusion", self.occlusion.0),
                    Item::toggle("curvature", "Curvature", self.curvature.0),
                    Item::toggle("smooth", "Smooth edges", self.smooth),
                    Item::toggle("ortho", "Orthographic", self.ortho),
                    Item::button("matcap", format!("Matcap: {matcap}")).icon("material"),
                    Item::number("roughness", "Roughness", f64::from(pv.roughness), 0.005, 0.0..=1.0, 2),
                    Item::number("metallic", "Metallic", f64::from(pv.metallic), 0.005, 0.0..=1.0, 2),
                    Item::button("quality", format!("Quality: {quality}")).icon("quality"),
                    Item::button("frame", "Frame all").icon("frame"),
                    Item::button("preferences", "Preferences…").icon("settings"),
                ]
            }
        }
    }

    fn detail_items(&self, subject: Option<&Node>) -> Vec<Item> {
        let Some(node) = subject else {
            return vec![Item::button("none", "Select a shape first").enabled(false)];
        };
        let mut items = Vec::new();
        let number = |key: &'static str, label: &str, default: f64, speed: f64, range: std::ops::RangeInclusive<f64>, decimals: usize| Item::number(key, label, number_of(node, key, default), speed, range, decimals);
        if node.kind == "shape" {
            let brush = node.text("brush").unwrap_or("sphere");
            items.push(Item::toggle("chamfer", "Chamfer", node.flag("chamfer").unwrap_or(false)));
            if brush != "lathe" {
                items.push(number("round", "Round", 0.0, 0.005, 0.0..=1.0, 3));
            }
            if brush != "sphere" && brush != "lathe" {
                items.push(number("bevel", "Bevel", 0.0, 0.005, 0.0..=1.0, 3));
            }
            if brush == "cube" {
                items.push(number("thickness", "Thickness", 1.0, 0.005, 0.0..=1.0, 3));
                items.push(number("cone", "Cone", 0.0, 0.005, 0.0..=1.0, 3));
            }
            if brush == "polygon" {
                items.push(number("points", "Points", 6.0, 0.05, 3.0..=32.0, 0));
                items.push(number("star", "Star", 0.0, 0.005, 0.0..=1.0, 3));
            }
            if brush != "lathe" {
                let radial = node.text("repeat_mode") == Some("radial");
                items.push(Item::button("repeat_mode", if radial { "Repeats: radial" } else { "Repeats: linear" }));
                if radial {
                    items.push(number("radial_repeats", "Count", 1.0, 0.05, 1.0..=128.0, 0));
                    items.push(number("radius", "Radius", 1.5, 0.01, 0.0..=1000.0, 2));
                } else {
                    let counts = node.numbers::<3>("linear_repeats").unwrap_or([1.0; 3]).to_vec();
                    items.push(Item { kind: Kind::Counts { values: counts, range: 1.0..=128.0 }, ..Item::button("linear_repeats", "Count") });
                }
            }
        }
        if node.params.contains_key("mirror_x") {
            let flags = ["mirror_x", "mirror_y", "mirror_z"].iter().zip(["X", "Y", "Z"]).map(|(key, name)| (name, node.flag(key).unwrap_or(false))).collect();
            items.push(Item { kind: Kind::Flags(flags), ..Item::button("mirror", "Symmetry") });
        }
        items.push(number("blend", "Blend range", 0.02, 0.002, 0.0..=10.0, 3));
        if node.kind != "shape" {
            items.push(Item::toggle("chamfer", "Blend edge", node.flag("chamfer").unwrap_or(false)));
        }
        items
    }

    /// Opens, switches and closes the pie menus by their keys. True when a pie key was used this frame.
    pub(super) fn pie_keys(&mut self, ctx: &egui::Context) -> bool {
        if ctx.egui_wants_keyboard_input() {
            return false;
        }
        let Some(menu) = Menu::ALL.into_iter().find(|m| ctx.input(|i| keymap::first_pressed(i, m.key()) && keymap::pressed(i, m.key()))) else { return false };
        if self.pie.as_ref().is_some_and(|p| p.menu == menu) {
            self.close_pie();
            return true;
        }
        // Only over the view: a key pressed with the pointer over a panel does nothing.
        let view = self.last_view;
        let Some(at) = ctx.input(|i| i.pointer.latest_pos()).filter(|p| view.contains(*p)) else { return self.pie.is_some() };
        if let Some(pie) = &self.pie
            && pie.is_dragging()
        {
            return true;
        }
        // Space must not also press a button that kept the keyboard focus.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        self.pie = Some(Pie::new(menu, menu.key(), at));
        true
    }

    fn close_pie(&mut self) {
        self.pie = None;
        // The press that closed it must not reach the view (a click selects, a drag orbits).
        self.pointer_blocked = true;
    }

    /// Draws the open pie menu and applies what was chosen in it.
    pub(super) fn pie_ui(&mut self, ctx: &egui::Context, pv: &mut crate::Preview) {
        let Some(mut pie) = self.pie.take() else { return };
        if crate::library::capturing() {
            self.pie = Some(pie);
            return;
        }
        let items = self.pie_items(pie.menu, pv);
        let title = if pie.menu == Menu::Shape && self.shape_menu_adds() { "Add" } else { pie.menu.title() };
        let events = pie.show(ctx, title, &items);
        self.pie = Some(pie);
        for event in events {
            self.apply_pie_event(event, pv);
        }
    }

    fn apply_pie_event(&mut self, event: Event, pv: &mut crate::Preview) {
        let Some(menu) = self.pie.as_ref().map(|p| p.menu) else { return };
        match event {
            Event::Closed => self.close_pie(),
            Event::Picked(id) => {
                let submenu = match id {
                    "menu shape" => Some(Menu::Shape),
                    "menu align" => Some(Menu::Align),
                    "menu function" => Some(Menu::Function),
                    "menu details" => Some(Menu::Details),
                    _ => None,
                };
                if let Some(next) = submenu {
                    self.pie = self.pie.as_ref().map(|p| p.switched(next, next.key()));
                    return;
                }
                self.close_pie();
                match (menu, id) {
                    (Menu::Shape, brush) if self.shape_menu_adds() => self.start_placing(brush),
                    (Menu::Shape, brush) => self.edit_pie_subjects(|n| {
                        if n.kind == "shape" {
                            set_brush(n, brush);
                        }
                    }),
                    (Menu::Align, part) => self.align_to_active(part),
                    (Menu::Function, mode) => self.edit_pie_subjects(|n| _ = super::set_mode(n, mode)),
                    (Menu::Details, "repeat_mode") => {
                        let radial = self.pie_subject().is_some_and(|n| n.text("repeat_mode") == Some("radial"));
                        let next = if radial { "linear" } else { "radial" };
                        self.edit_pie_subjects(|n| {
                            if n.params.contains_key("repeat_mode") {
                                n.set("repeat_mode", Value::from(next));
                            }
                        });
                    }
                    (Menu::Main, "matcap") => pv.matcap = (pv.matcap + 1) % (crate::matcap::MATCAPS.len() + 1),
                    (Menu::Main, "quality") => {
                        let at = QUALITY.iter().position(|(s, _)| *s == self.render_scale).unwrap_or(0);
                        self.render_scale = QUALITY[(at + 1) % QUALITY.len()].0;
                    }
                    (Menu::Main, "frame") => self.frame_pending = true,
                    (Menu::Main, "preferences") => self.wants_preferences = true,
                    _ => {}
                }
            }
            Event::Toggled(id, on) => match (menu, id) {
                (Menu::Main, "colors") => self.show_colors = on,
                (Menu::Main, "patches") => self.show_patches = on,
                (Menu::Main, "occlusion") => self.occlusion.0 = on,
                (Menu::Main, "curvature") => self.curvature.0 = on,
                (Menu::Main, "smooth") => self.smooth = on,
                (Menu::Main, "ortho") => self.ortho = on,
                (_, key) => self.edit_pie_subjects(|n| {
                    if n.params.contains_key(key) || key == "chamfer" {
                        n.set(key, Value::from(on));
                    }
                }),
            },
            Event::Number(id, value) => match (menu, id) {
                (Menu::Main, "roughness") => pv.roughness = value as f32,
                (Menu::Main, "metallic") => pv.metallic = value as f32,
                (_, key) => self.edit_pie_subjects(|n| {
                    if n.params.contains_key(key) || matches!(key, "blend" | "blend_strength") {
                        let whole = matches!(key, "points" | "radial_repeats");
                        n.set(key, if whole { Value::from(value.round() as i64) } else { Value::from(value) });
                    }
                }),
            },
            Event::Part(id, index, value) => match id {
                "mirror" => {
                    let key = ["mirror_x", "mirror_y", "mirror_z"][index.min(2)];
                    self.edit_pie_subjects(|n| {
                        if n.params.contains_key(key) {
                            n.set(key, Value::from(value > 0.5));
                        }
                    });
                }
                "linear_repeats" => self.edit_pie_subjects(|n| {
                    if n.params.contains_key("linear_repeats") {
                        let mut counts = n.numbers::<3>("linear_repeats").unwrap_or([1.0; 3]);
                        counts[index.min(2)] = value.round().max(1.0);
                        n.set("linear_repeats", Value::from(counts.to_vec()));
                    }
                }),
                _ => {}
            },
        }
    }
}
