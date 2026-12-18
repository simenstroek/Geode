//! The SDF Composer's place mode, as Geode mobile's add tool: the chosen shape follows the pointer over the surface,
//! standing along its normal, and a click places it there. The wheel sizes it; Shift, Ctrl and Alt with the wheel change
//! its blend, its form and its operation.

use super::{BRUSHES, Composer, Hint, MODES, Xf, euler_from_matrix, new_shape, transpose};
use crate::composer_render::{ground, hit, nearest, normal};
use crate::sdf_file::Node;
use crate::sdf_model::{M3, V3, into_frame};
use eframe::egui;
use serde_json::Value;

/// A new place mode's size, as a part of the camera's distance.
const START_SIZE: f64 = 0.08;
/// Wheel movement, in points, that counts as one notch (a mouse reports lines; a trackpad, points).
const POINTS_PER_NOTCH: f32 = 50.0;

/// Where the shape would go: the layer whose surface is under the pointer, and the point and normal there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Spot {
    pub layer: usize,
    pub world: V3,
    pub normal: V3,
}

#[derive(Clone, Debug)]
pub(super) struct Place {
    /// What a click adds (its position, rotation and scale are set where it lands).
    pub node: Node,
    /// The shape's scale in the scene's units, whatever the layer's own scale.
    pub size: f64,
    pub spot: Option<Spot>,
    /// Wheel movement not yet a whole notch, for the form and operation cycles.
    notches: f32,
}

/// A frame whose +Y is `normal`.
fn upright(normal: V3) -> M3 {
    let unit = |v: V3| {
        let l = v.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
        v.map(|x| x / l)
    };
    let cross = |a: V3, b: V3| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let y = unit(normal);
    let x = unit(cross(y, if y[2].abs() < 0.99 { [0.0, 0.0, 1.0] } else { [0.0, 1.0, 0.0] }));
    let z = cross(x, y);
    [0, 1, 2].map(|i| [x[i], y[i], z[i]])
}

