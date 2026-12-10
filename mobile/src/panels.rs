//! The shape tree (left drawer) and the inspector (right panel), laid out for touch: tree rows and buttons `ROW` points
//! tall, the inspector's controls a more compact `FIELD`.
//! Names, icons and order follow the desktop Composer (src/composer.rs).

use crate::edit::{NodeRef, Zone};
use crate::icons;
use crate::sdf_file::{Node, SdfFile};
use crate::viewport::{Mode, Side, Viewport};
use crate::composer_reference::ReferenceSettings;
use eframe::egui;
use eframe::egui_wgpu;

/// Height of a row and of each control, in points (a fingertip is about 40).
pub const ROW: f32 = 40.0;
const FIELD: f32 = 32.0;
/// The drag handle at the end of a node's row.
const HANDLE: f32 = 32.0;
/// The collapse button before a group's row.
const CHEVRON: f32 = 28.0;
/// The thumb bar's buttons: the most used actions.
const THUMB: f32 = 48.0;
/// The snap grid sizes offered, in file units.
const GRID_STEPS: [f64; 6] = [0.01, 0.025, 0.05, 0.1, 0.25, 0.5];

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
    /// The colour of the group the row is, or is in.
    pub group: Option<egui::Color32>,
}

/// The top-level groups' colours, in tree order and then over again: soft blue, teal, green, sand, mauve and rose (red
/// last, so it is not read as an error).
const GROUPS: [egui::Color32; 6] = [
    egui::Color32::from_rgb(110, 140, 195),
    egui::Color32::from_rgb(95, 165, 165),
    egui::Color32::from_rgb(125, 170, 115),
    egui::Color32::from_rgb(190, 170, 115),
    egui::Color32::from_rgb(170, 125, 170),
    egui::Color32::from_rgb(190, 125, 130),
];

/// The `n`th sub-group's colour: its parent's, lighter and darker in turn.
fn variation(parent: egui::Color32, n: usize) -> egui::Color32 {
    let (to, part) = if n % 2 == 0 { (255.0, 0.5) } else { (0.0, 0.4) };
    let [r, g, b] = [parent.r(), parent.g(), parent.b()].map(|c| (f32::from(c) * (1.0 - part) + to * part) as u8);
    egui::Color32::from_rgb(r, g, b)
}

/// Every layer, each followed by its tree (groups and splines open).
pub fn rows(file: &SdfFile) -> Vec<Row> {
    // `next` counts the groups beside each other: at the top across the whole file, below that within one parent.
    fn walk(nodes: &[Node], layer: usize, path: &mut Vec<usize>, inherited: Option<egui::Color32>, next: &mut usize, out: &mut Vec<Row>) {
        for (i, node) in nodes.iter().enumerate() {
            path.push(i);
            let group = if node.kind == "group" {
                let n = *next;
                *next += 1;
                Some(inherited.map_or(GROUPS[n % GROUPS.len()], |c| variation(c, n)))
            } else {
                inherited
            };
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
                    "control_point" => Some("spline_point"),
                    _ => None,
                },
                hidden: node.hidden,
                group,
            });
            if node.kind == "group" {
                walk(node.children(), layer, path, group, &mut 0, out);
            } else if node.kind == "spline" {
                walk(node.children(), layer, path, group, next, out);
            }
            path.pop();
        }
    }
    let (mut out, mut next) = (Vec::new(), 0);
    for (i, layer) in file.layers.iter().enumerate() {
        let Some(assembly) = file.assemblies.get(layer.assembly) else { continue };
        out.push(Row { layer: i, node: None, depth: 0, label: layer.name.clone(), mode: None, form: None, hidden: layer.hidden, group: None });
        walk(&assembly.shapes, i, &mut Vec::new(), None, &mut next, &mut out);
    }
    out
}

/// Keeps each collapsed group's place up to date: where it was; else wherever it went; else, edited in place, whatever
/// group is there now.
fn follow(collapsed: &mut Vec<(NodeRef, Node)>, doc: &crate::edit::Doc, rows: &[Row]) {
    collapsed.retain_mut(|(r, was)| {
        if doc.node(r) == Some(was) {
            return true;
        }
        if let Some(moved) = rows.iter().filter_map(|row| row.node.as_ref()).find(|n| doc.node(n) == Some(was)) {
            *r = moved.clone();
            return true;
        }
        match doc.node(r).filter(|n| n.kind == "group" || n.kind == "spline") {
            Some(n) => {
                *was = n.clone();
                true
            }
            None => false,
        }
    });
}

/// Whether `node` is somewhere inside the group `group`.
fn inside(node: &NodeRef, group: &NodeRef) -> bool {
    node.layer == group.layer && node.path.len() > group.path.len() && node.path.starts_with(&group.path)
}

/// A node's name in the tree, as the desktop names it: a shape by its form unless it was given a name of its own.
fn label(node: &Node) -> String {
    let brush = BRUSHES.iter().find(|(id, _)| Some(*id) == node.text("brush")).map(|(_, name)| *name);
    match (node.kind.as_str(), node.name.as_str()) {
        ("shape", "" | "Stroke") => brush.unwrap_or("Shape").into(),
        ("group", "") => "Group".into(),
        ("spline", "") => "Spline".into(),
        ("control_point", "") => "Point".into(),
        (kind, "") => kind.replace('_', " "),
        (_, name) => name.into(),
    }
}

/// A square icon button `ROW` tall.
pub fn icon_button(ui: &mut egui::Ui, name: &str, label: &str, selected: bool, tint: Option<egui::Color32>) -> egui::Response {
    sized_button(ui, ROW, name, label, selected, tint)
}

fn sized_button(ui: &mut egui::Ui, size: f32, name: &str, label: &str, selected: bool, tint: Option<egui::Color32>) -> egui::Response {
    egui_extras::install_image_loaders(ui.ctx());
    let tint = tint.unwrap_or(ui.visuals().widgets.inactive.fg_stroke.color);
    let response = ui.add(egui::Button::image(icons::image(name, size * 0.55, tint)).min_size(egui::vec2(size, size)).selected(selected));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
}

/// The most used actions, where the left thumb rests: undo, redo, snap, duplicate and delete, and under them (nearest the thumb) what the pen
/// does: move, rotate, scale or place a new shape.
// Right-handed only; a left-handed mode mirrors this later (docs/android-plan.md).
pub fn thumb_bar(ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        ui.horizontal(|ui| edit_buttons(ui, THUMB, v, rs));
        ui.horizontal(|ui| tool_buttons(ui, THUMB, v));
    });
}

/// The thumb bar on one line, along the bottom of an upright phone.
pub fn thumb_row(ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.spacing_mut().button_padding = egui::Vec2::ZERO;
        let size = ((ui.available_width() - 9.0 * 3.0) / 10.0).min(THUMB);
        edit_buttons(ui, size, v, rs);
        tool_buttons(ui, size, v);
    });
}

