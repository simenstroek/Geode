//! The selected Position node in the Mesh graph's views: where its 0, 0, 0 is, which way its axes go and how large one of
//! its units is, with handles to move, turn and scale it.

use crate::graph::{Graph, NodeId, NodeKind};
use eframe::egui::{self, Color32, Pos2, Stroke, Vec2};

type V3 = [f32; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Move,
    Rotate,
    Scale,
}

/// One of the Mesh graph's orthographic views: a sphere of `radius` round `centre` fills 90% of the shorter side of `rect`
/// at zoom 1.
#[derive(Clone, Copy, Debug)]
pub struct Pane {
    pub rect: egui::Rect,
    pub centre: V3,
    pub radius: f32,
    /// Where the picture's right and up, and the direction to the viewer, point in the field's space.
    pub basis: [V3; 3],
    pub zoom: f32,
    pub z_up: bool,
}

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn along(p: V3, direction: V3, by: f32) -> V3 {
    std::array::from_fn(|k| p[k] + direction[k] * by)
}

impl Pane {
    /// How much of the field one point on screen covers.
    fn per_point(&self) -> f32 {
        2.0 * self.radius / (0.9 * self.rect.width().min(self.rect.height()).max(1.0) * self.zoom)
    }

    fn project(&self, p: V3) -> Pos2 {
        self.rect.center() + self.flat(along(p, self.centre, -1.0))
    }

    /// A direction as it is drawn.
    fn flat(&self, v: V3) -> Vec2 {
        Vec2::new(dot(v, self.basis[0]), -dot(v, self.basis[1])) / self.per_point()
    }
}

/// A Position node's place: its axes in the field's space and how long one of its units is along each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    origin: V3,
    axes: [V3; 3],
    unit: V3,
    /// The axes whose scale comes in through a pin, which the handles cannot change.
    wired: [bool; 3],
}

impl Place {
    /// None for another kind of node. A wired scale counts when it is a Value node, else as 1.
    pub fn of(graph: &Graph, id: NodeId) -> Option<Place> {
        let NodeKind::Position { scale, origin, rotation } = graph.nodes.get(&id)?.kind else { return None };
        let wired: [bool; 3] = std::array::from_fn(|k| graph.edges.iter().any(|e| e.to == id && e.port == k));
        let unit = std::array::from_fn(|k| {
            let scale = match graph.input(id, k).map(|s| &graph.nodes[&s].kind) {
                Some(NodeKind::Float(v)) => *v,
                Some(_) => 1.0,
                None => scale[k],
            };
            1.0 / if scale.abs() < 1e-9 { 1e-9 } else { scale }
        });
        Some(Place { origin, axes: crate::graph::position_axes(rotation), unit, wired })
    }

    /// Where the node's value is `p`.
    fn at(&self, p: V3) -> V3 {
        (0..3).fold(self.origin, |at, k| along(at, self.axes[k], p[k] * self.unit[k]))
    }

    /// The size of one unit, for people: `cm` is the size of one unit of the field.
    pub fn unit_text(&self, cm: f32) -> String {
        let length = |v: f32| {
            let m = v.abs() * cm / 100.0;
            if m >= 1000.0 { format!("{:.2} km", m / 1000.0) } else if m >= 1.0 { format!("{m:.2} m") } else { format!("{:.2} cm", m * 100.0) }
        };
        let [x, y, z] = self.unit.map(length);
        if x == y && y == z { format!("1 unit = {x}") } else { format!("1 unit = X {x}, Y {y}, Z {z}") }
    }
}

const LENGTH: f32 = 80.0;
/// The handle in the middle: moves in the view's plane, or scales every axis.
const MIDDLE: usize = 3;

#[derive(Clone, Copy, Debug)]
pub struct Drag {
    handle: usize,
    tool: Tool,
    from: Pos2,
    pane: Pane,
    start: Place,
    /// The node's own scale and turn when the drag began.
    scale: V3,
    rotation: V3,
}

fn ring(pane: &Pane, place: &Place, axis: usize) -> Vec<Pos2> {
    let radius = LENGTH * 0.85 * pane.per_point();
    let (u, v) = (place.axes[(axis + 1) % 3], place.axes[(axis + 2) % 3]);
    (0..=48)
        .map(|k| {
            let (s, c) = (k as f32 / 48.0 * std::f32::consts::TAU).sin_cos();
            pane.project(along(along(place.origin, u, c * radius), v, s * radius))
        })
        .collect()
}

