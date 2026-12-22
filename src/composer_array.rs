//! The Composer's array tool: handles in the view for a node's repeats. Linear: on each axis a plus to pull copies out of
//! (or push them back into) and a dot on the second copy for the spacing. Radial: a dot on the first copy for the radius
//! and a plus on the ring for the count. A strip at the top of the view switches between the two and picks the ring's axis.
//!
//! The file centres a linear array on the node. Here the first copy stays where it is, so the node moves as the array grows.

use super::*;
use std::f64::consts::{PI, TAU};

/// `Drag::axis` of the handles: `COUNT + axis`, `STEP + axis`, the ring's radius and its count.
pub(super) const ARRAY_HANDLE: usize = 200;
const COUNT: usize = ARRAY_HANDLE;
const STEP: usize = ARRAY_HANDLE + 3;
const RADIUS: usize = ARRAY_HANDLE + 6;
const RING_COUNT: usize = ARRAY_HANDLE + 7;

/// Pixels a count handle stands off from the copy (or the ring) it belongs to.
const STAND_OFF: f64 = 46.0;
const REACH: f32 = 11.0;
const MIN_STEP: f64 = 0.01;
const MAX_COUNT: f64 = 128.0;
/// The spacing and radius a new node has: replaced by one that suits its size when its first copy is made.
const UNSET: f64 = 1.5;
/// Copies in a ring when a node first becomes one.
const RING_START: f64 = 6.0;

struct Handle {
    id: usize,
    at: egui::Pos2,
    color: egui::Color32,
    /// What it sets, written beside it; empty for a plus on an axis without copies.
    label: String,
}

pub(super) struct ArrayHandles {
    handles: Vec<Handle>,
    lines: Vec<(Vec<egui::Pos2>, egui::Color32)>,
}

/// What the array of a node is, whichever kind it is set to.
#[derive(Clone, Copy)]
struct Array {
    radial: bool,
    counts: V3,
    steps: V3,
    ring_count: f64,
    radius: f64,
    axis: usize,
}

impl Array {
    fn of(node: &Node) -> Array {
        Array {
            radial: node.text("repeat_mode") == Some("radial"),
            counts: node.numbers::<3>("linear_repeats").unwrap_or([1.0; 3]).map(|c| c.max(1.0)),
            steps: node.numbers::<3>("steps").unwrap_or([UNSET; 3]).map(|s| s.abs().max(MIN_STEP)),
            ring_count: node.number("radial_repeats").unwrap_or(1.0).max(1.0),
            radius: node.number("radius").unwrap_or(UNSET),
            axis: match node.text("repeat_axis") {
                Some("y") => 1,
                Some("z") => 2,
                _ => 0,
            },
        }
    }

    /// The first copy of a linear array, from the node's middle.
    fn first(&self) -> V3 {
        [0, 1, 2].map(|k| -0.5 * (self.counts[k] - 1.0) * self.steps[k])
    }

    /// The direction from the ring's middle to the copy at `angle`, as `Repeat::placements` turns them.
    fn spoke(&self, angle: f64) -> V3 {
        let (s, c) = angle.sin_cos();
        match self.axis {
            0 => [0.0, s, c],
            1 => [s, 0.0, c],
            _ => [s, c, 0.0],
        }
    }
}

/// A length for a label: at most three decimals, no trailing zeros.
pub(super) fn short(v: f64) -> String {
    ((v * 1000.0).round() / 1000.0).to_string()
}

fn unit(axis: usize) -> V3 {
    let mut v = [0.0; 3];
    v[axis] = 1.0;
    v
}

pub(super) fn add(a: V3, b: V3, k: f64) -> V3 {
    [0, 1, 2].map(|i| a[i] + b[i] * k)
}

/// Whether a node can repeat: a shape or a group. A lathe is not repeated (see `Repeat`), but a group around it is.
fn repeats(node: &Node) -> bool {
    !node.hidden && (node.kind == "group" || (node.kind == "shape" && node.text("brush") != Some("lathe")))
}