/// Undo, redo, snap, duplicate and delete.
fn edit_buttons(ui: &mut egui::Ui, size: f32, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
    let faded = ui.visuals().weak_text_color();
    let (undo, redo) = (v.doc.can_undo(), v.doc.can_redo());
    if sized_button(ui, size, "undo", "Undo", false, (!undo).then_some(faded)).on_hover_text("Undo (two-finger tap)").clicked() && v.doc.undo() {
        v.reload(rs);
    }
    if sized_button(ui, size, "redo", "Redo", false, (!redo).then_some(faded)).on_hover_text("Redo (three-finger tap)").clicked() && v.doc.redo() {
        v.reload(rs);
    }
    let snap = sized_button(ui, size, "snap", "Snap", v.snap, None).on_hover_text("Move and scale in steps, rotate in steps of 15 degrees. Hold for the grid size.");
    if snap.clicked() {
        v.snap = !v.snap;
    }
    // Held (or right-clicked): the grid sizes. Picking one turns snap on.
    egui::Popup::context_menu(&snap).show(|ui| {
        ui.label("Grid size");
        for step in GRID_STEPS {
            if ui.add(egui::Button::selectable(v.snap_step == step, step.to_string()).min_size(egui::vec2(96.0, ROW))).clicked() {
                v.snap_step = step;
                v.snap = true;
            }
        }
    });
    let selected = v.selected.is_some();
    if sized_button(ui, size, "duplicate", "Duplicate", false, (!selected).then_some(faded)).on_hover_text("Duplicate the selected shape").clicked() && selected {
        v.duplicate_selected(rs);
    }
    if sized_button(ui, size, "delete", "Delete", false, (!selected).then_some(faded)).on_hover_text("Delete the selected shape").clicked() && selected {
        v.delete_selected(rs);
    }
}

/// Move, rotate, scale and place, and whose axes the first two go along.
fn tool_buttons(ui: &mut egui::Ui, size: f32, v: &mut Viewport) {
    for (mode, name, icon) in [(Mode::Move, "Move", "move"), (Mode::Rotate, "Rotate", "rotate"), (Mode::Scale, "Scale", "scale")] {
        if sized_button(ui, size, icon, name, v.place.is_none() && v.gizmo_mode == mode, None).on_hover_text(name).clicked() {
            v.gizmo_mode = mode;
            v.place = None;
        }
    }
    if sized_button(ui, size, "add_point", "Place", v.place.is_some(), None).on_hover_text("Add on the surface: tap with the pen, drag for the size").clicked() {
        v.place = match v.place {
            Some(_) => None,
            None => Some("sphere"),
        };
    }
    let (icon, name) = if v.local_axes { ("local", "Local") } else { ("global", "World") };
    if sized_button(ui, size, icon, name, v.local_axes, None).on_hover_text("Move and rotate along the shape's own axes, or the world's").clicked() {
        v.local_axes = !v.local_axes;
    }
}

/// The camera buttons, down the left side of the view.
pub fn camera_bar(ctx: &egui::Context, v: &mut Viewport) {
    if !v.rect.is_finite() {
        return;
    }
    let at = v.rect.left_center() + egui::vec2(8.0, 0.0);
    egui::Area::new(egui::Id::unique("camera bar")).order(egui::Order::Foreground).fixed_pos(at).pivot(egui::Align2::LEFT_CENTER).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| camera_buttons(ui, v));
    });
}

pub fn camera_buttons(ui: &mut egui::Ui, v: &mut Viewport) {
    ui.vertical(|ui| {
        let size = egui::vec2(1.5 * ROW, ROW);
        let button = |ui: &mut egui::Ui, text: &str, enabled: bool, hint: &str| ui.add_enabled(enabled, egui::Button::new(text).min_size(size)).on_hover_text(hint).clicked();
        if button(ui, "All", true, "Frame everything") {
            v.frame_all();
        }
        if button(ui, "Selected", v.selected.is_some(), "Frame the selected shape") {
            v.frame_selected();
        }
        ui.separator();
        for (side, name) in [(Side::Front, "Front"), (Side::Right, "Right"), (Side::Top, "Top")] {
            if button(ui, name, true, &format!("Look from the {}", name.to_lowercase())) {
                v.look(side);
            }
        }
    });
}

#[derive(Default)]
pub struct Panels {
    /// The selection the tree last scrolled to.
    shown: Option<NodeRef>,
    /// Groups whose children the tree leaves out, each with the group as it was last seen, to find it again when a
    /// change of structure moves it. Never saved.
    collapsed: Vec<(NodeRef, Node)>,
    /// The node being dragged by its handle.
    dragged: Option<NodeRef>,
    /// The layer "Delete layer" asks about.
    deleting: Option<usize>,
    /// An inspector gesture (a slider drag, typing into a field) has made its undo step.
    gesture: bool,
    picker: Picker,
    /// The active layer's name being edited: (layer, text, field has focus).
    layer_name: (usize, String, bool),
    /// The finger on the screen: its touch id, where it came down, and once it has moved far enough, whether sideways.
    finger: Option<(u64, egui::Pos2, Option<bool>)>,
    /// The inspector's scroll area as a drag target.
    scroll: Option<egui::Id>,
    /// A phone's soft keyboard is up: the field typed in is kept at the top of its panel, clear of it.
    pub typing: bool,
}

/// How far a finger moves before its direction counts, in points.
const SWIPE: f32 = 10.0;

/// What the inspector's widgets did this frame: whether one is being dragged or typed into.
#[derive(Default)]
struct Track {
    dragging: bool,
    focus: bool,
    typing: bool,
}

impl Track {
    fn add(&mut self, r: egui::Response) -> bool {
        self.dragging |= r.dragged();
        self.focus |= r.has_focus();
        if self.typing && r.has_focus() {
            r.scroll_to_me(Some(egui::Align::TOP));
        }
        r.changed()
    }
}

/// Width of the inspector's label column.
const LABEL: f32 = 58.0;
/// Width of a row's reset button.
const RESET: f32 = 24.0;

/// The inspector's compact look: smaller text and tighter spacing than the rest of the app.
fn compact(ui: &mut egui::Ui) {
    let style = ui.style_mut();
    for (text, size) in [(egui::TextStyle::Body, 12.0), (egui::TextStyle::Button, 12.0), (egui::TextStyle::Heading, 15.0)] {
        style.text_styles.insert(text, egui::FontId::proportional(size));
    }
    style.spacing.item_spacing.x = 4.0;
    style.spacing.button_padding.x = 2.0;
    style.spacing.interact_size = egui::vec2(24.0, FIELD);
}

/// One inspector row: the label, the field area (`add` gets its width) and, with `reset` Some(enabled), a reset button
/// at the end. Returns `add`'s result and whether reset was tapped.
fn row<R>(ui: &mut egui::Ui, label: &str, reset: Option<bool>, add: impl FnOnce(&mut egui::Ui, f32) -> R) -> (R, bool) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(LABEL, FIELD), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(LABEL);
            ui.add(egui::Label::new(label).truncate());
        });
        let width = (ui.available_width() - RESET - ui.spacing().item_spacing.x).max(60.0);
        let field = ui.allocate_ui_with_layout(egui::vec2(width, FIELD), egui::Layout::left_to_right(egui::Align::Center), |ui| add(ui, width));
        // So a test can press on a field.
        #[cfg(test)]
        ui.data_mut(|d| d.insert_temp(egui::Id::unique(("row", label)), field.response.rect));
        let r = field.inner;
        let reset = reset.is_some_and(|on| {
            egui_extras::install_image_loaders(ui.ctx());
            let tint = if on { ui.visuals().widgets.inactive.fg_stroke.color } else { ui.visuals().weak_text_color() };
            ui.add_enabled(on, egui::Button::image(icons::image("reset", 16.0, tint)).min_size(egui::vec2(RESET, FIELD))).clicked()
        });
        (r, reset)
    })
    .inner
}

/// A relative-drag number field; a tap types a value (applied on Enter or tapping away, not per key).
fn drag(value: &mut f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>) -> egui::DragValue<'_> {
    let d = egui::DragValue::new(value).speed(speed).update_while_editing(false);
    match range {
        Some(r) => d.range(r),
        None => d,
    }
}

fn number(ui: &mut egui::Ui, t: &mut Track, label: &str, value: &mut f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>) -> bool {
    row(ui, label, None, |ui, w| t.add(ui.add_sized([w, FIELD], drag(value, speed, range)))).0
}

