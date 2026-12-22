//! The scale tool's bounding box: a point on each corner and in the middle of each face of the selected shape's or
//! group's box. A face's point resizes along its axis, a corner's in proportion; the opposite side stays where it is.

use super::array::{add, along_line, array_frame, first_copy, short, tag};
use super::*;

/// `Drag::axis` of the points: `BOX_HANDLE` + the point's number (see `point`).
pub(super) const BOX_HANDLE: usize = 300;
const REACH: f32 = 10.0;

/// The size box's `(lo, hi)`, in the node's own frame.
type Corners = (V3, V3);

/// Which side of each axis point `code` is on: 0 the low one, 1 the middle, 2 the high one. `26 - code` is opposite.
fn sides(code: usize) -> [usize; 3] {
    [code % 3, code / 3 % 3, code / 9]
}

fn point((lo, hi): &Corners, code: usize) -> V3 {
    let s = sides(code);
    [0, 1, 2].map(|k| lo[k] + (hi[k] - lo[k]) * 0.5 * s[k] as f64)
}

/// The axis of a face's point; `None` for a corner's.
fn face(code: usize) -> Option<usize> {
    let s = sides(code);
    (s.iter().filter(|s| **s != 1).count() == 1).then(|| s.iter().position(|s| *s != 1).unwrap())
}

fn is_handle(code: usize) -> bool {
    face(code).is_some() || sides(code).iter().all(|s| *s != 1)
}

fn length(v: V3) -> f64 {
    dot(v, v).sqrt()
}

impl Composer {
    /// The box of the node at `path` (its first copy's, when it repeats), in the frame `array_frame` gives.
    fn corners(&self, path: &[usize], node: &Node) -> Option<Corners> {
        let (lo, hi) = if node.kind == "group" {
            // Read from all it holds, so kept until something changes; resizing the group does not change what it holds.
            let mut kept = self.group_box.borrow_mut();
            let resizing = self.drag.as_ref().is_some_and(|d| d.axis >= BOX_HANDLE);
            if !kept.as_ref().is_some_and(|(version, layer, at, _)| at == path && *layer == self.layer && (*version == self.version || resizing)) {
                *kept = Some((self.version, self.layer, path.to_vec(), crate::sdf_model::size_box(node)));
            }
            kept.as_ref()?.3?
        } else {
            crate::sdf_model::size_box(node)?
        };
        let first = first_copy(node);
        Some((add(lo, first, 1.0), add(hi, first, 1.0)))
    }

    /// The bounding box shown: its frame in the view's world, and its corners in it.
    pub(super) fn bounding_box(&self) -> Option<(Xf, Corners)> {
        if self.tool != Tool::Scale || !self.bounding {
            return None;
        }
        let path = self.selection.as_ref()?;
        let node = node_at(self.shapes(), path).filter(|n| !n.hidden)?;
        Some((compose(&self.parent_frame(path), &array_frame(node)), self.corners(path, node)?))
    }

    fn box_points(&self, (frame, corners): &(Xf, Corners), size: egui::Vec2) -> Vec<(usize, egui::Pos2)> {
        let eye = self.camera.eye();
        let mut out = Vec::new();
        for code in (0..27).filter(|c| is_handle(*c)) {
            let at = point(corners, code);
            let world = apply(frame, at);
            // A point that would be pulled straight at the eye cannot be dragged.
            let pull = rotate(&frame.r, add(at, point(corners, 26 - code), -1.0));
            let ray = add(world, eye, -1.0);
            if dot(pull, ray).abs() > 0.97 * length(pull) * length(ray) {
                continue;
            }
            if let Some(p) = self.camera.project(world, [size.x, size.y]) {
                out.push((BOX_HANDLE + code, egui::pos2(p[0], p[1])));
            }
        }
        out
    }

    /// The point under the pointer (`pointer` is relative to the view).
    pub(super) fn hit_box(&self, shown: &(Xf, Corners), pointer: egui::Pos2, size: egui::Vec2) -> Option<usize> {
        let far = |p: &egui::Pos2| p.distance(pointer);
        self.box_points(shown, size).into_iter().filter(|(_, p)| far(p) < REACH).min_by(|a, b| far(&a.1).total_cmp(&far(&b.1))).map(|(id, _)| id)
    }

