//! The shape tree (left drawer) and the inspector (right panel), laid out for touch: rows and controls `ROW` points tall.
//! Names, icons and order follow the desktop Composer (src/composer.rs).

use crate::edit::NodeRef;
use crate::icons;
use crate::sdf_file::{Node, SdfFile};
use crate::viewport::Viewport;
use eframe::egui;
use eframe::egui_wgpu;

/// Height of a row and of each control, in points (a fingertip is about 40).
pub const ROW: f32 = 40.0;

pub const BRUSHES: [(&str, &str); 5] = [("sphere", "Sphere"), ("cube", "Cube"), ("cylinder", "Cylinder"), ("prism", "Prism"), ("polygon", "Polygon")];
pub const MODES: [(&str, &str); 9] = [
    ("add", "Add"),
    ("sub", "Subtract"),
    ("intersect", "Intersect"),
    ("paint", "Paint"),
    ("push", "Push"),
    ("avoid", "Avoid"),
    ("emboss", "Emboss"),
    ("deboss", "Deboss"),
    ("shell", "Shell"),
];

/// A row of the tree: a layer (`node` None) or a node of its assembly.
#[derive(Debug, PartialEq)]
pub struct Row {
    pub layer: usize,
    pub node: Option<NodeRef>,
    pub depth: usize,
    pub label: String,
    /// The icon after the eye and its tint: the operation, for nodes.
    pub mode: Option<String>,
    /// The form's icon: a shape's brush, a group or a spline.
    pub form: Option<&'static str>,
    pub hidden: bool,
}