/// Three fields; returns which changed and whether reset was tapped.
fn vec3(ui: &mut egui::Ui, t: &mut Track, label: &str, value: &mut [f64; 3], speed: f64, reset: Option<bool>) -> ([bool; 3], bool) {
    row(ui, label, reset, |ui, w| {
        let each = (w - 2.0 * ui.spacing().item_spacing.x) / 3.0;
        value.each_mut().map(|v| t.add(ui.add_sized([each, FIELD], drag(v, speed, None))))
    })
}

/// A number setting of the node; written only when changed, so untouched settings stay as the file has them.
fn param_number(ui: &mut egui::Ui, t: &mut Track, node: &mut Node, key: &str, label: &str, default: f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>) -> bool {
    let mut value = node.number(key).unwrap_or(default);
    let changed = number(ui, t, label, &mut value, speed, range);
    if changed {
        node.set(key, value);
    }
    changed
}

/// A toggle button `FIELD` tall.
fn toggle(ui: &mut egui::Ui, on: bool, text: &str, width: f32) -> bool {
    ui.add(egui::Button::selectable(on, text).frame_when_inactive(true).min_size(egui::vec2(width, FIELD))).clicked()
}

/// Replaces the selected node with `node`: one undo step is the caller's. A name changes nothing drawn and is set
/// without meshing; anything else, colour included (it is stored per vertex), goes through `apply_edit`.
pub fn set_node(v: &mut Viewport, rs: &egui_wgpu::RenderState, node: Node) {
    let Some((_, r)) = v.selected.clone() else { return };
    let Some(old) = v.doc.node(&r) else { return };
    let mut same = node.clone();
    same.name = old.name.clone();
    if same == *old {
        if let Some(n) = v.doc.node_mut(&r) {
            *n = node;
        }
        v.doc.touch();
    } else {
        let (old, others) = (old.clone(), v.extra.clone());
        v.edit_selection(rs, |doc, r| {
            for other in &others {
                if let Some(n) = doc.node_mut(other) {
                    crate::edit::copy_changes(&old, &node, n);
                }
            }
            doc.node_mut(r).map(|n| *n = node).is_some()
        });
    }
}