/// The most copies along one axis (or in a ring) when there are `others` beside them: a group past its limit is not repeated.
fn most(node: &Node, others: f64) -> f64 {
    if node.kind != "group" {
        return MAX_COUNT;
    }
    let images = ["mirror_x", "mirror_y", "mirror_z"].iter().filter(|k| node.flag(k).unwrap_or(false)).count() as i32;
    (crate::sdf_model::GROUP_COPY_LIMIT as f64 / (others * 2f64.powi(images))).floor().clamp(1.0, MAX_COUNT)
}

/// Where a node's first copy is, in the frame of `array_frame`: its middle when it has no copies.
pub(super) fn first_copy(node: &Node) -> V3 {
    let array = Array::of(node);
    if !repeats(node) {
        [0.0; 3]
    } else if !array.radial {
        array.first()
    } else if array.ring_count < 2.0 {
        [0.0; 3]
    } else {
        array.spoke(0.0).map(|v| v * array.radius)
    }
}

/// `text` on a dark patch beside a handle.
pub(super) fn tag(painter: &egui::Painter, at: egui::Pos2, text: String) {
    let text = painter.layout_no_wrap(text, egui::FontId::proportional(13.0), egui::Color32::WHITE);
    let corner = at + egui::vec2(14.0, -text.size().y * 0.5);
    painter.rect_filled(egui::Rect::from_min_size(corner, text.size()).expand2(egui::vec2(4.0, 1.0)), 3.0, egui::Color32::from_black_alpha(170));
    painter.galley(corner, text, egui::Color32::WHITE);
}

/// From a node's repeats (their offsets) to its parent.
pub(super) fn array_frame(node: &Node) -> Xf {
    match node.kind.as_str() {
        "group" => group_frame(node),
        _ => Xf { t: node.position, r: crate::sdf_model::node_frame(node.rotation, node.scale), s: 1.0 },
    }
}

/// How far along the line from `from` in direction `along` (a unit vector) the point nearest the ray through `at` is.
pub(super) fn along_line(view: &Camera, at: egui::Pos2, size: egui::Vec2, from: V3, along: V3) -> Option<f64> {
    let (eye, ray) = view_ray(view, at, size);
    let w = add(from, eye, -1.0);
    let b = dot(along, ray);
    let across = 1.0 - b * b;
    let t = (across > 1e-4).then(|| (b * dot(ray, w) - dot(along, w)) / across)?;
    // Past the line's vanishing point the nearest point is behind the eye.
    (dot(ray, w) + b * t > 0.0).then_some(t)
}

/// `to`, or where the line to it from `from` leaves the part of the view that handles can use; `None` when `from` is outside too.
fn within(size: egui::Vec2, from: egui::Pos2, to: egui::Pos2) -> Option<egui::Pos2> {
    // Room for the strip at the top and the hints at the foot.
    let room = egui::Rect::from_min_max(egui::pos2(24.0, 60.0), egui::pos2(size.x - 24.0, size.y - 50.0));
    if room.contains(to) {
        return Some(to);
    }
    let part = |a: f32, b: f32, lo: f32, hi: f32| if b > hi { (hi - a) / (b - a) } else if b < lo { (lo - a) / (b - a) } else { 1.0 };
    room.contains(from).then(|| from + (to - from) * part(from.x, to.x, room.left(), room.right()).min(part(from.y, to.y, room.top(), room.bottom())))
}

fn view_ray(view: &Camera, at: egui::Pos2, size: egui::Vec2) -> (V3, V3) {
    view.ray([2.0 * at.x as f64 / size.x as f64 - 1.0, 1.0 - 2.0 * at.y as f64 / size.y as f64], size.x as f64 / size.y as f64)
}

impl Composer {
    /// The active node when it can repeat, and the frame of its array in the view's world.
    fn array_node(&self) -> Option<(&Node, Xf)> {
        let path = self.selection.as_ref()?;
        let node = node_at(self.shapes(), path).filter(|n| repeats(n))?;
        Some((node, compose(&self.parent_frame(path), &array_frame(node))))
    }