/// Every layer, each followed by its tree (groups open; a spline's points are not listed).
pub fn rows(file: &SdfFile) -> Vec<Row> {
    fn walk(nodes: &[Node], layer: usize, path: &mut Vec<usize>, out: &mut Vec<Row>) {
        for (i, node) in nodes.iter().enumerate() {
            path.push(i);
            out.push(Row {
                layer,
                node: Some(NodeRef { layer, path: path.clone() }),
                depth: path.len(),
                label: label(node),
                mode: Some(node.text("mode").unwrap_or("add").to_string()),
                form: match node.kind.as_str() {
                    "shape" => Some(icons::brush_icon(node.text("brush").unwrap_or("sphere"))),
                    "group" => Some("group_row"),
                    "spline" => Some("shape_spline"),
                    _ => None,
                },
                hidden: node.hidden,
            });
            if node.kind == "group" {
                walk(node.children(), layer, path, out);
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    for (i, layer) in file.layers.iter().enumerate() {
        let Some(assembly) = file.assemblies.get(layer.assembly) else { continue };
        out.push(Row { layer: i, node: None, depth: 0, label: layer.name.clone(), mode: None, form: None, hidden: layer.hidden });
        walk(&assembly.shapes, i, &mut Vec::new(), &mut out);
    }
    out
}

/// A node's name in the tree, as the desktop names it: a shape by its form unless it was given a name of its own.
fn label(node: &Node) -> String {
    let brush = BRUSHES.iter().find(|(id, _)| Some(*id) == node.text("brush")).map(|(_, name)| *name);
    match (node.kind.as_str(), node.name.as_str()) {
        ("shape", "" | "Stroke") => brush.unwrap_or("Shape").into(),
        ("group", "") => "Group".into(),
        ("spline", "") => "Spline".into(),
        (kind, "") => kind.replace('_', " "),
        (_, name) => name.into(),
    }
}

/// A square icon button `ROW` tall.
pub fn icon_button(ui: &mut egui::Ui, name: &str, label: &str, selected: bool, tint: Option<egui::Color32>) -> egui::Response {
    egui_extras::install_image_loaders(ui.ctx());
    let tint = tint.unwrap_or(ui.visuals().widgets.inactive.fg_stroke.color);
    let response = ui.add(egui::Button::image(icons::image(name, 22.0, tint)).min_size(egui::vec2(ROW, ROW)).selected(selected));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
}

#[derive(Default)]
pub struct Panels {
    /// The selection the tree last scrolled to.
    shown: Option<NodeRef>,
}

impl Panels {
    /// The tree: tap a row to select (the same selection as the viewport's), the eye to hide or show.
    pub fn tree(&mut self, ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
        let rows = rows(&v.doc.file);
        let selected = v.selected.as_ref().map(|(_, r)| r.clone());
        // Scroll to a selection made in the viewport.
        let scroll = selected.is_some() && selected != self.shown;
        self.shown = selected.clone();
        let (mut select, mut toggle) = (None, None);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for row in &rows {
                ui.horizontal(|ui| {
                    ui.add_space(row.depth.saturating_sub(1) as f32 * 16.0);
                    let eye = if row.hidden { "visibility_off" } else { "visibility" };
                    if icon_button(ui, eye, &format!("Visible: {}", row.label), false, None).clicked() {
                        toggle = Some((row.layer, row.node.clone()));
                    }
                    let text = egui::RichText::new(&row.label);
                    let text = if row.hidden { text.weak() } else { text };
                    let Some(node) = &row.node else {
                        let r = ui.add(egui::Button::selectable(false, (text.strong(), egui::Atom::grow())).min_size(egui::vec2(ui.available_width(), ROW)));
                        if r.clicked() {
                            select = Some(None);
                        }
                        return;
                    };
                    // The operation and form icons inside the row's button, so the whole row takes the tap.
                    egui_extras::install_image_loaders(ui.ctx());
                    let mode = row.mode.as_deref().unwrap_or("add");
                    let mode_icon = icons::image(icons::mode_icon(mode), 20.0, icons::mode_color(mode));
                    let form_icon = icons::image(row.form.unwrap_or("shape_sphere"), 20.0, ui.visuals().text_color());
                    let is_selected = selected.as_ref() == Some(node);
                    let r = ui.add(egui::Button::selectable(is_selected, (mode_icon, form_icon, text, egui::Atom::grow())).min_size(egui::vec2(ui.available_width(), ROW)));
                    if r.clicked() {
                        select = Some(Some(node.clone()));
                    }
                    if is_selected && scroll {
                        r.scroll_to_me(Some(egui::Align::Center));
                    }
                });
            }
        });
        if let Some(pick) = select {
            v.select_ref(rs, pick);
            self.shown = v.selected.as_ref().map(|(_, r)| r.clone());
        }
        if let Some((layer, node)) = toggle {
            toggle_hidden(v, rs, layer, node.as_ref());
        }
    }
}

/// Hides or shows a node (or, with `node` None, the layer): one undo step, and the model meshed again.
pub fn toggle_hidden(v: &mut Viewport, rs: &egui_wgpu::RenderState, layer: usize, node: Option<&NodeRef>) {
    v.doc.checkpoint();
    let hidden = match node {
        Some(r) => v.doc.node_mut(r).map(|n| &mut n.hidden),
        None => v.doc.file.layers.get_mut(layer).map(|l| &mut l.hidden),
    };
    if let Some(h) = hidden {
        *h = !*h;
    }
    v.reload(rs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::Model;

    fn sphere(name: &str, at: [f64; 3], hidden: bool) -> String {
        format!(
            r#"{{"name":"{name}","hidden":{hidden},"type":"shape","position":[{},{},{}],"rotation":[0,0,0],"scale":[0.5,0.5,0.5],"color":[1,1,1],
            "mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,"mirror_z":false,"mirror_blend":0,
            "brush":"sphere","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,"repeat_mode":"linear",
            "linear_repeats":[1,1,1],"steps":[1,1,1],"radial_repeats":1,"radius":1,"repeat_axis":"x"}}"#,
            at[0], at[1], at[2]
        )
    }

    /// Each row's `NodeRef` is what the viewport picks on that node's surface: two layers (the second placed elsewhere),
    /// a rotated, scaled group, and a hidden node before visible ones (indices keep their place).
    #[test]
    fn row_paths_are_what_the_viewport_picks() {
        let group = format!(
            r#"{{"name":"g","hidden":false,"type":"group","position":[3,0,0],"rotation":[0,0.5,0],"scale":[1.5,1.5,1.5],"color":[1,1,1],"mode":"add","blend":0,"children":[{},{}]}}"#,
            sphere("b", [0.0, 0.0, 0.0], false),
            sphere("c", [0.0, 2.0, 0.0], false)
        );
        let json = format!(
            r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[
              {{"resolution":5,"shapes":[{},{},{}]}},
              {{"resolution":5,"shapes":[{}]}}],
            "layers":[{{"name":"L0","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}},
                      {{"name":"L1","assembly":1,"hidden":false,"position":[0,0,6],"rotation":[0,0,0],"scale":[2,2,2]}}]}}"#,
            sphere("hid", [-3.0, 0.0, 0.0], true),
            sphere("a", [0.0, 0.0, 0.0], false),
            group,
            sphere("d", [0.0, 1.0, 0.0], false)
        );
        let file = SdfFile::from_json(&json).unwrap();
        let model = Model::of(&file);
        let rows = rows(&file);
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["L0", "hid", "a", "g", "b", "c", "L1", "d"]);
        // A point inside each visible sphere, in file coordinates (the group: rotation about Y keeps y; scale 1.5).
        let inside = [("a", [0.0, 0.0, 0.0]), ("b", [3.0, 0.0, 0.0]), ("c", [3.0, 3.0, 0.0]), ("d", [0.0, 2.0, 6.0])];
        for (name, p) in inside {
            let row = rows.iter().find(|r| r.label == name).unwrap();
            let (field, path) = model.owner(p).unwrap();
            assert_eq!(Some(NodeRef { layer: model.layer_of[field], path }), row.node, "{name}");
        }
        assert_eq!(rows[1].node, Some(NodeRef { layer: 0, path: vec![0] }));
        assert!(rows[1].hidden);
    }
}