impl Panels {
    /// The tree: tap a row to select (the same selection as the viewport's), the eye to hide or show. Above it the add
    /// buttons, down its side the organise buttons, under it the thumb bar.
    pub fn tree(&mut self, ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
        egui::Panel::bottom("thumb bar").frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 4))).show(ui, |ui| thumb_bar(ui, v, rs));
        self.outliner(ui, v, rs);
    }

    /// The tree without the thumb bar.
    pub fn outliner(&mut self, ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
        egui::Panel::top("tree add").frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 4))).show(ui, |ui| add_buttons(ui, v, rs));
        egui::Panel::right("tree organise").resizable(false).exact_size(ROW + 4.0).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| organise_buttons(ui, v, rs));
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.tree_rows(ui, v, rs));
    }

    fn tree_rows(&mut self, ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
        v.active_layer = v.active_layer.min(v.doc.file.layers.len().saturating_sub(1));
        let rows = rows(&v.doc.file);
        let selected = v.selected.as_ref().map(|(_, r)| r.clone());
        // Scroll to a selection made in the viewport.
        let scroll = selected.is_some() && selected != self.shown;
        self.shown = selected.clone();
        follow(&mut self.collapsed, &v.doc, &rows);
        // A selection made in the view opens the groups above it.
        if scroll && let Some(s) = &selected {
            self.collapsed.retain(|(g, _)| !inside(s, g));
        }
        let (mut select, mut toggle, mut fold, mut add) = (None, None, None, None);
        // While a row is dragged: the row under the pointer and where on it.
        let pointer = ui.input(|i| i.pointer.interact_pos()).filter(|_| self.dragged.is_some());
        let mut onto: Option<(usize, Option<NodeRef>, Zone)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let view = ui.clip_rect();
            let pointer = pointer.filter(|p| view.contains(*p));
            let mut last = None;
            for row in &rows {
                if row.node.as_ref().is_some_and(|n| self.collapsed.iter().any(|(g, _)| inside(n, g))) {
                    continue;
                }
                // Ids by the row's node, so rows coming and going above it do not change them (a drag would be dropped).
                let drawn = ui.push_id((row.layer, row.node.as_ref().map(|n| &n.path)), |ui| ui.horizontal(|ui| {
                    ui.add_space(row.depth.saturating_sub(1) as f32 * 16.0);
                    let eye = if row.hidden { "visibility_off" } else { "visibility" };
                    if icon_button(ui, eye, &format!("Visible: {}", row.label), false, None).clicked() {
                        toggle = Some((row.layer, row.node.clone()));
                    }
                    if matches!(row.form, Some("group_row" | "shape_spline"))
                        && let Some(node) = &row.node
                    {
                        let open = !self.collapsed.iter().any(|(g, _)| g == node);
                        let text = if open { "Collapse" } else { "Expand" };
                        if sized_button(ui, CHEVRON, if open { "expanded" } else { "collapsed" }, &format!("{text}: {}", row.label), false, None).clicked() {
                            fold = Some(node.clone());
                        }
                    }
                    let text = egui::RichText::new(&row.label);
                    let text = if row.hidden { text.weak() } else { text };
                    let Some(node) = &row.node else {
                        // A layer: tapping makes it the active one (where new shapes go) and deselects.
                        let r = ui.add(egui::Button::selectable(selected.is_none() && v.active_layer == row.layer, (text.strong(), egui::Atom::grow())).min_size(egui::vec2(ui.available_width(), ROW)));
                        if r.clicked() {
                            select = Some(None);
                            v.active_layer = row.layer;
                        }
                        return;
                    };
                    // The operation and form icons inside the row's button, so the whole row takes the tap.
                    egui_extras::install_image_loaders(ui.ctx());
                    let mode = row.mode.as_deref().unwrap_or("add");
                    // A point has no operation of its own.
                    let tint = if row.form == Some("spline_point") { egui::Color32::TRANSPARENT } else { icons::mode_color(mode) };
                    let mode_icon = icons::image(icons::mode_icon(mode), 20.0, tint);
                    let form_tint = row.group.filter(|_| row.form == Some("group_row"));
                    let form_icon = icons::image(row.form.unwrap_or("shape_sphere"), 20.0, form_tint.unwrap_or(ui.visuals().text_color()));
                    let is_selected = v.is_selected(node);
                    let width = ui.available_width() - HANDLE - ui.spacing().item_spacing.x;
                    let r = ui.add(egui::Button::selectable(is_selected, (mode_icon, form_icon, text, egui::Atom::grow())).truncate().min_size(egui::vec2(width, ROW)));
                    // Only the handle drags: a drag anywhere else scrolls the list.
                    let (rect, handle) = ui.allocate_exact_size(egui::vec2(HANDLE, ROW), egui::Sense::drag());
                    icons::image("drag_handle", 18.0, ui.visuals().weak_text_color()).paint_at(ui, egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(18.0)));
                    handle.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Drag: {}", row.label)));
                    if handle.drag_started() {
                        self.dragged = Some(node.clone());
                    }
                    #[cfg(test)]
                    ui.data_mut(|d| {
                        d.insert_temp(egui::Id::unique(("handle", &row.label)), rect);
                        d.insert_temp(egui::Id::unique(("tree row", &row.label)), r.rect);
                    });
                    if r.clicked() {
                        if v.several || ui.input(|i| i.modifiers.command || i.modifiers.shift) {
                            add = Some(node.clone());
                        } else {
                            select = Some(Some(node.clone()));
                        }
                    }
                    if selected.as_ref() == Some(node) && scroll {
                        r.scroll_to_me(Some(egui::Align::Center));
                    }
                }))
                .response
                .rect;
                last = Some((row.layer, drawn.bottom()));
                // The group's bar, in the indent: no width of its own.
                if let Some(colour) = row.group {
                    let left = drawn.left() + row.depth.saturating_sub(1) as f32 * 16.0;
                    let bar = egui::Rect::from_x_y_ranges(left..=left + 3.0, drawn.y_range());
                    ui.painter().rect_filled(bar.expand2(egui::vec2(0.0, ui.spacing().item_spacing.y / 2.0)), 0.0, colour);
                }
                // A little taller than the row, so there is no gap between rows to miss.
                if let Some(p) = pointer
                    && p.y >= drawn.top() - 2.0
                    && p.y < drawn.bottom() + 2.0
                {
                    let part = (p.y - drawn.top()) / drawn.height().max(1.0);
                    let zone = match &row.node {
                        None => Zone::Inside,
                        Some(_) if part < 0.25 => Zone::Before,
                        Some(_) if part > 0.75 => Zone::After,
                        Some(_) => Zone::Inside,
                    };
                    let stroke = egui::Stroke::new(2.0, egui::Color32::from_rgb(235, 150, 70));
                    match zone {
                        Zone::Before => _ = ui.painter().hline(drawn.x_range(), drawn.top(), stroke),
                        Zone::After => _ = ui.painter().hline(drawn.x_range(), drawn.bottom(), stroke),
                        Zone::Inside => _ = ui.painter().rect_stroke(drawn, 3.0, stroke, egui::StrokeKind::Inside),
                    }
                    onto = Some((row.layer, row.node.clone(), zone));
                }
            }
            if let (Some(p), None, Some((layer, bottom))) = (pointer, &onto, last) {
                // Under the last row: to the end.
                if p.y > bottom {
                    onto = Some((layer, None, Zone::After));
                }
            }
            // Held near the top or bottom edge, the list scrolls.
            if let Some(p) = pointer {
                let by = if p.y < view.top() + ROW / 2.0 { 6.0 } else if p.y > view.bottom() - ROW / 2.0 { -6.0 } else { 0.0 };
                if by != 0.0 {
                    ui.scroll_with_delta_animation(egui::vec2(0.0, by), egui::style::ScrollAnimation::none());
                    ui.ctx().request_repaint();
                }
            }
        });
        if !ui.input(|i| i.pointer.any_down())
            && let Some(from) = self.dragged.take()
            && let Some((layer, node, zone)) = onto
        {
            v.structural(rs, |d, _| d.drop_node(&from, layer, node.as_ref().map(|n| n.path.as_slice()), zone).map(Some));
        }
        if let Some(node) = fold {
            match self.collapsed.iter().position(|(g, _)| *g == node) {
                Some(i) => _ = self.collapsed.remove(i),
                None => self.collapsed.extend(v.doc.node(&node).cloned().map(|n| (node, n))),
            }
        }
        if let Some(pick) = select {
            v.select_ref(rs, pick);
            self.shown = v.selected.as_ref().map(|(_, r)| r.clone());
        }
        if let Some(node) = add {
            v.toggle_selected(rs, node);
            self.shown = v.selected.as_ref().map(|(_, r)| r.clone());
        }
        if let Some((layer, node)) = toggle {
            toggle_hidden(v, rs, layer, node.as_ref());
        }
    }

    /// With nothing selected: the active layer's settings and how the scene is shown.
    pub(crate) fn scene(&mut self, ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState, resolution: &mut usize, power: &mut crate::power::Power, reference: &mut crate::reference::State) {
        let layer = v.active_layer.min(v.doc.file.layers.len().saturating_sub(1));
        let Some((name, hidden)) = v.doc.file.layers.get(layer).map(|l| (l.name.clone(), l.hidden)) else { return };
        if self.layer_name.0 != layer || (!self.layer_name.2 && self.layer_name.1 != name) {
            self.layer_name = (layer, name.clone(), false);
        }
        let scrolling = self.finger_scrolls(ui);
        let mut t = Track { typing: self.typing, ..Default::default() };
        let mut placed = reference.settings.clone();
        let area = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            compact(ui);
            ui.heading("Layer");
            // Applied when the field loses focus.
            let edit = row(ui, "Name", None, |ui, w| ui.add_sized([w, FIELD], egui::TextEdit::singleline(&mut self.layer_name.1).align(egui::Align2::LEFT_CENTER))).0;
            self.layer_name.2 = edit.has_focus();
            if self.typing && edit.has_focus() {
                edit.scroll_to_me(Some(egui::Align::TOP));
            }
            if edit.lost_focus() && self.layer_name.1 != name {
                v.doc.rename_layer(layer, &self.layer_name.1.clone());
            }
            if row(ui, "Visible", None, |ui, w| toggle(ui, !hidden, if hidden { "Hidden" } else { "Shown" }, w)).0 {
                toggle_hidden(v, rs, layer, None);
            }
            let more = v.doc.file.layers.len() > 1;
            if row(ui, "Layer", None, |ui, w| ui.add_enabled(more, egui::Button::new("Delete layer").min_size(egui::vec2(w, FIELD))).clicked()).0 {
                self.deleting = Some(layer);
            }
            ui.separator();
            ui.heading("Reference");
            reference_rows(ui, &mut t, v, reference, &mut placed);
            ui.separator();
            ui.heading("File");
            ui.add(egui::Label::new(&v.doc.name).truncate());
            if sized_button(ui, THUMB, "paint", "Colours", v.show_colors, None).on_hover_text("Draw the shapes in the colours stored in the file").clicked() {
                v.show_colors = !v.show_colors;
            }
            ui.label("Resolution");
            ui.horizontal_wrapped(|ui| {
                for res in [64, 128, 160, 256, 384] {
                    if toggle(ui, *resolution == res, &res.to_string(), FIELD) {
                        *resolution = res;
                        v.resolution = res;
                        v.remesh(rs);
                    }
                }
            });
            ui.label("Frames per second, at most");
            for (state, name) in crate::power::STATES.into_iter().enumerate() {
                ui.label(if state == power.state() { format!("{name} (now)") } else { name.into() });
                ui.horizontal_wrapped(|ui| {
                    for c in crate::power::CAPS {
                        if toggle(ui, power.caps[state] == c, &c.to_string(), FIELD) {
                            power.caps[state] = c;
                            crate::files::save_caps(power.caps);
                        }
                    }
                });
            }
            if power.hot() {
                ui.label(format!("The device is hot: {} at most for now", crate::power::HOT_CAP));
            }
            // Room to scroll the last field up to the top.
            if t.typing {
                ui.add_space(ui.clip_rect().height());
            }
        });
        self.scroll = Some(area.id.with("area"));
        if !scrolling {
            reference.set(placed);
        }
        self.confirm_delete_layer(ui.ctx(), v, rs);
        // Written once the drag is over.
        if !ui.input(|i| i.pointer.any_down()) {
            reference.keep();
        }
    }

    fn confirm_delete_layer(&mut self, ctx: &egui::Context, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
        let Some(layer) = self.deleting else { return };
        let Some(name) = v.doc.file.layers.get(layer).map(|l| l.name.clone()) else {
            self.deleting = None;
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("delete layer")).show(ctx, |ui| {
            ui.set_max_width(260.0);
            ui.label(format!("Delete the layer \"{name}\" and its shapes? Undo brings it back."));
            ui.horizontal(|ui| {
                let button = |ui: &mut egui::Ui, text| ui.add(egui::Button::new(text).min_size(egui::vec2(96.0, ROW))).clicked();
                (button(ui, "Delete"), button(ui, "Cancel"))
            })
            .inner
        });
        let (delete, cancel) = modal.inner;
        if delete {
            v.structural(rs, |d, _| d.delete_layer(layer).then_some(None));
        }
        if delete || cancel || modal.should_close() {
            self.deleting = None;
        }
    }

    /// A finger changes a value by a tap (to type it) or a sideways drag. Any other drag scrolls the panel, even one
    /// that starts on a number field or the colour picker: they would take it, so it is handed to the scroll area. True
    /// when what the widgets change this frame is to be dropped.
    fn finger_scrolls(&mut self, ui: &egui::Ui) -> bool {
        self.follow_finger(ui.ctx());
        let way = self.finger.map(|f| f.2);
        if way == Some(Some(false))
            && let Some(scroll) = self.scroll
            && ui.ctx().dragged_id().is_some_and(|d| d != scroll)
        {
            ui.ctx().set_dragged_id(scroll);
        }
        // Until its direction shows, a finger that is down changes nothing; a scrolling one not even as it lifts.
        way == Some(Some(false)) || (way == Some(None) && ui.input(|i| i.pointer.any_down()))
    }

    /// Notes where a finger came down and which way it went.
    fn follow_finger(&mut self, ctx: &egui::Context) {
        ctx.input(|i| {
            if !i.pointer.any_down() && !i.pointer.any_released() {
                self.finger = None;
            }
            // A pen or mouse press is not a finger's.
            if i.pointer.any_pressed() {
                self.finger = None;
            }
            for e in &i.raw.events {
                let egui::Event::Touch { id, phase, pos, .. } = e else { continue };
                if *phase == egui::TouchPhase::Start {
                    if self.finger.is_none() && crate::viewport::touch_tool(id.0) == crate::viewport::Tool::Finger {
                        self.finger = Some((id.0, *pos, None));
                    }
                } else if let Some((finger, from, way @ None)) = &mut self.finger
                    && *finger == id.0
                    && from.distance(*pos) >= SWIPE
                {
                    let d = *pos - *from;
                    *way = Some(d.x.abs() > 1.5 * d.y.abs());
                }
            }
        });
    }

    /// The selected node's settings, as the desktop Composer's inspector lists them. The widgets edit a copy; a change
    /// replaces the node (`set_node`), with one undo step per gesture: the first change of a drag or of typing makes
    /// it, and while a slider is dragged the viewport meshes at half resolution (`holding`).
    pub fn inspector(&mut self, ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
        let Some(original) = v.selected.as_ref().and_then(|(_, r)| v.doc.node(r)).cloned() else { return };
        let mut node = original.clone();
        let mut t = Track { typing: self.typing, ..Default::default() };
        let scrolling = self.finger_scrolls(ui);
        let several = (!v.extra.is_empty()).then(|| v.extra.len() + 1);
        let area = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            compact(ui);
            if let Some(n) = several {
                ui.weak(format!("{n} selected. What you change here changes on all of them."));
            }
            node_fields(ui, &mut t, &mut node, &mut self.picker, several.is_some());
            // Room to scroll the last field up to the top.
            if t.typing {
                ui.add_space(ui.clip_rect().height());
            }
        });
        self.scroll = Some(area.id.with("area"));
        if scrolling {
            node = original.clone();
        }
        let changed = node != original;
        if changed && !self.gesture {
            v.doc.checkpoint();
        }
        // A gesture lasts while the pen or finger stays down (it may rest without changing anything) or a field is typed in.
        let down = ui.input(|i| i.pointer.any_down());
        self.gesture = (self.gesture || changed) && (t.dragging || t.focus || down);
        v.holding = self.gesture && t.dragging;
        if changed {
            set_node(v, rs, node);
        }
    }
}