    /// The selected nodes that can repeat, the active one first.
    fn array_nodes(&self) -> Vec<(Vec<usize>, Node)> {
        self.selected_paths().into_iter().filter_map(|p| node_at(self.shapes(), &p).filter(|n| repeats(n)).cloned().map(|n| (p, n))).collect()
    }

    /// About how large a node is along its own axes, before its repeats.
    fn array_extent(&self, node: &Node) -> V3 {
        if node.kind != "group" {
            return node.scale.map(f64::abs);
        }
        let mut file = blank_file();
        let mut one = node.clone();
        (one.position, one.rotation, one.scale) = ([0.0; 3], [0.0; 3], [1.0; 3]);
        for key in ["mirror_x", "mirror_y", "mirror_z"] {
            one.set(key, Value::from(false));
        }
        one.set("linear_repeats", Value::from(vec![1.0; 3]));
        one.set("radial_repeats", Value::from(1.0));
        file.assemblies[0].shapes.push(one);
        layer_fields(&file).first().and_then(|f| f.world_bounds()).map_or([1.0; 3], |(lo, hi)| [0, 1, 2].map(|k| hi[k] - lo[k]))
    }

    pub(super) fn array_handles(&self, size: egui::Vec2) -> Option<ArrayHandles> {
        if self.tool != Tool::Array {
            return None;
        }
        let (node, frame) = self.array_node()?;
        let array = Array::of(node);
        let screen = |local: V3| self.camera.project(apply(&frame, local), [size.x, size.y]).map(|p| egui::pos2(p[0], p[1]));
        let pixel = |local: V3| self.camera.units_per_pixel(apply(&frame, local), size.y) / frame.s.max(1e-9);
        let mut out = ArrayHandles { handles: Vec::new(), lines: Vec::new() };
        if array.radial {
            let color = axis_color(array.axis);
            let ring = (0..=72).filter_map(|k| screen(array.spoke(k as f64 / 72.0 * TAU).map(|v| v * array.radius))).collect();
            out.lines.push((ring, color));
            let start = array.spoke(0.0).map(|v| v * array.radius);
            if let (Some(middle), Some(at)) = (screen([0.0; 3]), screen(start)) {
                out.lines.push((vec![middle, at], egui::Color32::WHITE));
                out.handles.push(Handle { id: RADIUS, at, color: egui::Color32::WHITE, label: short(array.radius) });
            }
            let one = array.ring_count < 2.0;
            let angle = TAU / if one { RING_START } else { array.ring_count };
            let outside = array.radius + STAND_OFF * 0.6 * pixel(start);
            if let (Some(on), Some(at)) = (screen(array.spoke(angle).map(|v| v * array.radius)), screen(array.spoke(angle).map(|v| v * outside))) {
                out.lines.push((vec![on, at], color));
                out.handles.push(Handle { id: RING_COUNT, at, color, label: if one { String::new() } else { format!("×{}", array.ring_count) } });
            }
            return Some(out);
        }
        let first = array.first();
        for axis in 0..3 {
            let last = add(first, unit(axis), (array.counts[axis] - 1.0) * array.steps[axis]);
            let units = pixel(last);
            // An axis that points at the eye has no room for handles.
            let (Some(from), Some(end), Some(ahead)) = (screen(first), screen(last), screen(add(last, unit(axis), STAND_OFF * units))) else { continue };
            let shown = (ahead - end).length() as f64 / STAND_OFF;
            if shown < 0.15 {
                continue;
            }
            // In a close view the end of a long array is outside: its handle stays at the edge, where it can still be dragged.
            let Some(at) = screen(add(last, unit(axis), STAND_OFF * units / shown.max(0.4))).and_then(|at| within(size, from, at)) else { continue };
            let color = axis_color(axis);
            out.lines.push((vec![from, at], color));
            let several = array.counts[axis] > 1.0;
            out.handles.push(Handle { id: COUNT + axis, at, color, label: if several { format!("×{}", array.counts[axis]) } else { String::new() } });
            if several && let Some(at) = screen(add(first, unit(axis), array.steps[axis])) {
                out.handles.push(Handle { id: STEP + axis, at, color, label: short(array.steps[axis]) });
            }
        }
        Some(out)
    }