fn tip(pane: &Pane, place: &Place, axis: usize) -> Pos2 {
    pane.project(place.origin) + pane.flat(place.axes[axis].map(|v| v * LENGTH * pane.per_point()))
}

/// The handle under `p`: an axis, or `MIDDLE`.
pub fn hit(pane: &Pane, place: &Place, tool: Tool, p: Pos2) -> Option<usize> {
    if !pane.rect.contains(p) {
        return None;
    }
    let middle = pane.project(place.origin);
    if tool != Tool::Rotate && p.distance(middle) < 8.0 {
        return Some(MIDDLE);
    }
    (0..3)
        .filter(|k| tool != Tool::Scale || !place.wired[*k])
        .map(|k| {
            let away = match tool {
                Tool::Rotate => ring(pane, place, k).windows(2).map(|w| crate::composer::point_to_segment(p, w[0], w[1])).fold(f32::MAX, f32::min),
                _ => {
                    let end = tip(pane, place, k);
                    // An axis that points at the viewer has no length to drag along.
                    if end.distance(middle) < 12.0 { f32::MAX } else { crate::composer::point_to_segment(p, middle, end) }
                }
            };
            (away, k)
        })
        .filter(|(away, _)| *away < 9.0)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, k)| k)
}

impl Drag {
    pub fn start(graph: &Graph, id: NodeId, pane: &Pane, tool: Tool, handle: usize, from: Pos2) -> Option<Drag> {
        let NodeKind::Position { scale, rotation, .. } = graph.nodes.get(&id)?.kind else { return None };
        Some(Drag { handle, tool, from, pane: *pane, start: Place::of(graph, id)?, scale, rotation })
    }

    pub fn handle(&self) -> usize {
        self.handle
    }

    pub fn apply(&self, kind: &mut NodeKind, pointer: Pos2) {
        let NodeKind::Position { scale, origin, rotation } = kind else { return };
        let moved = pointer - self.from;
        let per_point = self.pane.per_point();
        // How far the pointer went along the dragged axis, in the field's units.
        let along_axis = |k: usize| {
            let step = self.pane.flat(self.start.axes[k]);
            moved.dot(step) / step.length_sq().max(1e-12)
        };
        match (self.tool, self.handle) {
            (Tool::Move, MIDDLE) => {
                *origin = along(along(self.start.origin, self.pane.basis[0], moved.x * per_point), self.pane.basis[1], -moved.y * per_point);
            }
            (Tool::Move, k) => *origin = along(self.start.origin, self.start.axes[k], along_axis(k)),
            (Tool::Rotate, k) => {
                let middle = self.pane.project(self.start.origin);
                let (before, after) = (self.from - middle, pointer - middle);
                // Clockwise on screen is a negative turn about an axis that points at the viewer.
                let clockwise = (after.angle() - before.angle()) as f64;
                let angle = if dot(self.start.axes[k], self.pane.basis[2]) > 0.0 { -clockwise } else { clockwise };
                let turned = crate::composer::turned(self.rotation.map(|d| (d as f64).to_radians()), k.min(2), angle);
                *rotation = turned.map(|r| r.to_degrees() as f32);
            }
            // The handle is the unit's size: pulling it out to twice its length makes a unit twice as long.
            (Tool::Scale, MIDDLE) => {
                let grow = (moved.x / 100.0).exp();
                for k in (0..3).filter(|k| !self.start.wired[*k]) {
                    scale[k] = self.scale[k] / grow;
                }
            }
            (Tool::Scale, k) => scale[k] = self.scale[k] / (1.0 + along_axis(k) / (LENGTH * per_point)).max(0.02),
        }
    }
}

/// How many of the node's units lie between two lines of the grid: a power of ten that keeps them apart on screen.
fn grid_step(pane: &Pane, units: [f32; 2], spans: [f32; 2]) -> f32 {
    let smallest = units[0].abs().min(units[1].abs()) / pane.per_point();
    let mut step = 10.0f32.powf((12.0 / smallest).log10().ceil());
    while spans.iter().any(|s| s / step > 160.0) {
        step *= 10.0;
    }
    step
}