/// Which reference model is beside the composition and where; the widgets edit `s`.
fn reference_rows(ui: &mut egui::Ui, t: &mut Track, v: &Viewport, reference: &crate::reference::State, s: &mut ReferenceSettings) {
    use crate::reference::{library_files, name};
    row(ui, "Model", None, |ui, w| {
        egui::ComboBox::from_id_salt("reference model").width(w).selected_text(name(&s.path)).truncate().show_ui(ui, |ui| {
            let mut paths = vec![std::path::PathBuf::new(), crate::meshformats::HUMAN.into()];
            paths.extend(library_files());
            for path in paths {
                if ui.add(egui::Button::selectable(s.path == path, name(&path)).min_size(egui::vec2(200.0, ROW))).clicked() {
                    // Choosing a model shows it.
                    s.visible = !path.as_os_str().is_empty();
                    s.path = path;
                }
            }
        });
    });
    if s.path.as_os_str().is_empty() {
        return;
    }
    if row(ui, "Visible", None, |ui, w| toggle(ui, s.visible, if s.visible { "Shown" } else { "Hidden" }, w)).0 {
        s.visible = !s.visible;
    }
    if !s.visible {
        return;
    }
    if let Some(e) = reference.error() {
        ui.colored_label(ui.visuals().warn_fg_color, e);
    }
    number(ui, t, "Height", &mut s.height, 0.02, Some(0.05..=1000.0));
    vec3(ui, t, "Position", &mut s.offset, 0.02, None);
    number(ui, t, "Turn", &mut s.yaw, 1.0, Some(-180.0..=180.0));
    let mut opacity = f64::from(s.opacity);
    if number(ui, t, "Opacity", &mut opacity, 0.005, Some(0.1..=1.0)) {
        s.opacity = opacity as f32;
    }
    if ui.add(egui::Button::new("Stand beside the model").min_size(egui::vec2(ui.available_width(), ROW))).clicked()
        && let Some(offset) = v.beside(reference.width(s.height), s.height)
    {
        s.offset = offset;
    }
}

/// Add a shape, a group or a layer.
fn add_buttons(ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.spacing_mut().button_padding = egui::Vec2::ZERO;
        // All eight on one line, however narrow the panel is.
        let size = ((ui.available_width() - 7.0 * 3.0) / 8.0).min(ROW);
        for (id, label) in BRUSHES {
            if sized_button(ui, size, icons::brush_icon(id), &format!("Add {}", label.to_lowercase()), false, None).on_hover_text(format!("Add a {}", label.to_lowercase())).clicked() {
                v.add_shape(rs, id);
            }
        }
        if sized_button(ui, size, "shape_spline", "Add spline", false, None).on_hover_text("Add a spline").clicked() {
            v.add_shape(rs, "spline");
        }
        if sized_button(ui, size, "group_row", "Add group", false, None).on_hover_text("Add an empty group").clicked() {
            v.add_shape(rs, "group");
        }
        if sized_button(ui, size, "add_layer", "Add layer", false, None).on_hover_text("Add a layer").clicked() {
            let new = v.doc.add_layer();
            v.structural(rs, |_, _| Some(None));
            v.active_layer = new;
        }
    });
}