    pub(super) fn draw_box(&self, painter: &egui::Painter, rect: egui::Rect, shown: &(Xf, Corners), lit: Option<usize>) {
        let (frame, corners) = shown;
        let size = rect.size();
        let screen = |code: usize| self.camera.project(apply(frame, point(corners, code)), [size.x, size.y]).map(|p| rect.min + egui::vec2(p[0], p[1]));
        for code in (0..27).filter(|c| sides(*c).iter().all(|s| *s != 1)) {
            for (axis, stride) in [1, 3, 9].into_iter().enumerate() {
                if sides(code)[axis] == 0
                    && let (Some(a), Some(b)) = (screen(code), screen(code + 2 * stride))
                {
                    painter.line_segment([a, b], egui::Stroke::new(1.5, egui::Color32::from_white_alpha(170)));
                }
            }
        }
        let edge = egui::Stroke::new(1.0, egui::Color32::from_gray(20));
        for (id, at) in self.box_points(shown, size) {
            let (at, hot, axis) = (at + rect.min.to_vec2(), lit == Some(id), face(id - BOX_HANDLE));
            let grow = if hot { 1.5 } else { 0.0 };
            match axis {
                Some(axis) => _ = painter.circle(at, 5.5 + grow, if hot { egui::Color32::WHITE } else { axis_color(axis) }, edge),
                None => _ = painter.rect(egui::Rect::from_center_size(at, egui::Vec2::splat(9.0 + 2.0 * grow)), 1.5, if hot { egui::Color32::WHITE } else { egui::Color32::from_gray(215) }, edge, egui::StrokeKind::Middle),
            }
            if hot {
                let across = add(corners.1, corners.0, -1.0).map(|v| short(v * frame.s));
                tag(painter, at, axis.map_or_else(|| across.join(" × "), |axis| across[axis].clone()));
            }
        }
    }

    /// Resizes the dragged node from its size at the start of the drag, the point opposite `code` staying in place.
    pub(super) fn apply_box_drag(&mut self, drag: &Drag, code: usize, pointer: egui::Pos2, size: egui::Vec2) {
        let Some(path) = self.selection.clone() else { return };
        let Some(now) = node_at(self.shapes(), &path) else { return };
        let mut start = now.clone();
        (start.position, start.scale) = (drag.start_position, drag.start_scale);
        let Some(corners) = self.corners(&path, &start) else { return };
        let frame = compose(&drag.geometry.parent, &array_frame(&start));
        let fixed = point(&corners, 26 - code);
        let across = add(point(&corners, code), fixed, -1.0);
        let span = length(across);
        if span < 1e-9 {
            return;
        }
        let (from, along) = (apply(&frame, fixed), rotate(&frame.r, across.map(|v| v / span)));
        let (Some(a), Some(b)) = (along_line(&drag.view, drag.start_pointer, size, from, along), along_line(&drag.view, pointer, size, from, along)) else { return };
        // A polygon and a lathe are round about Y: their width is one size.
        let round = matches!(start.text("brush"), Some("polygon" | "lathe"));
        let axes: &[usize] = match face(code) {
            Some(axis) if start.kind != "group" => match axis {
                1 => &[1],
                _ if round => &[0, 2],
                0 => &[0],
                _ => &[2],
            },
            _ => &[0, 1, 2],
        };
        let largest = axes.iter().map(|k| start.scale[*k].abs()).fold(1e-9, f64::max);
        let factor = self.snapper().to(largest * (1.0 + (b - a) / (frame.s.abs().max(1e-9) * span)), Snap::Length).max(0.001) / largest;
        let mut node = start.clone();
        for &k in axes {
            node.scale[k] *= factor;
        }
        let Some(resized) = self.corners(&path, &node) else { return };
        let moved = add(apply(&array_frame(&start), fixed), apply(&array_frame(&node), point(&resized, 26 - code)), -1.0);
        node.position = add(node.position, moved, 1.0);
        if let Some(slot) = self.shapes_mut().and_then(|shapes| node_at_mut(shapes, &path)) {
            *slot = node;
        }
        self.touch();
    }