    /// The handle under the pointer (`pointer` is relative to the view).
    pub(super) fn hit_array(handles: &Option<ArrayHandles>, pointer: egui::Vec2) -> Option<usize> {
        let far = |h: &Handle| (h.at.to_vec2() - pointer).length();
        handles.as_ref()?.handles.iter().filter(|h| far(h) < REACH).min_by(|a, b| far(a).total_cmp(&far(b))).map(|h| h.id)
    }

    pub(super) fn draw_array(painter: &egui::Painter, rect: egui::Rect, array: &ArrayHandles, lit: Option<usize>) {
        let offset = rect.min.to_vec2();
        for (line, color) in &array.lines {
            painter.add(egui::Shape::line(line.iter().map(|p| *p + offset).collect(), egui::Stroke::new(2.0, *color)));
        }
        let edge = egui::Stroke::new(1.0, egui::Color32::from_gray(20));
        for h in &array.handles {
            let (at, hot) = (h.at + offset, lit == Some(h.id));
            let fill = if hot { egui::Color32::WHITE } else { h.color };
            let counts = h.id < STEP || h.id == RING_COUNT;
            painter.circle(at, if counts { 9.0 } else { 6.0 } + if hot { 1.5 } else { 0.0 }, fill, edge);
            if counts {
                let plus = egui::Stroke::new(2.0, egui::Color32::from_gray(20));
                painter.line_segment([at - egui::vec2(4.5, 0.0), at + egui::vec2(4.5, 0.0)], plus);
                painter.line_segment([at - egui::vec2(0.0, 4.5), at + egui::vec2(0.0, 4.5)], plus);
            }
            if !h.label.is_empty() {
                tag(painter, at, h.label.clone());
            }
        }
    }

    /// Starts dragging handle `id`; every selected node that can repeat follows.
    pub(super) fn grab_array(&mut self, id: usize, start: egui::Pos2) {
        let Some((_, frame)) = self.array_node() else { return };
        self.array_start = self.array_nodes();
        self.drag = Some(Drag {
            axis: id,
            tool: Tool::Array,
            start_pointer: start,
            start_position: [0.0; 3],
            start_rotation: IDENTITY,
            start_scale: [1.0; 3],
            geometry: GizmoGeometry { origin: frame.t, axes: IDENTITY, length: 1.0, parent: frame },
            view: self.camera,
            others: Vec::new(),
            modal: false,
        });
    }

    pub(super) fn apply_array_drag(&mut self, drag: &Drag, pointer: egui::Pos2, size: egui::Vec2) {
        let Some((_, node)) = self.array_start.first() else { return };
        let (frame, array) = (drag.geometry.parent, Array::of(node));
        let pulled = |from: V3, local: V3| -> Option<f64> {
            let (from, along) = (apply(&frame, from), rotate(&frame.r, local));
            Some((along_line(&drag.view, pointer, size, from, along)? - along_line(&drag.view, drag.start_pointer, size, from, along)?) / frame.s.max(1e-9))
        };
        let snapper = self.snapper();
        match drag.axis {
            RADIUS => {
                let Some(d) = pulled([0.0; 3], array.spoke(0.0)) else { return };
                self.set_ring(array.ring_count, snapper.to(array.radius + d, Snap::Length).max(0.0));
            }
            RING_COUNT => {
                // Where the pointer meets the ring's plane: the second copy goes there, so the angle gives the count.
                let (eye, ray) = view_ray(&drag.view, pointer, size);
                let normal = rotate(&frame.r, unit(array.axis));
                let facing = dot(ray, normal);
                if facing.abs() < 0.02 {
                    return;
                }
                let hit = add(eye, ray, dot(add(frame.t, eye, -1.0), normal) / facing);
                let local = into_frame(&frame.r, add(hit, frame.t, -1.0));
                let angle = dot(local, array.spoke(PI / 2.0)).atan2(dot(local, array.spoke(0.0))).abs();
                self.set_ring((TAU / angle.max(1e-3)).round().max(2.0), array.radius);
            }
            id if id >= STEP => {
                let axis = id - STEP;
                let Some(d) = pulled(array.first(), unit(axis)) else { return };
                self.set_line(axis, array.counts[axis] - 1.0, snapper.to(array.steps[axis] + d, Snap::Length).max(MIN_STEP));
            }
            id => {
                let axis = id - COUNT;
                let Some(d) = pulled(array.first(), unit(axis)) else { return };
                let step = self.first_step(axis);
                self.set_line(axis, (array.counts[axis] - 1.0 + d / step).round(), step);
            }
        }
    }