/// What can be done with the selected node, in a column beside the tree as on desktop.
fn organise_buttons(ui: &mut egui::Ui, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
    let has = v.selected.is_some();
    // The rest are for one node at a time.
    let one = v.extra.is_empty();
    let spline = one && v.selected.as_ref().and_then(|(_, r)| v.doc.node(r)).is_some_and(|n| n.kind == "spline" || n.kind == "control_point");
    egui::ScrollArea::vertical().id_salt("organise").show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        if icon_button(ui, "select_several", "Select several", v.several, None).on_hover_text("Select several: a tap adds to the selection or takes out of it").clicked() {
            v.several = !v.several;
        }
        if spline && icon_button(ui, "spline_point", "Add point", false, None).on_hover_text("Add a point after this one, or at the spline's end").clicked() {
            v.restructure(rs, |d, r| d.add_point(r));
        }
        ui.add_enabled_ui(has, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                if !one {
                    ui.disable();
                }
                if icon_button(ui, "up", "Earlier", false, None).on_hover_text("Earlier: applied before its neighbour").clicked() {
                    v.restructure(rs, |d, r| d.reorder(r, false));
                }
                if icon_button(ui, "down", "Later", false, None).on_hover_text("Later: applied after its neighbour").clicked() {
                    v.restructure(rs, |d, r| d.reorder(r, true));
                }
                if icon_button(ui, "group", "Wrap in group", false, None).on_hover_text("Wrap in a group").clicked() {
                    v.restructure(rs, |d, r| d.group_node(r));
                }
                if icon_button(ui, "into_group", "Into group", false, None).on_hover_text("Move into the group beside it").clicked() {
                    v.restructure(rs, |d, r| d.indent(r));
                }
                if icon_button(ui, "out_of_group", "Out of group", false, None).on_hover_text("Move out of its group").clicked() {
                    v.restructure(rs, |d, r| d.outdent(r));
                }
                let to = icon_button(ui, "arrange", "Move to layer", false, None).on_hover_text("Move to another layer");
                egui::Popup::menu(&to).show(|ui| {
                    let from = v.selected.as_ref().map(|(_, r)| r.layer);
                    let layers: Vec<(String, bool)> = v.doc.file.layers.iter().enumerate().map(|(i, l)| (l.name.clone(), Some(i) != from && from.and_then(|f| v.doc.file.layers.get(f)).is_some_and(|f| f.assembly != l.assembly))).collect();
                    for (i, (name, ok)) in layers.iter().enumerate() {
                        if ui.add_enabled(*ok, egui::Button::new(name).min_size(egui::vec2(160.0, ROW))).clicked() {
                            v.restructure(rs, |d, r| d.move_to_layer(r, i));
                        }
                    }
                    if ui.add(egui::Button::new("New layer").min_size(egui::vec2(160.0, ROW))).clicked() {
                        let n = layers.len();
                        v.restructure(rs, |d, r| d.move_to_layer(r, n));
                    }
                });
            });
        });
    });
}

/// The long-pressed shape's menu: operation, mirrors, duplicate and delete. A press elsewhere closes it.
pub fn shape_menu(ctx: &egui::Context, v: &mut Viewport, rs: &egui_wgpu::RenderState) {
    let Some(at) = v.menu else { return };
    let Some((_, mut r)) = v.selected.clone() else {
        v.menu = None;
        return;
    };
    // A spline's point has its spline's operation and mirrors.
    if v.doc.is_point(&r) {
        r.path.pop();
    }
    let Some(node) = v.doc.node(&r) else { return };
    let mode = node.text("mode").unwrap_or("add").to_string();
    let mirrors = node.params.contains_key("mirror_x").then(|| ["mirror_x", "mirror_y", "mirror_z"].map(|k| (k, node.flag(k).unwrap_or(false))));
    let title = v.selected_name().unwrap_or_default();
    let width = 5.0 * FIELD + 4.0 * 4.0;
    let mut close = false;
    let shown = egui::Area::new(egui::Id::unique("shape menu")).order(egui::Order::Foreground).fixed_pos(at + egui::vec2(12.0, 12.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
            if let Some(id) = icon_choice(ui, width, &mode, &MODES, icons::mode_icon, Some(icons::mode_color))
                && id != mode
            {
                v.change_selected(rs, |n| n.set("mode", id));
            }
            if let Some(mirrors) = mirrors {
                ui.horizontal(|ui| {
                    ui.label("Mirror");
                    for (key, on) in mirrors {
                        if toggle(ui, on, &key[7..].to_uppercase(), FIELD) {
                            v.change_selected(rs, |n| {
                                if n.params.contains_key(key) {
                                    n.set(key, !on);
                                }
                            });
                        }
                    }
                });
            }
            ui.separator();
            let wide = |ui: &mut egui::Ui, icon, text| ui.add(egui::Button::image_and_text(icons::image(icon, 18.0, ui.visuals().text_color()), text).min_size(egui::vec2(width, ROW))).clicked();
            if wide(ui, "duplicate", "Duplicate") {
                v.duplicate_selected(rs);
                close = true;
            }
            if wide(ui, "delete", "Delete") {
                v.delete_selected(rs);
                close = true;
            }
        });
    });
    let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !shown.response.rect.contains(p)));
    if close || outside {
        v.menu = None;
    }
}

/// While the Place tool is on, floating at the top of the view: which shape it places, and a button to turn it off.
pub fn place_bar(ctx: &egui::Context, v: &mut Viewport) {
    let Some(brush) = v.place else { return };
    if !v.rect.is_finite() {
        return;
    }
    let at = v.rect.center_top() + egui::vec2(0.0, 8.0);
    let width = (v.rect.width() - 24.0).max(2.0 * ROW);
    egui::Area::new(egui::Id::unique("place bar")).order(egui::Order::Foreground).fixed_pos(at).pivot(egui::Align2::CENTER_TOP).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_max_width((7.0 * (ROW + ui.spacing().item_spacing.x) + 12.0).min(width));
            ui.label(if brush == "spline" { "Draw a spline with the pen" } else { "Tap a surface with the pen; drag for size" });
            ui.horizontal_wrapped(|ui| {
                for (id, name) in BRUSHES {
                    if icon_button(ui, icons::brush_icon(id), &format!("Place {}", name.to_lowercase()), brush == id, None).on_hover_text(name).clicked() {
                        v.place = Some(id);
                    }
                }
                if icon_button(ui, "shape_spline", "Draw spline", brush == "spline", None).on_hover_text("Draw a spline").clicked() {
                    v.place = Some("spline");
                }
                ui.separator();
                if icon_button(ui, "close", "Stop placing", false, None).on_hover_text("Stop placing").clicked() {
                    v.place = None;
                }
            });
        });
    });
}