fn multiply(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// The next (or previous) id of `options` after `current`, round.
pub(super) fn cycled(options: &[(&str, &str)], current: &str, step: i32) -> String {
    let at = options.iter().position(|(id, _)| *id == current).unwrap_or(0) as i32;
    let n = options.len() as i32;
    options[(at + step).rem_euclid(n) as usize].0.to_string()
}

/// Sets a shape's form, and its name with it while the name is still the old form's.
pub(super) fn set_brush(node: &mut Node, brush: &str) {
    let label = |id: &str| BRUSHES.iter().find(|(b, _)| *b == id).map(|(_, l)| *l);
    if label(node.text("brush").unwrap_or("sphere")) == Some(node.name.as_str())
        && let Some(name) = label(brush)
    {
        node.name = name.to_string();
    }
    node.set("brush", Value::from(brush));
    if brush == "lathe" && !node.params.contains_key("profile") {
        node.set("profile", Value::from(crate::sdf_model::LATHE_DEFAULT.iter().map(|p| p.to_vec()).collect::<Vec<_>>()));
    }
}

impl Place {
    /// `node` as it lands at `spot`, in the frame of `frame` (the spot's layer).
    pub fn landed(&self, frame: &Xf, spot: &Spot) -> Node {
        let mut node = self.node.clone();
        node.position = into_frame(&frame.r, [0, 1, 2].map(|k| spot.world[k] - frame.t[k])).map(|v| v / frame.s);
        let local = multiply(&transpose(&frame.r), &upright(spot.normal));
        node.rotation = euler_from_matrix(&local).map(|a| if a.abs() < 1e-12 { 0.0 } else { a });
        node.scale = [self.size / frame.s.abs(); 3];
        node
    }
}

impl Composer {
    pub(super) fn is_placing(&self) -> bool {
        self.place.is_some()
    }

    /// Enters place mode with a shape of `brush`, or changes the shape being placed.
    pub(super) fn start_placing(&mut self, brush: &str) {
        match &mut self.place {
            Some(place) => set_brush(&mut place.node, brush),
            None => {
                let size = self.camera.distance * START_SIZE;
                self.place = Some(Place { node: new_shape(brush), size, spot: None, notches: 0.0 });
            }
        }
    }

    pub(super) fn stop_placing(&mut self) {
        self.place = None;
    }

    /// Finds the spot under `pointer` (a point of the view `rect`): the surface there, else the ground plane.
    pub(super) fn update_place_spot(&mut self, rect: egui::Rect, pointer: Option<egui::Pos2>) {
        if self.place.is_none() {
            return;
        }
        let spot = pointer.filter(|p| rect.contains(*p)).map(|p| {
            let local = p - rect.min;
            let size = rect.size();
            let ndc = [2.0 * local.x as f64 / size.x as f64 - 1.0, 1.0 - 2.0 * local.y as f64 / size.y as f64];
            let aspect = size.x as f64 / size.y.max(1.0) as f64;
            let fields = self.fields();
            match hit(&fields, &self.camera, ndc, aspect) {
                Some(world) => {
                    let step = self.camera.units_per_pixel(world, size.y).max(1e-4);
                    let layer = nearest(&fields, world).map_or(self.layer, |(_, l)| l);
                    Spot { layer, world, normal: normal(&fields, world, step) }
                }
                None => {
                    let (world, normal) = ground(&self.camera, ndc, aspect);
                    Spot { layer: self.layer, world, normal }
                }
            }
        });
        if let Some(place) = &mut self.place {
            place.spot = spot;
        }
    }

    /// The shape being placed as it would land, and the layer it would go into.
    pub(super) fn place_ghost(&self) -> Option<(usize, Node)> {
        let place = self.place.as_ref()?;
        let spot = place.spot?;
        let layer = spot.layer.min(self.file.layers.len().checked_sub(1)?);
        Some((layer, place.landed(&self.layer_frame(layer), &spot)))
    }

    /// Adds the shape where it is shown, at the end of its layer, and selects it. Place mode goes on.
    pub(super) fn place_here(&mut self) -> bool {
        let Some((layer, node)) = self.place_ghost() else { return false };
        let assembly = self.file.layers[layer].assembly;
        let Some(shapes) = self.file.assemblies.get_mut(assembly).map(|a| &mut a.shapes) else { return false };
        shapes.push(node);
        let index = shapes.len() - 1;
        self.layer = layer;
        self.select_only(Some(vec![index]));
        self.touch();
        true
    }

    /// The wheel over the view while placing: size; with Shift the blend, with Ctrl the form, with Alt the operation.
    pub(super) fn place_wheel(&mut self, events: &[egui::Event]) {
        let Some(place) = &mut self.place else { return };
        for event in events {
            let egui::Event::MouseWheel { unit, delta, modifiers, .. } = event else { continue };
            // Some systems turn Shift and the wheel into sideways scrolling.
            let amount = if delta.y.abs() >= delta.x.abs() { delta.y } else { delta.x };
            let notches = match unit {
                egui::MouseWheelUnit::Point => amount / POINTS_PER_NOTCH,
                egui::MouseWheelUnit::Line => amount,
                egui::MouseWheelUnit::Page => amount * 3.0,
            };
            if notches == 0.0 {
                continue;
            }
            if modifiers.command || modifiers.alt {
                place.notches += notches;
                let whole = place.notches.trunc() as i32;
                if whole == 0 {
                    continue;
                }
                place.notches -= whole as f32;
                // Wheel up goes back up the list, as the lists are drawn.
                if modifiers.command {
                    let brush = cycled(&BRUSHES, place.node.text("brush").unwrap_or("sphere"), -whole);
                    set_brush(&mut place.node, &brush);
                } else {
                    let mode = cycled(&MODES, place.node.text("mode").unwrap_or("add"), -whole);
                    place.node.set("mode", Value::from(mode));
                }
            } else if modifiers.shift {
                let blend = place.node.number("blend").unwrap_or(0.02);
                let next = (blend.max(0.004) * (1.0 + 0.15 * notches as f64).max(0.1)).clamp(0.0, 10.0);
                place.node.set("blend", Value::from(if next < 0.004 { 0.0 } else { next }));
            } else {
                place.size = (place.size * (1.0 + 0.1 * notches as f64).max(0.1)).clamp(1e-4, 1e4);
            }
        }
    }

    /// The hint at the foot of the view while placing: what is placed, then its keys.
    pub(super) fn place_hint(&self) -> Option<Vec<Hint>> {
        let place = self.place.as_ref()?;
        let name = |list: &[(&str, &str)], id: &str| list.iter().find(|(i, _)| *i == id).map_or(id.to_string(), |(_, l)| l.to_string());
        let brush = name(&BRUSHES, place.node.text("brush").unwrap_or("sphere"));
        let mode = name(&MODES, place.node.text("mode").unwrap_or("add"));
        let blend = place.node.number("blend").unwrap_or(0.0);
        let mut hints = vec![Hint::status(format!("Placing {brush} ({mode}, size {:.3}, blend {blend:.3})", place.size))];
        hints.push(if place.spot.is_some() { Hint::new(&["Click"], "place") } else { Hint::new(&["Point"], "at the view to place") });
        hints.extend([
            Hint::new(&["Wheel"], "size"),
            Hint::new(&["Shift", "Wheel"], "blend"),
            Hint::new(&["Ctrl", "Wheel"], "form"),
            Hint::new(&["Alt", "Wheel"], "operation"),
            Hint::new(&["Drag"], "orbit"),
            Hint::new(&["RMB", "/", "Esc"], "stop"),
        ]);
        Some(hints)
    }
}