    /// The spacing an axis starts with: its own, or when it has no copies yet and none was set, one that suits the node's size.
    fn first_step(&self, axis: usize) -> f64 {
        let Some((_, node)) = self.array_start.first() else { return UNSET };
        let array = Array::of(node);
        if array.counts[axis] > 1.0 || array.steps[axis] != UNSET { array.steps[axis] } else { (UNSET * self.array_extent(node)[axis]).max(MIN_STEP) }
    }

    /// A click on a count handle: one copy more, or one less with `fewer`.
    pub(super) fn click_array(&mut self, id: usize, fewer: bool) {
        self.array_start = self.array_nodes();
        let Some((_, node)) = self.array_start.first() else { return };
        let array = Array::of(node);
        let by = if fewer { -1.0 } else { 1.0 };
        if id == RING_COUNT {
            let count = if array.ring_count < 2.0 && !fewer { RING_START } else { array.ring_count + by };
            self.set_ring(count.max(1.0), array.radius);
        } else if (COUNT..STEP).contains(&id) {
            let axis = id - COUNT;
            self.set_line(axis, (array.counts[axis] - 1.0 + by).max(0.0), self.first_step(axis));
        }
    }

    /// Changes the nodes the edit began with (`array_start`), as they were then.
    fn edit_array(&mut self, change: impl Fn(&mut Node)) {
        for (path, start) in self.array_start.clone() {
            let mut node = start;
            if node.kind == "group" {
                // One from an older file has no repeat settings yet.
                insert_group_copy_defaults(&mut node.params);
            }
            change(&mut node);
            if let Some(slot) = self.shapes_mut().and_then(|shapes| node_at_mut(shapes, &path)) {
                *slot = node;
            }
        }
        self.touch();
    }

    /// `beyond` copies after the first along `axis`, before it when negative, `step` apart. The first copy stays in place.
    fn set_line(&mut self, axis: usize, beyond: f64, step: f64) {
        self.edit_array(|node| {
            let array = Array::of(node);
            let others: f64 = (0..3).filter(|k| *k != axis).map(|k| array.counts[k]).product();
            let limit = most(node, others) - 1.0;
            let beyond = beyond.clamp(-limit, limit);
            let (mut counts, mut steps) = (array.counts, array.steps);
            (counts[axis], steps[axis]) = (beyond.abs() + 1.0, step);
            let middle = unit(axis).map(|u| u * (array.first()[axis] + 0.5 * beyond * step));
            node.position = apply(&array_frame(node), middle);
            node.set("repeat_mode", Value::from("linear"));
            node.set("linear_repeats", Value::from(counts.to_vec()));
            node.set("steps", Value::from(steps.to_vec()));
        });
    }

    fn set_ring(&mut self, count: f64, radius: f64) {
        self.edit_array(|node| {
            node.set("repeat_mode", Value::from("radial"));
            node.set("radial_repeats", Value::from(count.min(most(node, 1.0))));
            node.set("radius", Value::from(radius));
        });
    }