fn node_fields(ui: &mut egui::Ui, t: &mut Track, node: &mut Node, picker: &mut Picker, several: bool) {
    let kind = node.kind.clone();
    let (is_shape, is_group) = (kind == "shape", kind == "group");
    if kind == "control_point" {
        ui.heading("Point");
        let moved = node.position != [0.0; 3];
        if vec3(ui, t, "Position", &mut node.position, 0.01, Some(moved)).1 {
            node.position = [0.0; 3];
        }
        // shortcut: half its X scale, ignoring the spline's own scale; pass that in if scaled desktop splines need the true radius.
        let mut radius = node.scale[0].abs() / 2.0;
        if row(ui, "Radius", None, |ui, w| t.add(ui.add_sized([w, FIELD], drag(&mut radius, 0.005, Some(0.001..=1000.0))))).0 {
            node.scale = [2.0 * radius; 3];
        }
        return;
    }
    ui.heading(match kind.as_str() {
        "shape" => "Shape",
        "group" => "Group",
        "spline" => "Spline",
        _ => "Unsupported node",
    });
    if !is_shape && !is_group && kind != "spline" {
        ui.weak(format!("A {kind} is kept in the file but not edited here."));
        return;
    }
    // Each keeps its own name.
    if !several {
        row(ui, "Name", None, |ui, w| t.add(ui.add_sized([w, FIELD], egui::TextEdit::singleline(&mut node.name).align(egui::Align2::LEFT_CENTER))));
    }
    if is_shape {
        let brush = node.text("brush").unwrap_or("sphere").to_string();
        if let (Some(id), _) = row(ui, "Form", None, |ui, w| icon_choice(ui, w, &brush, &BRUSHES, icons::brush_icon, None)) {
            node.set("brush", id);
        }
    }
    ui.separator();
    // Position, rotation (shown in degrees, stored in radians) and scale, each with a reset; only the edited
    // components are written.
    let moved = node.position != [0.0; 3];
    let (_, reset) = vec3(ui, t, "Position", &mut node.position, 0.01, Some(moved));
    if reset {
        node.position = [0.0; 3];
    }
    let mut degrees = node.rotation.map(f64::to_degrees);
    let (changed, reset) = vec3(ui, t, "Rotation", &mut degrees, 0.5, Some(node.rotation != [0.0; 3]));
    for k in (0..3).filter(|k| changed[*k]) {
        node.rotation[k] = degrees[k].to_radians();
    }
    if reset {
        node.rotation = [0.0; 3];
    }
    // The scale's magnitude: its signs are a flip, which editing and resetting keep.
    let signs = node.scale.map(|s| if s < 0.0 { -1.0 } else { 1.0 });
    let mut size = node.scale.map(f64::abs);
    let unit = size != [1.0; 3];
    let (changed, reset) = if is_group {
        let (changed, reset) = row(ui, "Scale", Some(unit), |ui, w| t.add(ui.add_sized([w, FIELD], drag(&mut size[0], 0.01, Some(0.001..=1000.0)))));
        size = [size[0]; 3];
        ([changed; 3], reset)
    } else {
        vec3(ui, t, "Scale", &mut size, 0.01, Some(unit))
    };
    for k in (0..3).filter(|k| changed[*k]) {
        node.scale[k] = size[k].abs().max(0.001) * signs[k];
    }
    if reset {
        node.scale = signs;
    }
    let mirrored = node.scale.iter().filter(|s| **s < 0.0).count() % 2 == 1;
    let (flip, _) = row(ui, "Flip", None, |ui, w| {
        let each = (w - 2.0 * ui.spacing().item_spacing.x) / 3.0;
        let mut flip = None;
        for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
            if ui.add(egui::Button::new(*name).min_size(egui::vec2(each, FIELD))).on_hover_text(format!("Flip along {name}: mirrors the shape about its position")).clicked() {
                flip = Some(axis);
            }
        }
        flip
    });
    if let Some(axis) = flip {
        crate::edit::flip_node(node, axis);
    }
    if mirrored {
        ui.weak("Mirrored: its Z scale is stored as negative. Flip again to undo it.");
    }
    if kind == "spline" {
        ui.separator();
        ui.label("Curve");
        let smooth = node.text("spline_behavior") == Some("smooth");
        let (pick, _) = row(ui, "Behaviour", None, |ui, w| {
            let each = (w - ui.spacing().item_spacing.x) / 2.0;
            let precise = toggle(ui, !smooth, "Precise", each);
            (precise, toggle(ui, smooth, "Smooth", each))
        });
        match pick {
            (true, _) if smooth => node.set("spline_behavior", "precise"),
            (_, true) if !smooth => node.set("spline_behavior", "smooth"),
            _ => {}
        }
        if !smooth {
            param_number(ui, t, node, "curvature", "Curvature", 1.0, 0.005, Some(0.0..=1.0));
        }
        // The thickest point's radius; changing it keeps the points' proportions.
        if let Some(points) = node.children.as_mut() {
            let was = points.iter().map(|p| p.scale[0].abs() / 2.0).fold(0.0, f64::max);
            let mut radius = was;
            if was > 0.0 && row(ui, "Radius", None, |ui, w| t.add(ui.add_sized([w, FIELD], drag(&mut radius, 0.005, Some(0.001..=1000.0))))).0 {
                for p in points {
                    p.scale = p.scale.map(|s| s * radius / was);
                }
            }
        }
    }
    if is_shape || kind == "spline" {
        color_rows(ui, t, node, picker);
    }
    ui.separator();
    let mode = node.text("mode").unwrap_or("add").to_string();
    if let (Some(id), _) = row(ui, "Operation", None, |ui, w| icon_choice(ui, w, &mode, &MODES, icons::mode_icon, Some(icons::mode_color))) {
        node.set("mode", id);
    }
    param_number(ui, t, node, "blend", "Blend", 0.02, 0.002, Some(0.0..=10.0));
    if matches!(mode.as_str(), "push" | "avoid" | "emboss" | "deboss" | "shell") {
        param_number(ui, t, node, "blend_strength", "Radius", 0.0, 0.002, Some(0.0..=10.0));
    }
    if node.params.contains_key("chamfer") || is_shape {
        let on = node.flag("chamfer").unwrap_or(false);
        if row(ui, "Edge", None, |ui, w| toggle(ui, on, "Chamfer", w)).0 {
            node.set("chamfer", !on);
        }
    }
    if is_shape {
        let brush = node.text("brush").unwrap_or("sphere").to_string();
        ui.separator();
        ui.label("Modifiers");
        param_number(ui, t, node, "round", "Round", 0.0, 0.005, Some(0.0..=1.0));
        if brush != "sphere" {
            param_number(ui, t, node, "bevel", "Bevel", 0.0, 0.005, Some(0.0..=1.0));
        }
        if brush == "cube" {
            param_number(ui, t, node, "thickness", "Thickness", 1.0, 0.005, Some(0.0..=1.0));
            param_number(ui, t, node, "cone", "Cone", 0.0, 0.005, Some(0.0..=1.0));
        }
        if brush == "polygon" {
            param_number(ui, t, node, "points", "Points", 6.0, 0.1, Some(3.0..=32.0));
            param_number(ui, t, node, "star", "Star", 0.0, 0.005, Some(0.0..=1.0));
        }
        ui.separator();
        ui.label("Repetition");
        let radial = node.text("repeat_mode") == Some("radial");
        let (pick, _) = row(ui, "Mode", None, |ui, w| {
            let each = (w - ui.spacing().item_spacing.x) / 2.0;
            let linear = toggle(ui, !radial, "Linear", each);
            (linear, toggle(ui, radial, "Radial", each))
        });
        match pick {
            (true, _) if radial => node.set("repeat_mode", "linear"),
            (_, true) if !radial => node.set("repeat_mode", "radial"),
            _ => {}
        }
        if node.text("repeat_mode") == Some("radial") {
            param_number(ui, t, node, "radial_repeats", "Count", 1.0, 0.1, Some(1.0..=128.0));
            param_number(ui, t, node, "radius", "Radius", 1.5, 0.01, None);
            let axis = node.text("repeat_axis").unwrap_or("x").to_string();
            let (picked, _) = row(ui, "Axis", None, |ui, w| {
                let each = (w - 2.0 * ui.spacing().item_spacing.x) / 3.0;
                ["x", "y", "z"].into_iter().filter(|a| toggle(ui, axis == *a, &a.to_uppercase(), each)).last()
            });
            if let Some(a) = picked {
                node.set("repeat_axis", a);
            }
        } else {
            let mut counts = node.numbers::<3>("linear_repeats").unwrap_or([1.0; 3]);
            if vec3(ui, t, "Count", &mut counts, 0.1, None).0.contains(&true) {
                node.set("linear_repeats", counts.map(|c| c.round().max(1.0)).to_vec());
            }
            let mut steps = node.numbers::<3>("steps").unwrap_or([1.5; 3]);
            if vec3(ui, t, "Steps", &mut steps, 0.01, None).0.contains(&true) {
                node.set("steps", steps.to_vec());
            }
        }
    }
    // Shapes and splines have mirrors; a group does not.
    if node.params.contains_key("mirror_x") {
        ui.separator();
        row(ui, "Symmetry", None, |ui, w| {
            for key in ["mirror_x", "mirror_y", "mirror_z"] {
                let on = node.flag(key).unwrap_or(false);
                if toggle(ui, on, &key[7..].to_uppercase(), (w - 2.0 * ui.spacing().item_spacing.x) / 3.0) {
                    node.set(key, !on);
                }
            }
        });
        if ["mirror_x", "mirror_y", "mirror_z"].iter().any(|k| node.flag(k).unwrap_or(false)) {
            param_number(ui, t, node, "mirror_blend", "Mirror blend", 0.0, 0.005, Some(0.0..=10.0));
        }
    }
}