    /// Picks a tool; the scale tool picked again switches between its handles and the bounding box.
    pub(super) fn pick_tool(&mut self, tool: Tool) {
        self.bounding = tool == Tool::Scale && self.tool == Tool::Scale && !self.bounding;
        self.tool = tool;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;

    fn harness(nodes: Vec<Node>) -> Harness<'static, Composer> {
        let mut c = Composer::default();
        for node in nodes {
            c.add_node(node);
        }
        let mut h = Harness::builder().with_size(egui::Vec2::new(1200.0, 800.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, composer: &mut Composer| {
                let mut pv = crate::Preview::default();
                composer.toolbar(ui, &mut pv);
                composer.show(ui, wgpu::TextureFormat::Rgba8Unorm, &mut pv);
            },
            c,
        );
        h.state_mut().frame_pending = true;
        h.run();
        for _ in 0..2 {
            h.key_press(egui::Key::R);
            h.run();
        }
        assert!(h.state().bounding_box().is_some(), "R twice shows the box");
        h
    }

    fn button(h: &mut Harness<Composer>, pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers });
        h.run();
    }

    /// Drags point `code` until its side is `factor` times as far from the opposite one.
    fn pull(h: &mut Harness<Composer>, code: usize, factor: f64, modifiers: egui::Modifiers) {
        let c = h.state();
        let shown = c.bounding_box().unwrap();
        let (fixed, at) = (point(&shown.1, 26 - code), point(&shown.1, code));
        let on = |p: V3| {
            let q = c.camera.project(apply(&shown.0, p), [c.last_view.width(), c.last_view.height()]).unwrap();
            c.last_view.min + egui::vec2(q[0], q[1])
        };
        let (from, to) = (on(at), on(add(fixed, add(at, fixed, -1.0), factor)));
        h.hover_at(from);
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.run();
        button(h, from, true, modifiers);
        for k in 1..=12 {
            h.hover_at(from + (to - from) * k as f32 / 12.0);
            h.run();
        }
        button(h, to, false, modifiers);
        h.event(egui::Event::ModifiersChanged(Default::default()));
        h.run();
    }

    fn world(h: &Harness<Composer>, code: usize) -> V3 {
        let (frame, corners) = h.state().bounding_box().unwrap();
        apply(&frame, point(&corners, code))
    }

    fn near(a: V3, b: V3, off: f64) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < off)
    }

    fn turned(mut node: Node) -> Node {
        (node.position, node.rotation, node.scale) = ([0.3, -0.2, 0.1], [0.2, 0.5, -0.3], [1.0, 1.4, 0.7]);
        node
    }

    /// A tilted group, scaled, whose contents are off its middle.
    fn group() -> Node {
        let mut group = turned(new_group());
        group.scale = [0.5; 3];
        let mut post = new_shape("cylinder");
        (post.position, post.scale) = ([1.0, 2.0, 0.0], [0.5, 4.0, 0.5]);
        group.children = Some(vec![new_shape("cube"), post]);
        group
    }

    #[test]
    fn a_dragged_point_resizes_and_the_opposite_one_stays() {
        let mut flipped = turned(new_shape("lathe"));
        flipped.scale[1] = -1.4;
        let mut repeated = turned(new_shape("cube"));
        repeated.set("linear_repeats", Value::from(vec![3, 1, 2]));
        let mut ring = group();
        ring.set("repeat_mode", Value::from("radial"));
        ring.set("radial_repeats", Value::from(5));
        let nodes = [turned(new_shape("cube")), turned(new_shape("polygon")), flipped, repeated, group(), ring];
        for node in nodes {
            for code in (0..27).filter(|c| is_handle(*c)) {
                let mut h = harness(vec![node.clone()]);
                let c = h.state();
                if !c.box_points(&c.bounding_box().unwrap(), c.last_view.size()).iter().any(|(id, _)| *id == BOX_HANDLE + code) {
                    continue; // it points at the eye
                }
                let what = format!("{} {:?}, point {code}", node.kind, node.text("brush"));
                let fixed = world(&h, 26 - code);
                let target = add(fixed, add(world(&h, code), fixed, -1.0), 1.3);
                pull(&mut h, code, 1.3, Default::default());
                assert!(near(world(&h, 26 - code), fixed, 1e-6), "{what}: the opposite point moved");
                assert!(near(world(&h, code), target, 0.05), "{what}: {:?} is not {target:?}", world(&h, code));
                let now = &h.state().shapes()[0];
                let grown = [0, 1, 2].map(|k| now.scale[k] / node.scale[k] > 1.2);
                let want = match face(code) {
                    Some(axis) if node.kind != "group" => [0, 1, 2].map(|k| k == axis || (axis != 1 && k != 1 && matches!(node.text("brush"), Some("polygon" | "lathe")))),
                    _ => [true; 3],
                };
                assert_eq!(grown, want, "{what}");
                h.state_mut().undo();
                assert_eq!(h.state().shapes()[0].scale, node.scale, "{what}: one undo step");
            }
        }
    }

    #[test]
    fn r_switches_the_box_on_and_off_and_another_tool_ends_it() {
        let mut h = harness(vec![new_shape("cube")]);
        let mut tap = |key| {
            h.key_press(key);
            h.run();
            (h.state().tool, h.state().bounding)
        };
        assert_eq!(tap(egui::Key::R), (Tool::Scale, false));
        assert_eq!(tap(egui::Key::R), (Tool::Scale, true));
        assert_eq!(tap(egui::Key::W), (Tool::Move, false));
        assert_eq!(tap(egui::Key::R), (Tool::Scale, false), "coming from another tool, the usual handles first");
    }

    #[test]
    fn a_side_cannot_be_pushed_through_the_other_and_alt_drags_a_copy() {
        let mut h = harness(vec![new_shape("cube")]);
        let code = 14; // the middle of the +X face
        let fixed = world(&h, 26 - code);
        pull(&mut h, code, -0.5, Default::default());
        assert!((0.0005..0.05).contains(&h.state().shapes()[0].scale[0]), "{:?}", h.state().shapes()[0].scale);
        assert!(near(world(&h, 26 - code), fixed, 1e-6));
        h.state_mut().undo();
        h.run();
        pull(&mut h, code, 1.5, egui::Modifiers::ALT);
        let shapes = h.state().shapes();
        assert_eq!(shapes.len(), 2);
        assert!(shapes.iter().any(|s| s.scale == [1.0; 3]) && shapes.iter().any(|s| s.scale[0] > 1.4), "the original keeps its size");
    }
}