    fn edit_ring_axis(&mut self, axis: &str) {
        self.array_start = self.array_nodes();
        self.edit_array(|node| node.set("repeat_axis", Value::from(axis)));
    }

    /// Switches the selected nodes between linear and radial. Each kind keeps its own settings; a first ring gets copies and
    /// a radius to suit, so there is something to see.
    pub(super) fn set_array_radial(&mut self, radial: bool) {
        self.array_start = self.array_nodes();
        let Some((_, node)) = self.array_start.first() else { return };
        let array = Array::of(node);
        if array.radial == radial {
            return;
        }
        if radial && array.ring_count < 2.0 {
            let radius = if array.radius == UNSET { UNSET * self.array_extent(node).into_iter().fold(MIN_STEP, f64::max) } else { array.radius };
            self.set_ring(RING_START, radius);
            // Lying flat, not standing on edge as the file's default has it.
            self.edit_ring_axis("y");
        } else {
            self.edit_array(|node| node.set("repeat_mode", Value::from(if radial { "radial" } else { "linear" })));
        }
    }

    /// The array key: picks the tool, and with it picked already, switches between linear and radial.
    pub(super) fn array_key(&mut self) {
        if self.tool != Tool::Array {
            self.tool = Tool::Array;
        } else if let Some((node, _)) = self.array_node() {
            let radial = Array::of(node).radial;
            self.set_array_radial(!radial);
        }
    }