/// The grid on the node's floor (across its up axis, through its 0, 0, 0) and the cube of one unit. Drawn behind the shape,
/// and again faintly over it.
pub fn draw_grid(painter: &egui::Painter, pane: &Pane, place: &Place, strength: f32) {
    let painter = painter.with_clip_rect(pane.rect.intersect(painter.clip_rect()));
    let up = if pane.z_up { 2 } else { 1 };
    let (a, b) = ((up + 1) % 3, (up + 2) % 3);
    // As far as the shape reaches in the node's own numbers, and to its 0.
    let away = along(pane.centre, place.origin, -1.0);
    let range = [a, b].map(|k| {
        let (middle, half) = (dot(away, place.axes[k]) / place.unit[k], 1.3 * pane.radius / place.unit[k].abs());
        ((middle - half).min(0.0), (middle + half).max(0.0))
    });
    let step = grid_step(pane, [place.unit[a], place.unit[b]], range.map(|(lo, hi)| hi - lo));
    let ends = range.map(|(lo, hi)| ((lo / step).floor() as i32, (hi / step).ceil() as i32));
    // Whole units stand out from tenths, and tens from units.
    let every = 10;
    for (k, across) in [(0, 1), (1, 0)] {
        for i in ends[k].0..=ends[k].1 {
            let point = |j: i32| {
                let mut p = [0.0; 3];
                p[[a, b][k]] = i as f32 * step;
                p[[a, b][across]] = j as f32 * step;
                pane.project(place.at(p))
            };
            let (width, alpha) = if i == 0 { (1.5, 150.0) } else if i % every == 0 { (1.2, 105.0) } else { (1.0, 45.0) };
            painter.line_segment([point(ends[across].0), point(ends[across].1)], Stroke::new(width, Color32::from_white_alpha((alpha * strength) as u8)));
        }
    }
    let corner = |c: usize| pane.project(place.at([c & 1, c >> 1 & 1, c >> 2 & 1].map(|v| v as f32)));
    let stroke = Stroke::new(1.5, Color32::from_rgb(255, 215, 90).gamma_multiply(strength));
    for c in 0..8 {
        for k in (0..3).filter(|k| c >> k & 1 == 0) {
            painter.line_segment([corner(c), corner(c | 1 << k)], stroke);
        }
    }
}