/// Icon toggles for a choice (the desktop's `icon_choice`), as many to a line as `width` holds; returns the id picked.
/// Lines are counted out here: a wrapping layout in this nested `Ui` ran on and widened the panel.
fn icon_choice(ui: &mut egui::Ui, width: f32, current: &str, options: &[(&'static str, &str)], icon_of: fn(&str) -> &'static str, color_of: Option<fn(&str) -> egui::Color32>) -> Option<&'static str> {
    let mut picked = None;
    let gap = 4.0;
    let per_line = (((width + gap) / (FIELD + gap)) as usize).max(1);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
        ui.spacing_mut().button_padding = egui::Vec2::ZERO;
        for line in options.chunks(per_line) {
            ui.horizontal(|ui| {
                for (id, label) in line {
                    if sized_button(ui, FIELD, icon_of(id), label, current == *id, color_of.map(|f| f(id))).on_hover_text(*label).clicked() {
                        picked = Some(*id);
                    }
                }
            });
        }
    });
    picked
}

/// A file colour as egui shows it. File colours are display (sRGB) values, as the viewport's shader reads them, so they
/// are not converted.
fn display(c: [f32; 3]) -> egui::Color32 {
    let [r, g, b] = c.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
    egui::Color32::from_rgb(r, g, b)
}

/// The colour picker's state: whether it is open, and the colour it last showed with its hue, saturation and value (a
/// grey or black colour does not say what hue it came from).
#[derive(Default)]
struct Picker {
    open: bool,
    shown: ([f64; 3], [f32; 3]),
}

/// The colour: a swatch that opens a picker in the panel (big enough for a finger): saturation and value, hue, and the
/// red, green and blue numbers. (egui's own picker takes linear colours, and its copy button has no glyph.)
fn color_rows(ui: &mut egui::Ui, t: &mut Track, node: &mut Node, picker: &mut Picker) {
    use egui::ecolor::{hsv_from_rgb, rgb_from_hsv};
    let c = node.color.map(|x| x as f32);
    if row(ui, "Color", None, |ui, w| ui.add(egui::Button::new("").fill(display(c)).min_size(egui::vec2(w, FIELD))).clicked()).0 {
        picker.open = !picker.open;
    }
    if !picker.open {
        return;
    }
    if picker.shown.0 != node.color {
        picker.shown = (node.color, hsv_from_rgb(c).into());
    }
    let [mut h, mut s, mut v] = picker.shown.1;
    let width = ui.available_width();
    let square = gradient(ui, t, egui::vec2(width, width * 0.7), egui::vec2(s, 1.0 - v), |x, y| rgb_from_hsv((h, x, 1.0 - y)));
    if let Some(at) = square {
        (s, v) = (at.x, 1.0 - at.y);
    }
    let hue = gradient(ui, t, egui::vec2(width, FIELD), egui::vec2(h, 0.5), |x, _| rgb_from_hsv((x, 1.0, 1.0)));
    if let Some(at) = hue {
        h = at.x;
    }
    if square.is_some() || hue.is_some() {
        node.color = rgb_from_hsv((h, s, v)).map(f64::from);
        picker.shown = (node.color, [h, s, v]);
    }
    let mut bytes = node.color.map(|x| (x * 255.0).round());
    let (changed, _) = vec3(ui, t, "RGB", &mut bytes, 1.0, None);
    for k in (0..3).filter(|k| changed[*k]) {
        node.color[k] = bytes[k].round().clamp(0.0, 255.0) / 255.0;
    }
}

/// A rectangle painted by `color(x, y)` (both 0 to 1) with a ring at `mark`; returns where it is tapped or dragged.
fn gradient(ui: &mut egui::Ui, t: &mut Track, size: egui::Vec2, mark: egui::Vec2, color: impl Fn(f32, f32) -> [f32; 3]) -> Option<egui::Vec2> {
    const N: u32 = 24;
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let mut mesh = egui::Mesh::default();
    for j in 0..=N {
        for i in 0..=N {
            let (x, y) = (i as f32 / N as f32, j as f32 / N as f32);
            mesh.colored_vertex(rect.min + rect.size() * egui::vec2(x, y), display(color(x, y)));
            if i < N && j < N {
                let a = j * (N + 1) + i;
                mesh.add_triangle(a, a + 1, a + N + 1);
                mesh.add_triangle(a + 1, a + N + 2, a + N + 1);
            }
        }
    }
    ui.painter().add(mesh);
    let at = rect.min + rect.size() * mark;
    ui.painter().circle_stroke(at, 7.0, egui::Stroke::new(3.0, egui::Color32::BLACK));
    ui.painter().circle_stroke(at, 7.0, egui::Stroke::new(1.5, egui::Color32::WHITE));
    t.dragging |= r.dragged();
    r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked()).map(|p| ((p - rect.min) / rect.size()).clamp(egui::Vec2::ZERO, egui::Vec2::splat(1.0)))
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

    /// A collapsed group stays collapsed when a drag moves it up the list.
    #[test]
    fn a_collapsed_group_is_followed() {
        let group = format!(r#"{{"name":"g","hidden":false,"type":"group","position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1],"color":[1,1,1],"mode":"add","blend":0,"children":[{}]}}"#, sphere("b", [0.0; 3], false));
        let json = format!(
            r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{},{group}]}}],
            "layers":[{{"name":"L0","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#,
            sphere("a", [1.0, 0.0, 0.0], false)
        );
        let mut doc = crate::edit::Doc::new("t", SdfFile::from_json(&json).unwrap(), "t.sdf".into());
        let at = |i| NodeRef { layer: 0, path: vec![i] };
        let mut collapsed = vec![(at(1), doc.node(&at(1)).unwrap().clone())];
        doc.drop_node(&at(0), 0, None, Zone::After).unwrap();
        follow(&mut collapsed, &doc, &rows(&doc.file));
        assert_eq!(collapsed[0].0, at(0));
        doc.delete_node(&at(0)).unwrap();
        follow(&mut collapsed, &doc, &rows(&doc.file));
        assert!(collapsed.is_empty());
    }

    #[test]
    fn the_swatch_is_the_files_colour() {
        // #598ccc in the file is #598ccc on screen, not the lighter #a0c4e7 it is as a linear colour.
        assert_eq!(display([0.349, 0.549, 0.8]), egui::Color32::from_rgb(0x59, 0x8c, 0xcc));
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

#[cfg(test)]
mod group_colour_tests {
    use super::*;

    /// Top-level groups take the colours in turn (over again after six), their contents the same, sub-groups variations.
    #[test]
    fn groups_are_colour_coded() {
        let mut file = SdfFile::from_json(crate::viewport::EXAMPLES[1].1).unwrap();
        let assembly = file.layers[0].assembly;
        let shape = file.assemblies[assembly].shapes[0].clone();
        let group = |children: Vec<Node>| Node { kind: "group".into(), children: Some(children), ..shape.clone() };
        let mut top = vec![shape.clone(), group(vec![group(vec![shape.clone()]), group(vec![shape.clone()])])];
        top.extend((0..6).map(|_| group(vec![shape.clone()])));
        file.assemblies[assembly].shapes = top;
        file.layers.truncate(1);
        let rows = rows(&file);
        let at = |path: &[usize]| rows.iter().find(|r| r.node.as_ref().is_some_and(|n| n.path == path)).unwrap().group;
        assert_eq!((rows[0].group, at(&[0])), (None, None));
        assert_eq!(at(&[1]), Some(GROUPS[0]));
        let (a, b) = (at(&[1, 0]).unwrap(), at(&[1, 1]).unwrap());
        assert!(a != b && a != GROUPS[0] && b != GROUPS[0]);
        assert_eq!(at(&[1, 0, 0]), Some(a));
        for k in 0..6 {
            assert_eq!(at(&[2 + k, 0]), Some(GROUPS[(1 + k) % 6]));
        }
    }
}