    /// The strip at the top of the view: linear or radial, and the ring's axis.
    pub(super) fn array_strip(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        let array = self.array_node().map(|(node, _)| Array::of(node));
        let area = egui::Area::new(egui::Id::unique("composer array strip")).order(egui::Order::Middle).pivot(egui::Align2::CENTER_TOP).fixed_pos(rect.center_top() + egui::vec2(0.0, 11.0));
        area.show(ui.ctx(), |ui| {
            egui::Frame::NONE.fill(egui::Color32::from_black_alpha(170)).corner_radius(5.0).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                let Some(array) = array else {
                    let lathe = self.selection.as_ref().and_then(|p| node_at(self.shapes(), p)).is_some_and(|n| n.text("brush") == Some("lathe"));
                    ui.colored_label(egui::Color32::from_gray(200), if lathe { "Group a lathe to repeat it" } else { "Array: select a shape or a group" });
                    return;
                };
                ui.horizontal(|ui| {
                    for (radial, name) in [(false, "Linear"), (true, "Radial")] {
                        if ui.selectable_label(array.radial == radial, name).on_hover_text(format!("{name} array ({} switches)", crate::keymap::text(Key::ToolArray))).clicked() {
                            self.set_array_radial(radial);
                        }
                    }
                    if array.radial {
                        ui.separator();
                        ui.colored_label(egui::Color32::from_gray(200), "Around");
                        for (axis, name) in ["x", "y", "z"].into_iter().enumerate() {
                            let text = egui::RichText::new(name.to_uppercase()).color(axis_color(axis)).strong();
                            let response = ui.selectable_label(array.axis == axis, text);
                            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Around {}", name.to_uppercase())));
                            if response.clicked() {
                                self.edit_ring_axis(name);
                            }
                        }
                    }
                });
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn harness(node: Node) -> Harness<'static, Composer> {
        let mut c = Composer::default();
        c.add_node(node);
        c.tool = Tool::Array;
        let mut h = Harness::builder().with_size(egui::Vec2::new(1200.0, 800.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, composer: &mut Composer| {
                let mut pv = crate::Preview::default();
                composer.toolbar(ui, &mut pv);
                composer.show(ui, wgpu::TextureFormat::Rgba8Unorm, &mut pv);
            },
            c,
        );
        h.run();
        h.run();
        h
    }

    fn handle(h: &Harness<Composer>, id: usize) -> egui::Pos2 {
        let c = h.state();
        let handles = c.array_handles(c.last_view.size()).expect("handles");
        handles.handles.iter().find(|x| x.id == id).unwrap_or_else(|| panic!("no handle {id}")).at + c.last_view.min.to_vec2()
    }

    fn button(h: &mut Harness<Composer>, pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) {
        h.event_modifiers(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers }, modifiers);
        h.run();
    }

    fn drag(h: &mut Harness<Composer>, from: egui::Pos2, to: egui::Pos2) {
        h.hover_at(from);
        h.run();
        button(h, from, true, Default::default());
        for k in 1..=12 {
            h.hover_at(from + (to - from) * k as f32 / 12.0);
            h.run();
        }
        button(h, to, false, Default::default());
    }

    /// Where a point of the array's frame is on screen.
    fn seen(h: &Harness<Composer>, local: V3) -> egui::Pos2 {
        let c = h.state();
        let p = c.camera.project(apply(&c.array_node().unwrap().1, local), [c.last_view.width(), c.last_view.height()]).unwrap();
        c.last_view.min + egui::vec2(p[0], p[1])
    }

    fn array(h: &Harness<Composer>) -> Array {
        Array::of(&h.state().shapes()[0])
    }

    fn world(h: &Harness<Composer>, local: V3) -> V3 {
        apply(&h.state().array_node().unwrap().1, local)
    }

    fn near(a: V3, b: V3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6)
    }

    fn turned(mut node: Node) -> Node {
        node.position = [0.3, -0.2, 0.1];
        node.rotation = [0.2, 0.5, -0.3];
        node
    }

    fn group_of_a_cube() -> Node {
        let mut group = turned(new_group());
        group.scale = [0.5; 3];
        group.children = Some(vec![new_shape("cube")]);
        group
    }

    #[test]
    fn pulling_a_plus_adds_copies_and_the_first_one_stays() {
        for node in [turned(new_shape("cube")), group_of_a_cube()] {
            let mut h = harness(node);
            for axis in 0..3 {
                h.state_mut().frame_pending = true;
                h.run();
                let step = if array(&h).steps[axis] == UNSET { UNSET * h.state().array_extent(&h.state().shapes()[0])[axis] } else { array(&h).steps[axis] };
                let before = world(&h, array(&h).first());
                let grab = handle(&h, COUNT + axis);
                let to = grab + (seen(&h, add(array(&h).first(), unit(axis), 2.0 * step)) - seen(&h, array(&h).first()));
                drag(&mut h, grab, to);
                let after = array(&h);
                assert!((2.0..=5.0).contains(&after.counts[axis]), "axis {axis}: {:?}", after.counts);
                assert!((after.steps[axis] - step).abs() < 1e-9);
                assert!(near(before, world(&h, after.first())), "the first copy stays");
                // Every copy the handles assume is where the shape is.
                let field = layer_fields(&h.state().file).remove(0);
                let last = add(after.first(), unit(axis), (after.counts[axis] - 1.0) * after.steps[axis]);
                assert!(field.distance(world(&h, last)).unwrap() < 0.0, "a copy at the end");
                assert!(field.distance(world(&h, add(last, unit(axis), after.steps[axis]))).unwrap() > 0.0, "and none after it");
            }
        }
    }

    #[test]
    fn the_dot_sets_the_spacing_and_clicks_add_and_remove_copies() {
        let mut h = harness(new_shape("cube"));
        for _ in 0..2 {
            let at = handle(&h, COUNT);
            h.hover_at(at);
            h.run();
            assert!(h.state().last_view.contains(at), "the plus stays in the view");
            button(&mut h, at, true, Default::default());
            button(&mut h, at, false, Default::default());
        }
        h.state_mut().frame_pending = true;
        h.run();
        assert_eq!(array(&h).counts, [3.0, 1.0, 1.0]);
        assert_eq!(h.state().selected_paths(), [vec![0]], "a click on a handle selects nothing else");
        let first = world(&h, array(&h).first());
        let grab = handle(&h, STEP);
        let to = seen(&h, add(array(&h).first(), unit(0), 2.0));
        drag(&mut h, grab, to);
        assert!((array(&h).steps[0] - 2.0).abs() < 0.05, "{:?}", array(&h).steps);
        assert!(near(first, world(&h, array(&h).first())));
        let at = handle(&h, COUNT);
        h.hover_at(at);
        h.run();
        button(&mut h, at, true, egui::Modifiers::COMMAND);
        button(&mut h, at, false, egui::Modifiers::COMMAND);
        assert_eq!(array(&h).counts[0], 2.0);
        // One undo per gesture.
        h.state_mut().undo();
        assert_eq!(array(&h).counts[0], 3.0);
        h.state_mut().undo();
        assert_eq!(array(&h).steps[0], 1.5);
    }

    #[test]
    fn pulling_past_the_first_copy_goes_the_other_way() {
        let mut h = harness(new_shape("cube"));
        let grab = handle(&h, COUNT);
        let to = grab + (seen(&h, [-3.0, 0.0, 0.0]) - seen(&h, [0.0; 3]));
        drag(&mut h, grab, to);
        assert!(array(&h).counts[0] >= 2.0);
        let c = h.state();
        assert!(c.shapes()[0].position[0] < -0.5, "the array grew to the left");
        let field = layer_fields(&c.file).remove(0);
        assert!(field.distance([0.0; 3]).unwrap() < 0.0, "a copy where the shape was");
    }

    #[test]
    fn the_key_makes_a_ring_whose_radius_and_count_are_dragged() {
        for node in [turned(new_shape("cube")), group_of_a_cube()] {
            for (axis, name) in ["Around X", "Around Y", "Around Z"].into_iter().enumerate() {
                let mut h = harness(node.clone());
                h.key_press(egui::Key::T);
                h.run();
                assert!(array(&h).radial);
                assert_eq!((array(&h).ring_count, array(&h).axis), (RING_START, 1));
                h.get_by_label(name).click();
                h.run();
                h.state_mut().frame_pending = true;
                h.run();
                assert_eq!(array(&h).axis, axis);
                let radius = array(&h).radius;
                let on_ring = |h: &Harness<Composer>, angle: f64, r: f64| array(h).spoke(angle).map(|v| v * r);
                let (grab, to) = (handle(&h, RADIUS), seen(&h, on_ring(&h, 0.0, radius * 1.2)));
                drag(&mut h, grab, to);
                assert!((array(&h).radius / radius - 1.2).abs() < 0.03, "{} from {radius}", array(&h).radius);
                let (grab, to) = (handle(&h, RING_COUNT), seen(&h, on_ring(&h, TAU / 10.0, radius)));
                drag(&mut h, grab, to);
                assert_eq!(array(&h).ring_count, 10.0, "{name}");
                let field = layer_fields(&h.state().file).remove(0);
                for k in [0.0, 1.0, 7.0] {
                    assert!(field.distance(world(&h, on_ring(&h, k * TAU / 10.0, array(&h).radius))).unwrap() < 0.0, "{name}: copy {k}");
                }
                // Back to linear: a single copy, as it was before.
                h.key_press(egui::Key::T);
                h.run();
                assert!(!array(&h).radial && array(&h).counts == [1.0; 3]);
            }
        }
    }

    #[test]
    fn a_group_stays_within_its_copy_limit_and_a_lathe_has_no_handles() {
        let mut group = group_of_a_cube();
        group.set("linear_repeats", Value::from(vec![1.0, 100.0, 20.0]));
        assert_eq!(most(&group, 2000.0), 2.0);
        group.set("mirror_x", Value::from(true));
        assert_eq!(most(&group, 2000.0), 1.0);
        let h = harness(new_shape("lathe"));
        assert!(h.state().array_handles(h.state().last_view.size()).is_none());
        h.get_by_label("Group a lathe to repeat it");
    }
}