/// The handles, always over the shape, and the size of a unit in the corner of the view.
pub fn draw(painter: &egui::Painter, pane: &Pane, place: &Place, tool: Tool, lit: Option<usize>, unit_cm: f32) {
    let painter = painter.with_clip_rect(pane.rect.intersect(painter.clip_rect()));
    let middle = pane.project(place.origin);
    for k in 0..3 {
        let color = if lit == Some(k) { Color32::WHITE } else { crate::composer::axis_color(k) };
        let stroke = Stroke::new(if lit == Some(k) { 3.5 } else { 2.5 }, color);
        if tool == Tool::Rotate {
            painter.add(egui::Shape::line(ring(pane, place, k), stroke));
            continue;
        }
        let end = tip(pane, place, k);
        let stroke = if tool == Tool::Scale && place.wired[k] { Stroke::new(1.5, color.gamma_multiply(0.4)) } else { stroke };
        painter.line_segment([middle, end], stroke);
        if tool == Tool::Scale {
            painter.rect_filled(egui::Rect::from_center_size(end, Vec2::splat(9.0)), 1.0, stroke.color);
        } else if end.distance(middle) >= 12.0 {
            let direction = (end - middle).normalized();
            let side = Vec2::new(-direction.y, direction.x) * 6.0;
            let base = end - direction * 4.0;
            painter.add(egui::Shape::convex_polygon(vec![end + direction * 10.0, base + side, base - side], color, Stroke::NONE));
        }
    }
    let color = if lit == Some(MIDDLE) { Color32::WHITE } else { Color32::from_gray(210) };
    if tool == Tool::Scale {
        painter.rect_filled(egui::Rect::from_center_size(middle, Vec2::splat(11.0)), 2.0, color);
    } else {
        painter.circle_filled(middle, if lit == Some(MIDDLE) { 6.0 } else { 4.0 }, color);
    }
    let text = place.unit_text(unit_cm);
    let galley = painter.layout_no_wrap(text, egui::FontId::proportional(12.0), Color32::from_rgb(255, 215, 90));
    let at = pane.rect.left_bottom() + Vec2::new(10.0, -10.0 - galley.size().y);
    painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(4.0), 3.0, Color32::from_black_alpha(150));
    painter.galley(at, galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> Pane {
        // Looking down -z, 100 points to a unit of the field.
        Pane { rect: egui::Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0 / 0.9)), centre: [0.0; 3], radius: 1.0, basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], zoom: 1.0, z_up: false }
    }

    fn dragged(kind: NodeKind, tool: Tool, handle: usize, from: Vec2, to: Vec2) -> (V3, V3, V3) {
        let mut g = Graph::default();
        let id = g.add(kind, [0.0; 2]);
        let pane = pane();
        let middle = pane.project(Place::of(&g, id).unwrap().origin);
        assert_eq!(hit(&pane, &Place::of(&g, id).unwrap(), tool, middle + from), Some(handle));
        let drag = Drag::start(&g, id, &pane, tool, handle, middle + from).unwrap();
        drag.apply(&mut g.nodes.get_mut(&id).unwrap().kind, middle + to);
        let NodeKind::Position { scale, origin, rotation } = g.nodes[&id].kind else { unreachable!() };
        (scale, origin, rotation)
    }

    fn near(a: V3, b: V3) {
        assert!((0..3).all(|k| (a[k] - b[k]).abs() < 1e-3), "{a:?} is not {b:?}");
    }

    #[test]
    fn the_handles_move_turn_and_scale() {
        let p = NodeKind::position;
        let v = Vec2::new;
        near(dragged(p(), Tool::Move, 0, v(50.0, 0.0), v(80.0, 25.0)).1, [0.3, 0.0, 0.0]);
        near(dragged(p(), Tool::Move, MIDDLE, v(0.0, 0.0), v(10.0, -20.0)).1, [0.1, 0.2, 0.0]);
        // Up the screen on the right of the ring is anticlockwise: a positive turn about the axis at the viewer.
        near(dragged(p(), Tool::Rotate, 2, v(68.0 * 0.8, -68.0 * 0.6), v(68.0 * 0.6, -68.0 * 0.8)).2, [0.0, 0.0, 16.26]);
        // The handle pulled out to twice its length: a unit twice as long.
        near(dragged(p(), Tool::Scale, 1, v(0.0, -80.0), v(0.0, -160.0)).0, [1.0, 0.5, 1.0]);
        // Along the node's own axes, once it is turned.
        let turned = NodeKind::Position { scale: [1.0; 3], origin: [0.2, 0.0, 0.0], rotation: [0.0, 0.0, 90.0] };
        near(dragged(turned, Tool::Move, 0, v(0.0, -50.0), v(0.0, -60.0)).1, [0.2, 0.1, 0.0]);
    }

    #[test]
    fn a_wired_scale_has_no_handle_and_sets_the_unit() {
        let mut g = Graph::default();
        let (id, value) = (g.add(NodeKind::position(), [0.0; 2]), g.add(NodeKind::Float(4.0), [0.0; 2]));
        g.connect(value, id, 0);
        let place = Place::of(&g, id).unwrap();
        assert_eq!(place.unit, [0.25, 1.0, 1.0]);
        let end = tip(&pane(), &place, 0);
        assert_eq!(hit(&pane(), &place, Tool::Scale, end), None);
        assert_eq!(hit(&pane(), &place, Tool::Move, end), Some(0));
        assert_eq!(place.unit_text(100.0), "1 unit = X 25.00 cm, Y 1.00 m, Z 1.00 m");
    }

    #[test]
    fn the_grid_stays_readable_at_any_scale() {
        for unit in [1e-4, 0.01, 1.0, 37.0, 1e4] {
            let step = grid_step(&pane(), [unit; 2], [2.6 / unit; 2]);
            let points = step * unit * 100.0;
            assert!(points >= 11.9 && 2.6 / unit / step <= 160.0, "unit {unit}: a line every {points} points");
        }
    }
}
