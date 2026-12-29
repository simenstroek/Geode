//! The SDF Composer tab: build a shape from SDF primitives the way SDF Modeler does, and save it as a `.sdf` file that
//! the Noise graph and the Mesh graph can load. The document is an `SdfFile`, so what Geode does not edit is kept.

use crate::composer_gpu::{CURVATURE, DEFAULT_STEPS, LayerDraw, OCCLUSION, ReferenceDraw, ReferenceUniforms, Uniforms, ViewCallback};
use crate::composer_reference::{Reference, ReferenceMesh, ReferenceSettings};
use crate::composer_render::{Camera, pick};
use crate::keymap::{Action as Key, pressed};
use crate::sdf_file::{Assembly, Layer, Node, SdfFile};
use crate::sdf_model::{GpuScene, LayerField, M3, V3, euler_matrix, file_scene_marked, file_scene_marked_culled, into_frame, layer_fields};
use eframe::{egui, egui_wgpu, wgpu};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

#[path = "composer_array.rs"]
mod array;
#[path = "composer_box.rs"]
mod bounding;
#[path = "composer_pie.rs"]
mod pie_menus;
#[path = "composer_place.rs"]
mod place;

const BRUSHES: [(&str, &str); 6] = [("sphere", "Sphere"), ("cube", "Cube"), ("cylinder", "Cylinder"), ("prism", "Prism"), ("polygon", "Polygon"), ("lathe", "Lathe")];
const MODES: [(&str, &str); 10] = [
    ("add", "Add"),
    ("sub", "Subtract"),
    ("intersect", "Intersect"),
    ("paint", "Paint"),
    ("push", "Push"),
    ("avoid", "Avoid"),
    ("emboss", "Emboss"),
    ("deboss", "Deboss"),
    ("shell", "Shell"),
    ("seam", "Seam"),
];
const RED: egui::Color32 = egui::Color32::from_rgb(230, 80, 80);
const GREEN: egui::Color32 = egui::Color32::from_rgb(90, 200, 100);
const BLUE: egui::Color32 = egui::Color32::from_rgb(90, 140, 245);
const MAX_UNDO: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Move,
    Rotate,
    Scale,
    /// Handles for the node's repeats (see `array`).
    Array,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Space {
    Local,
    Global,
}

// ---- documents and tree paths -------------------------------------------------------------------------------------

fn blank_file() -> SdfFile {
    SdfFile::from_json(
        r#"{"version":[0,6,1],
            "environment":{"use_lightmap":false,"lightmap":"","lightmap_rotation":0,"luminance":1,"color":[0.327,0.333,0.34]},
            "assemblies":[{"resolution":6,"shapes":[]}],
            "layers":[{"name":"Layer","assembly":0,"image":"","hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1],
                       "roughness":0.3,"metallic":0,"emissive":0,"ior":1,"transparency":0,"image_opacity":1}]}"#,
    )
    .expect("the blank document is valid")
}

fn new_layer(name: &str, assembly: usize) -> Layer {
    let mut extra = Map::new();
    for (key, value) in [("image", Value::from("")), ("roughness", Value::from(0.3)), ("metallic", Value::from(0)), ("emissive", Value::from(0)), ("ior", Value::from(1)), ("transparency", Value::from(0)), ("image_opacity", Value::from(1))] {
        extra.insert(key.to_string(), value);
    }
    Layer { name: name.to_string(), assembly, hidden: false, position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], extra }
}

/// The radius a shape gets when it becomes a Shell with radius 0: a wall of 2 (0.01 + `SHELL_MIN_HALF`), about 2 cm in metres.
pub(crate) const SHELL_RADIUS: f64 = 0.01;

/// The blend a node gets when it becomes a Seam with blend 0, which would cut nothing.
pub(crate) const SEAM_BLEND: f64 = 0.02;

/// Sets the node's operation. Becoming a Shell with radius 0 gives it `SHELL_RADIUS` (radius 0 would be a 1 mm wall), and
/// becoming a Seam with blend 0 gives it `SEAM_BLEND`; leaving with that value untouched puts it back to 0, so the other
/// modes do not inherit it. Returns the parameters that changed besides the operation.
pub(crate) fn set_mode(node: &mut Node, mode: &str) -> Vec<&'static str> {
    let before = node.text("mode").unwrap_or("add").to_string();
    node.set("mode", Value::from(mode));
    let mut changed = Vec::new();
    for (of, key, start) in [("shell", "blend_strength", SHELL_RADIUS), ("seam", "blend", SEAM_BLEND)] {
        let value = node.number(key).unwrap_or(0.0);
        let new = match (before == of, mode == of) {
            (false, true) if value == 0.0 => start,
            (true, false) if value == start => 0.0,
            _ => continue,
        };
        node.set(key, Value::from(new));
        changed.push(key);
    }
    changed
}

pub(crate) fn new_shape(brush: &str) -> Node {
    let mut params = Map::new();
    let mut put = |key: &str, value: Value| {
        params.insert(key.to_string(), value);
    };
    put("mode", "add".into());
    put("chamfer", false.into());
    put("blend", 0.0.into());
    put("blend_strength", 0.0.into());
    for key in ["mirror_x", "mirror_y", "mirror_z"] {
        put(key, false.into());
    }
    put("mirror_blend", 0.into());
    put("brush", brush.into());
    put("bevel", 0.0.into());
    put("round", 0.0.into());
    put("thickness", 1.into());
    put("cone", 0.into());
    put("star", 0.into());
    put("points", 6.into());
    put("repeat_mode", "linear".into());
    put("linear_repeats", Value::from(vec![1, 1, 1]));
    put("steps", Value::from(vec![1.5, 1.5, 1.5]));
    put("radial_repeats", 1.into());
    put("radius", 1.5.into());
    put("repeat_axis", "x".into());
    // Only a lathe stores a profile, so files of the other brushes stay as SDF Modeler writes them.
    if brush == "lathe" {
        put("profile", Value::from(crate::sdf_model::LATHE_DEFAULT.iter().map(|p| p.to_vec()).collect::<Vec<_>>()));
    }
    let label = BRUSHES.iter().find(|(id, _)| *id == brush).map_or("Shape", |(_, label)| label);
    Node { name: label.to_string(), hidden: false, kind: "shape".into(), position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], color: [0.8; 3], params, children: None }
}

/// A group's mirror and repeat settings (the names of a shape's, without the mirror blend: a group's images are united
/// with it).
pub(crate) fn insert_group_copy_defaults(params: &mut Map<String, Value>) {
    for key in ["mirror_x", "mirror_y", "mirror_z"] {
        params.entry(key).or_insert(false.into());
    }
    params.entry("repeat_mode").or_insert("linear".into());
    params.entry("linear_repeats").or_insert(Value::from(vec![1, 1, 1]));
    params.entry("steps").or_insert(Value::from(vec![1.5, 1.5, 1.5]));
    params.entry("radial_repeats").or_insert(1.into());
    params.entry("radius").or_insert(1.5.into());
    params.entry("repeat_axis").or_insert("x".into());
}

pub(crate) fn new_group() -> Node {
    let mut params = Map::new();
    for (key, value) in [("mode", Value::from("add")), ("chamfer", false.into()), ("blend", 0.0.into()), ("blend_strength", 0.0.into()), ("tint", false.into())] {
        params.insert(key.to_string(), value);
    }
    insert_group_copy_defaults(&mut params);
    Node { name: "Group".into(), hidden: false, kind: "group".into(), position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], color: [0.8; 3], params, children: Some(vec![]) }
}

/// A new group around `children`: it takes over how the first one combines with what came before (its mode and the
/// blend that goes with it), and that member itself becomes additive. The others keep their modes.
pub(crate) fn group_around(mut children: Vec<Node>) -> Node {
    let mut group = new_group();
    if let Some(first) = children.first_mut() {
        for key in ["mode", "blend", "blend_strength", "chamfer"] {
            if let Some(value) = first.params.get(key) {
                group.params.insert(key.into(), value.clone());
            }
        }
        first.set("mode", Value::from("add"));
    }
    group.children = Some(children);
    group
}

const BEHAVIOURS: [(&str, &str); 2] = [("precise", "Precise"), ("smooth", "Smooth")];

/// A spline's control point: a ball of `size` (SDF Modeler's scale) at `position` in the spline's frame.
pub(crate) fn new_control_point(position: V3, size: f64) -> Node {
    let mut params = Map::new();
    params.insert("smooth".into(), false.into());
    params.insert("tint".into(), false.into());
    Node { name: String::new(), hidden: false, kind: "control_point".into(), position, rotation: [0.0; 3], scale: [size; 3], color: [0.8; 3], params, children: None }
}

pub(crate) fn new_spline() -> Node {
    let mut params = Map::new();
    let mut put = |key: &str, value: Value| {
        params.insert(key.to_string(), value);
    };
    put("mode", "add".into());
    put("chamfer", false.into());
    put("blend", 0.0.into());
    put("blend_strength", 0.0.into());
    for key in ["mirror_x", "mirror_y", "mirror_z"] {
        put(key, false.into());
    }
    put("mirror_blend", 0.into());
    put("brush", "sphere".into());
    put("curvature", 1.into());
    put("spline_behavior", "precise".into());
    let points = vec![new_control_point([-0.6, -0.1, 0.0], 0.3), new_control_point([0.0, 0.2, 0.0], 0.3), new_control_point([0.6, -0.1, 0.0], 0.3)];
    Node { name: "Spline".into(), hidden: false, kind: "spline".into(), position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], color: [0.8; 3], params, children: Some(points) }
}

fn is_point(node: &Node) -> bool {
    node.kind == "control_point"
}

fn node_at<'a>(nodes: &'a [Node], path: &[usize]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get(*first)?;
    if rest.is_empty() { Some(node) } else { node_at(node.children(), rest) }
}

/// A layer's mesh (`composer_layer_mesh`): what it was built from, the mesh, and a newer one being built.
#[derive(Default)]
struct LayerMeshEntry {
    key: u64,
    mesh: Option<Arc<crate::composer_layer_mesh::LayerMesh>>,
    job: Option<(u64, std::sync::mpsc::Receiver<Result<crate::composer_layer_mesh::LayerMesh, String>>)>,
}

fn node_at_mut<'a>(nodes: &'a mut [Node], path: &[usize]) -> Option<&'a mut Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get_mut(*first)?;
    if rest.is_empty() { Some(node) } else { node_at_mut(node.children.as_mut()?, rest) }
}

fn siblings_mut<'a>(nodes: &'a mut Vec<Node>, parent: &[usize]) -> Option<&'a mut Vec<Node>> {
    if parent.is_empty() {
        return Some(nodes);
    }
    Some(node_at_mut(nodes, parent)?.children.get_or_insert_with(Vec::new))
}

// ---- frames -------------------------------------------------------------------------------------------------------

/// A child frame inside its parent: `p_parent = t + r · (s · p_child)`.
#[derive(Clone, Copy, Debug)]
struct Xf {
    t: V3,
    r: M3,
    s: f64,
}

const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn rotate(r: &M3, v: V3) -> V3 {
    [
        r[0][0] * v[0] + r[0][1] * v[1] + r[0][2] * v[2],
        r[1][0] * v[0] + r[1][1] * v[1] + r[1][2] * v[2],
        r[2][0] * v[0] + r[2][1] * v[1] + r[2][2] * v[2],
    ]
}

fn mat_mul(a: &M3, b: &M3) -> M3 {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

fn transpose(m: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}

fn apply(xf: &Xf, p: V3) -> V3 {
    let scaled = [p[0] * xf.s, p[1] * xf.s, p[2] * xf.s];
    let rotated = rotate(&xf.r, scaled);
    [xf.t[0] + rotated[0], xf.t[1] + rotated[1], xf.t[2] + rotated[2]]
}

fn compose(outer: &Xf, inner: &Xf) -> Xf {
    Xf { t: apply(outer, inner.t), r: mat_mul(&outer.r, &inner.r), s: outer.s * inner.s }
}

fn group_frame(node: &Node) -> Xf {
    Xf { t: node.position, r: crate::sdf_model::node_frame(node.rotation, node.scale), s: if node.scale[0] == 0.0 { 1.0 } else { node.scale[0].abs() } }
}

fn signs(v: V3) -> V3 {
    v.map(|s| if s < 0.0 { -1.0 } else { 1.0 })
}

/// `node` as it must be written at the top of a list to look as it does inside `frame`: itself when the frame changes
/// nothing, else inside a group that is the frame. The group takes over how the node combines with what came before.
fn placed(node: Node, frame: &Xf) -> Node {
    let off = frame.t.iter().map(|v| v.abs()).chain((0..9).map(|i| (frame.r[i / 3][i % 3] - IDENTITY[i / 3][i % 3]).abs())).fold((frame.s - 1.0).abs(), f64::max);
    if off < 1e-9 {
        return node;
    }
    let mut group = new_group();
    group.name = if node.name.is_empty() { "Group".into() } else { node.name.clone() };
    for key in ["mode", "blend", "blend_strength", "chamfer"] {
        if let Some(value) = node.params.get(key) {
            group.params.insert(key.into(), value.clone());
        }
    }
    // The two blend settings are lengths, and the group is outside the frame's scale.
    for key in ["blend", "blend_strength"] {
        if let Some(value) = node.number(key) {
            group.set(key, value * frame.s.abs());
        }
    }
    let mut r = frame.r;
    let c = |i: usize| column(&r, i);
    let det = c(0)[0] * (c(1)[1] * c(2)[2] - c(1)[2] * c(2)[1]) - c(0)[1] * (c(1)[0] * c(2)[2] - c(1)[2] * c(2)[0]) + c(0)[2] * (c(1)[0] * c(2)[1] - c(1)[1] * c(2)[0]);
    group.scale = [frame.s; 3];
    // A mirrored frame is written as a rotation with a negative Z scale.
    if det < 0.0 {
        r.iter_mut().for_each(|row| row[2] = -row[2]);
        group.scale[2] = -frame.s;
    }
    group.rotation = euler_from_matrix(&r);
    group.position = frame.t;
    group.children = Some(vec![node]);
    group
}

/// True when the scale's signs mirror the node (an odd number of negative axes).
fn is_mirrored(scale: V3) -> bool {
    scale.iter().filter(|s| **s < 0.0).count() % 2 == 1
}

/// Flips a node along `axis` of its parent's frame, about its own position, without a negative scale on that axis:
/// a mirror `M_axis` is `M_axis · R · M_z` (a rotation) followed by a mirror along the node's own Z. So the rotation
/// becomes `M_axis · R · M_z` and the Z scale changes sign; flipping Z leaves the rotation alone. This is what
/// SDF Modeler's Flip buttons appear to do (X from no rotation shows (180, 0, 180), Z shows no change).
fn flip_node(node: &mut Node, axis: usize) {
    let mut m = euler_matrix(node.rotation);
    m[axis] = m[axis].map(|v| -v);
    for row in m.iter_mut() {
        row[2] = -row[2];
    }
    node.rotation = euler_from_matrix(&m).map(|a| if a.abs() < 1e-12 { 0.0 } else { a });
    node.scale[2] = -node.scale[2];
}

fn column(m: &M3, i: usize) -> V3 {
    [m[0][i], m[1][i], m[2][i]]
}

fn axis_rotation(axis: usize, angle: f64) -> M3 {
    let (s, c) = angle.sin_cos();
    match axis {
        0 => [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
        1 => [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
        _ => [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
    }
}

/// Euler angles `(x, y, z)` whose `Rz · Ry · Rx` is `m`.
/// The rotation by `angle` about the direction `axis` (Rodrigues).
fn axis_angle(axis: V3, angle: f64) -> M3 {
    let l = dot(axis, axis).sqrt().max(1e-12);
    let [x, y, z] = axis.map(|v| v / l);
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    [[t * x * x + c, t * x * y - s * z, t * x * z + s * y], [t * x * y + s * z, t * y * y + c, t * y * z - s * x], [t * x * z - s * y, t * y * z + s * x, t * z * z + c]]
}

/// The Euler angles of a frame with these ones, turned by `angle` about its own axis `axis`.
pub(crate) fn turned(rotation: V3, axis: usize, angle: f64) -> V3 {
    euler_from_matrix(&mat_mul(&euler_matrix(rotation), &axis_rotation(axis, angle)))
}

fn euler_from_matrix(m: &M3) -> V3 {
    let y = (-m[2][0]).clamp(-1.0, 1.0).asin();
    if y.cos().abs() > 1e-6 {
        [m[2][1].atan2(m[2][2]), y, m[1][0].atan2(m[0][0])]
    } else {
        [(-m[1][2]).atan2(m[1][1]), y, 0.0]
    }
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn point_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let length_squared = ab.length_sq();
    if length_squared < 1e-6 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / length_squared).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

// ---- gizmo ---------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct GizmoGeometry {
    origin: V3,
    axes: [V3; 3],
    length: f64,
    parent: Xf,
}

#[derive(Clone, Debug)]
struct Drag {
    axis: usize,
    tool: Tool,
    start_pointer: egui::Pos2,
    start_position: V3,
    start_rotation: M3,
    start_scale: [f64; 3],
    geometry: GizmoGeometry,
    view: Camera,
    /// The other selected nodes, which follow the dragged one.
    others: Vec<Follower>,
    /// Held Shift, not a button: the pointer drives it with no button down (see `shift_transform`).
    modal: bool,
}

/// A selected node that moves with the one being dragged, as it was when the drag began.
#[derive(Clone, Debug)]
struct Follower {
    path: Vec<usize>,
    rotation: V3,
    scale: V3,
    /// Its position in the view's world.
    world: V3,
}

/// `Drag::axis` for dragging a control point's dot and its ring (the gizmo's own handles are 0 to 6).
const POINT_MOVE: usize = 10;
const POINT_SIZE: usize = 11;
/// Pixels: how near the pointer must be to a point's dot or ring, and the smallest ring drawn.
const POINT_DOT_REACH: f32 = 9.0;
const POINT_RING_REACH: f32 = 6.0;
const POINT_RING_MIN: f32 = 14.0;
/// `Drag::axis` for dragging a lathe's profile point `k` is `LATHE_POINT + k` (`Drag::start_position` holds its radius and
/// height then).
const LATHE_POINT: usize = 100;

/// A selected lathe's profile as handles in the view: the lathe, the side of its axis they sit on (its local X or Z, signed),
/// each profile point's place on screen, and the smoothed profile's outline on screen.
struct LatheHandles {
    path: Vec<usize>,
    side: V3,
    points: Vec<egui::Pos2>,
    outline: Vec<egui::Pos2>,
}

/// What the pointer is over among a spline's point handles.
#[derive(Clone, Debug, PartialEq)]
enum PointHit {
    /// The dot of a selected point.
    Move(Vec<usize>),
    /// The ring of the selected point.
    Size,
    /// Another point of the spline.
    Select(Vec<usize>),
}

/// Where the two-axis move squares sit along their axes, as fractions of the gizmo length.
const PLANE_NEAR: f64 = 0.3;
const PLANE_FAR: f64 = 0.6;

fn inside_quad(corners: &[egui::Pos2; 4], p: egui::Pos2) -> bool {
    let mut sign = 0.0f32;
    for k in 0..4 {
        let (a, b) = (corners[k], corners[(k + 1) % 4]);
        let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    true
}

pub(crate) fn axis_color(axis: usize) -> egui::Color32 {
    [RED, GREEN, BLUE][axis]
}

/// Three short axes in the top right corner of `rect` that show which way x, y and z point. `screen[axis]` is where that
/// axis points on screen: `[right, up]`, each -1 to 1. Shared by every 3D view.
/// `lit`: the axis whose letter is under the pointer, drawn on a round button. `hovered`: the pointer is over the
/// indicator, which then sits on a faint disc to show that its letters can be clicked.
pub fn draw_axis_indicator(painter: &egui::Painter, rect: egui::Rect, screen: [[f64; 2]; 3], lit: Option<usize>, hovered: bool) {
    let origin = axis_origin(rect);
    if hovered {
        painter.circle_filled(origin, AXIS_DISC, egui::Color32::from_white_alpha(18));
    }
    let letters = axis_letters(rect, screen);
    for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
        let tip = origin + egui::vec2(screen[axis][0] as f32, -screen[axis][1] as f32) * 30.0;
        painter.line_segment([origin, tip], egui::Stroke::new(2.0, axis_color(axis)));
        let color = if lit == Some(axis) {
            painter.circle_filled(letters[axis], AXIS_BUTTON, axis_color(axis).gamma_multiply(0.45));
            egui::Color32::WHITE
        } else {
            axis_color(axis)
        };
        painter.text(letters[axis], egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(11.0), color);
    }
}

/// The radius of an axis letter's button.
const AXIS_BUTTON: f32 = 9.0;
/// The radius of the disc behind the axis indicator: its axes (30) and letters (8 further) with their buttons.
const AXIS_DISC: f32 = 30.0 + 8.0 + AXIS_BUTTON + 3.0;

/// The middle of the axis indicator, in the top right corner of the view.
fn axis_origin(rect: egui::Rect) -> egui::Pos2 {
    rect.right_top() + egui::vec2(-(AXIS_DISC + 8.0), AXIS_DISC + 8.0)
}

/// Whether `p` is over the axis indicator.
fn over_axis_indicator(rect: egui::Rect, p: egui::Pos2) -> bool {
    p.distance(axis_origin(rect)) <= AXIS_DISC
}

/// One entry of the view's hint: keys, each drawn as a key cap ("/" and "–" between them as plain text), and what they
/// do. An entry without keys is a status line, drawn first in brighter text.
#[derive(Clone, Debug, PartialEq)]
struct Hint {
    keys: Vec<String>,
    label: String,
}

impl Hint {
    fn new(keys: &[&str], label: impl Into<String>) -> Hint {
        Hint { keys: keys.iter().map(|k| k.to_string()).collect(), label: label.into() }
    }

    /// The action's first binding, one cap per key ("Ctrl+D": Ctrl, D).
    fn key(action: Key, label: impl Into<String>) -> Hint {
        let text = crate::keymap::text(action);
        let first = text.split(" / ").next().unwrap_or_default();
        Hint { keys: first.split('+').filter(|k| !k.is_empty()).map(str::to_string).collect(), label: label.into() }
    }

    fn status(text: impl Into<String>) -> Hint {
        Hint { keys: Vec::new(), label: text.into() }
    }
}

const HINT_FONT: f32 = 11.5;
const CAP_FONT: f32 = 10.5;
const HINT_ROW: f32 = 22.0;
const HINT_GAP: f32 = 16.0;

fn is_cap(key: &str) -> bool {
    !matches!(key, "/" | "–")
}

/// The icon drawn in place of a mouse word in the hints.
fn hint_icon(key: &str) -> Option<&'static str> {
    Some(match key {
        "Click" => "mouse_left",
        "RMB" => "mouse_right",
        "MMB" => "mouse_middle",
        "Wheel" => "mouse_scroll",
        "Drag" => "drag",
        _ => return None,
    })
}

const HINT_ICON: f32 = 17.0;

/// A hint's piece: a key cap, plain text, or a mouse icon.
enum Piece {
    Cap(std::sync::Arc<egui::Galley>),
    Text(std::sync::Arc<egui::Galley>),
    Icon(&'static str),
}

impl Piece {
    fn width(&self) -> f32 {
        match self {
            Piece::Cap(g) => g.size().x + 10.0,
            Piece::Text(g) => g.size().x,
            Piece::Icon(_) => HINT_ICON,
        }
    }
}

/// The view's hints along its bottom left, keys drawn as key caps and mouse buttons as icons, on a dark translucent frame
/// so they read over any shape. One line: the entries that do not fit are left out (a first entry too long is cut).
fn draw_hint(painter: &egui::Painter, rect: egui::Rect, hints: &[Hint]) {
    let text = egui::Color32::from_gray(200);
    let bright = egui::Color32::from_gray(235);
    let caps = egui::Color32::from_gray(225);
    egui_extras::install_image_loaders(painter.ctx());
    let layout = |s: &str, size: f32, color| painter.layout_no_wrap(s.to_string(), egui::FontId::proportional(size), color);
    // Each entry as pieces, and its width.
    let entries: Vec<(Vec<Piece>, f32)> = hints
        .iter()
        .map(|h| {
            let mut pieces: Vec<Piece> = h
                .keys
                .iter()
                .map(|k| match hint_icon(k) {
                    Some(icon) => Piece::Icon(icon),
                    None if is_cap(k) => Piece::Cap(layout(k, CAP_FONT, caps)),
                    None => Piece::Text(layout(k, CAP_FONT, caps)),
                })
                .collect();
            pieces.push(Piece::Text(layout(&h.label, HINT_FONT, if h.keys.is_empty() { bright } else { text })));
            let width = pieces.iter().map(Piece::width).sum::<f32>() + 4.0 * (pieces.len() - 1) as f32;
            (pieces, width)
        })
        .collect();
    // One line from the bottom left: the entries that fit whole, the rest left out.
    let room = rect.width() - 48.0;
    let mut shown = 0;
    let mut width = 0.0;
    for (_, w) in &entries {
        let next = if shown == 0 { *w } else { width + HINT_GAP + w };
        if next > room {
            break;
        }
        width = next;
        shown += 1;
    }
    if shown == 0 {
        if entries.is_empty() || room <= 0.0 {
            return;
        }
        (shown, width) = (1, room);
    }
    let painter = painter.with_clip_rect(rect.shrink(8.0));
    let size = egui::vec2(width, HINT_ROW);
    let min = rect.left_bottom() + egui::vec2(16.0, -12.0 - HINT_ROW);
    painter.rect_filled(egui::Rect::from_min_size(min, size).expand2(egui::vec2(8.0, 4.0)), 5.0, egui::Color32::from_black_alpha(170));
    let y = min.y + 0.5 * HINT_ROW;
    let mut x = min.x;
    for (pieces, _) in &entries[..shown] {
        for piece in pieces {
            match piece {
                Piece::Cap(galley) => {
                    let key = egui::Rect::from_min_size(egui::pos2(x, y - 8.5), egui::vec2(galley.size().x + 10.0, 17.0));
                    painter.rect(key, 3.0, egui::Color32::from_white_alpha(10), egui::Stroke::new(1.0, egui::Color32::from_gray(140)), egui::StrokeKind::Inside);
                    painter.galley(egui::pos2(x + 5.0, y - galley.size().y / 2.0), galley.clone(), caps);
                }
                Piece::Text(galley) => {
                    painter.galley(egui::pos2(x, y - galley.size().y / 2.0), galley.clone(), text);
                }
                Piece::Icon(name) => {
                    let at = egui::Rect::from_center_size(egui::pos2(x + HINT_ICON / 2.0, y), egui::vec2(HINT_ICON, HINT_ICON));
                    let image = crate::icons::image(name, HINT_ICON, caps);
                    if let Ok(egui::load::TexturePoll::Ready { texture }) = image.load_for_size(painter.ctx(), at.size()) {
                        painter.image(texture.id, at, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), caps);
                    }
                }
            }
            x += piece.width() + 4.0;
        }
        x += HINT_GAP - 4.0;
    }
}

/// The axis view near the orbit `(yaw, pitch)`, when it is within `ALT_SNAP` of one: front, back, the sides, or top and
/// bottom (turned to the nearest quarter, so the view does not spin).
fn snapped_view(yaw: f64, pitch: f64) -> Option<(f64, f64)> {
    use std::f64::consts::FRAC_PI_2;
    let quarter = (yaw / FRAC_PI_2).round() * FRAC_PI_2;
    if pitch.abs() > FRAC_PI_2 - ALT_SNAP {
        // Just short of straight down, as `look_down` does: the camera's right comes from its forward and the world's up.
        return Some((quarter, pitch.signum() * (FRAC_PI_2 - 1e-4)));
    }
    (pitch.abs() < ALT_SNAP && (yaw - quarter).abs() < ALT_SNAP).then_some((quarter, 0.0))
}

/// How close (in radians, 15 degrees) an Alt-orbit comes to an axis view before it snaps to it.
const ALT_SNAP: f64 = 0.26;

/// Where `draw_axis_indicator` puts each axis's letter.
fn axis_letters(rect: egui::Rect, screen: [[f64; 2]; 3]) -> [egui::Pos2; 3] {
    let origin = axis_origin(rect);
    [0, 1, 2].map(|axis| {
        let tip = origin + egui::vec2(screen[axis][0] as f32, -screen[axis][1] as f32) * 30.0;
        let outward = (tip - origin).normalized();
        tip + if outward.is_finite() { outward * 8.0 } else { egui::Vec2::ZERO }
    })
}

// ---- state --------------------------------------------------------------------------------------------------------

/// The grid drawn behind the shapes while the view looks orthographically down an axis.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grid {
    show: bool,
    /// Between major lines and between minor lines, in world units.
    major: f64,
    minor: f64,
}

impl Default for Grid {
    fn default() -> Grid {
        Grid { show: true, major: 1.0, minor: 0.1 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropZone {
    Before,
    Inside,
    After,
}

/// What waits for an answer to "unsaved changes".
#[derive(Clone, Debug)]
enum Pending {
    New,
    Open,
    Path(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Save,
    Discard,
    Cancel,
}

enum Action {
    Select(Vec<usize>),
    /// Add to the selection, or take out of it.
    Toggle(Vec<usize>),
    /// Selects these rows, the first the primary.
    SelectRange(Vec<Vec<usize>>),
    ToggleHidden(Vec<usize>),
    ToggleCollapsed(Vec<usize>),
    /// Move the selected nodes to this layer; one past the last is a new layer.
    ToLayer(usize),
    /// Move a node next to, into, or (onto a shape) together with another; `None` means the end of the top level.
    Drop { from: Vec<usize>, onto: Option<Vec<usize>>, zone: DropZone },
    SetText { path: Vec<usize>, key: &'static str, value: String },
    SwitchLayer(usize),
    /// A node dragged onto a layer of the layer list.
    DropOnLayer { from: Vec<usize>, to: usize },
    Rename { target: Renaming, name: String },
}

/// What a double-click is renaming.
#[derive(Clone, PartialEq)]
enum Renaming {
    Layer(usize),
    Node(Vec<usize>),
}

/// The rows of the outliner from `anchor` to `to`, as shown (rows inside collapsed groups are not shown), `to` (the row clicked, made active) first. Only
/// rows of `to`'s kind: points of a spline, or shapes and groups. Without an anchor in the list, `to` alone.
fn rows_between(rows: &[Row], anchor: Option<&[usize]>, to: &[usize]) -> Vec<Vec<usize>> {
    let find = |path: &[usize]| rows.iter().position(|r| r.path == path);
    let (Some(a), Some(b)) = (anchor.and_then(find), find(to)) else { return vec![to.to_vec()] };
    let is_point = rows[b].is_point;
    let span: Vec<Vec<usize>> = rows[a.min(b)..=a.max(b)].iter().filter(|r| r.is_point == is_point).map(|r| r.path.clone()).collect();
    // The row clicked is the active one.
    let clicked = rows[b].path.clone();
    std::iter::once(clicked.clone()).chain(span.into_iter().filter(|p| *p != clicked)).collect()
}

struct Row {
    path: Vec<usize>,
    depth: usize,
    label: String,
    mode: String,
    brush: Option<String>,
    hidden: bool,
    /// Has children shown under it (a group or a spline).
    is_group: bool,
    is_point: bool,
    is_spline: bool,
    supported: bool,
}

pub struct Composer {
    file: SdfFile,
    path: Option<PathBuf>,
    layer: usize,
    /// The view shows only `layer`, whatever the layers' eyes say. Not part of the document: files, undo and exports ignore it.
    isolate: bool,
    selection: Option<Vec<usize>>,
    /// The layer or node whose name is being typed, and the text so far.
    renaming: Option<(Renaming, String)>,
    collapsed: HashSet<Vec<usize>>,
    last_committed: SdfFile,
    undo: Vec<SdfFile>,
    redo: Vec<SdfFile>,
    modified: bool,
    changed: bool,
    version: u64,
    camera: Camera,
    tool: Tool,
    /// The scale tool shows a bounding box to drag (see `bounding`).
    bounding: bool,
    /// The bounding box of the group at a path, for the version and layer it was measured in.
    group_box: std::cell::RefCell<Option<(u64, usize, Vec<usize>, Option<(V3, V3)>)>>,
    space: Space,
    snap: bool,
    /// Ctrl and Shift as held this frame: coarse and fine snapping steps while dragging.
    snap_keys: (bool, bool),
    /// Draw the shapes in the colours stored in the file.
    show_colors: bool,
    show_patches: bool,
    fields: Option<Arc<Vec<LayerField>>>,
    /// Further selected nodes, in the order they were added; `selection` is the first one and holds the gizmo.
    also: Vec<Vec<usize>>,
    /// Where a Shift-click range in the outliner starts: the node picked last without Shift.
    range_anchor: Option<Vec<usize>>,
    scene_cache: Option<((u64, Vec<Vec<usize>>, usize, Vec<usize>, Option<String>), Arc<GpuScene>)>,
    /// Per layer: drawn as a mesh while it is not the one edited (the grid icon in its row). For this session only.
    /// Per layer: drawn as a mesh while another layer is edited, and the mesh's samples along its longest side.
    mesh_layers: Vec<(bool, usize)>,
    /// The meshes of those layers, by layer index.
    layer_meshes: std::collections::HashMap<usize, LayerMeshEntry>,
    layer_mesh_serial: u64,
    /// `layer_mesh_key` of every layer, and the document version they are of.
    layer_keys: (u64, Vec<u64>),
    scene_serial: u64,
    frame_pending: bool,
    drag: Option<Drag>,
    /// The nodes an array edit changes, as they were when it began.
    array_start: Vec<(Vec<usize>, Node)>,
    pending: Option<Pending>,
    /// Samples along the longest side when exporting a mesh.
    export_samples: usize,
    export_job: Option<std::sync::mpsc::Receiver<String>>,
    /// Where the viewport was drawn last (tests aim the pointer with it).
    last_view: egui::Rect,
    /// The picture is rendered at this fraction of the viewport's pixels (1, 0.5 or 0.25).
    render_scale: f32,
    /// Halve the viewport's resolution while a drag changes it (Preferences > Performance).
    pub fast_drag: bool,
    /// What the viewport drew last frame (see `view::drag_scale`).
    last_look: u64,
    /// The most steps a ray of the viewport may take.
    max_steps: u32,
    /// Ambient occlusion in the viewport (the look menu), and how much.
    occlusion: (bool, f32),
    /// The view is always orthographic (the lighting menu).
    ortho: bool,
    /// Looking down an axis, orthographically, until the view is orbited (an axis letter, or 1 3 7).
    axis_view: bool,
    /// While orbiting with Alt: the view as the drag alone would turn it, which `snapped_view` may hold on an axis view.
    orbit_free: Option<(f64, f64)>,
    /// The grid behind the shapes in an orthographic axis view (the grid menu).
    grid: Grid,
    /// Smooth edges once the view stands still (the quality menu).
    smooth: bool,
    /// Curvature in the viewport: ridges lighter, creases darker (the look menu), and how much.
    curvature: (bool, f32),
    /// The viewport's material and lighting (the app's, shared with the other tabs), as of this frame.
    shading: crate::Shading,
    /// The model drawn beside the composition to model on top of; not part of the document.
    reference: Option<Reference>,
    reference_load: Option<std::sync::mpsc::Receiver<Result<(PathBuf, ReferenceMesh), String>>>,
    /// The placement a restored session asked for, applied when its mesh has loaded.
    reference_settings_pending: Option<ReferenceSettings>,
    reference_serial: u64,
    pub status: String,
    /// The open pie menu.
    pie: Option<crate::pie::Pie<pie_menus::Menu>>,
    /// Place mode: the shape a click in the view adds.
    place: Option<place::Place>,
    /// A press that closed a pie menu (or ended a drag in one): the view ignores the pointer until every button is up.
    pointer_blocked: bool,
    /// The Space menu's Preferences button was clicked; the app opens them and clears this.
    pub wants_preferences: bool,
    /// Where the pointer was when Shift went down with a node selected; moving from there starts a Shift transform.
    shift_anchor: Option<egui::Pos2>,
    /// A Shift transform was kept or cancelled with a click or Escape: the next waits for Shift to be let go.
    shift_spent: bool,
    /// The document before the Shift transform, for cancelling it.
    shift_before: Option<SdfFile>,
}

impl Default for Composer {
    fn default() -> Self {
        let file = blank_file();
        Composer {
            last_committed: file.clone(),
            file,
            path: None,
            layer: 0,
            isolate: false,
            selection: None,
            renaming: None,
            collapsed: HashSet::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            modified: false,
            changed: false,
            version: 0,
            camera: Camera::default(),
            tool: Tool::Move,
            bounding: false,
            group_box: Default::default(),
            array_start: Vec::new(),
            space: Space::Local,
            snap: false,
            snap_keys: (false, false),
            show_colors: true,
            show_patches: false,
            fields: None,
            also: Vec::new(),
            range_anchor: None,
            scene_cache: None,
            mesh_layers: Vec::new(),
            layer_meshes: Default::default(),
            layer_mesh_serial: 0,
            layer_keys: (u64::MAX, Vec::new()),
            scene_serial: 0,
            frame_pending: true,
            drag: None,
            pending: None,
            export_samples: 224,
            export_job: None,
            last_view: egui::Rect::NOTHING,
            render_scale: 1.0,
            fast_drag: true,
            last_look: 0,
            max_steps: DEFAULT_STEPS,
            occlusion: (true, OCCLUSION),
            ortho: false,
            axis_view: false,
            orbit_free: None,
            grid: Grid::default(),
            smooth: true,
            curvature: (true, CURVATURE),
            shading: crate::Shading::default(),
            reference: None,
            reference_load: None,
            reference_settings_pending: None,
            reference_serial: 0,
            status: String::new(),
            pie: None,
            place: None,
            pointer_blocked: false,
            wants_preferences: false,
            shift_anchor: None,
            shift_spent: false,
            shift_before: None,
        }
    }
}

impl Composer {
    fn assembly_index(&self) -> usize {
        self.file.layers.get(self.layer).map_or(0, |layer| layer.assembly)
    }

    fn shapes(&self) -> &[Node] {
        self.file.assemblies.get(self.assembly_index()).map_or(&[], |a| a.shapes.as_slice())
    }

    fn shapes_mut(&mut self) -> Option<&mut Vec<Node>> {
        let index = self.assembly_index();
        self.file.assemblies.get_mut(index).map(|a| &mut a.shapes)
    }

    /// Something in the document changed: redraw, and remember it for undo once the gesture ends.
    fn touch(&mut self) {
        self.changed = true;
        self.modified = true;
        self.version += 1;
        self.fields = None;
    }

    fn replace_document(&mut self, file: SdfFile, path: Option<PathBuf>) {
        self.mesh_layers.clear();
        self.layer_meshes.clear();
        self.last_committed = file.clone();
        self.file = file;
        self.path = path;
        self.layer = 0;
        self.isolate = false;
        self.renaming = None;
        self.select_only(None);
        self.collapsed.clear();
        self.undo.clear();
        self.redo.clear();
        self.modified = false;
        self.changed = false;
        self.version += 1;
        self.fields = None;
        self.frame_pending = true;
    }

    /// Runs `action`, after asking when the composition has unsaved changes.
    fn request(&mut self, action: Pending) {
        if self.modified {
            self.pending = Some(action);
        } else {
            self.run(action);
        }
    }

    fn run(&mut self, action: Pending) {
        match action {
            Pending::New => self.new_document(),
            Pending::Open => self.open(),
            Pending::Path(path) => self.open_path(path),
        }
    }

    /// The document for the app's storage: its JSON, its path and whether it has unsaved changes. None when empty.
    pub fn storage(&self) -> Option<(String, String, bool)> {
        let empty = self.file.assemblies.iter().all(|a| a.shapes.is_empty());
        (!empty || self.path.is_some()).then(|| (self.file.to_json(), self.path.as_ref().map_or(String::new(), |p| p.to_string_lossy().into_owned()), self.modified))
    }

    /// Puts back what `storage` returned.
    pub fn restore(&mut self, json: &str, path: Option<PathBuf>, modified: bool) {
        if let Ok(file) = SdfFile::from_json(json) {
            self.replace_document(file, path);
            self.modified = modified;
        }
    }

    /// Selects a node if it exists.
    pub fn select(&mut self, path: Vec<usize>) {
        if node_at(self.shapes(), &path).is_some() {
            self.select_only(Some(path));
        }
    }

    /// Selects the nodes that exist, in order: the last one is the active one.
    pub fn select_several(&mut self, paths: Vec<Vec<usize>>) {
        self.select_only(None);
        let existing: Vec<Vec<usize>> = paths.into_iter().filter(|p| node_at(self.shapes(), p).is_some()).collect();
        for path in existing {
            self.toggle_selected(path);
        }
    }

    /// Looks orthographically from the positive end of `axis`, as the axis letters do.
    pub fn look_along(&mut self, axis: usize) {
        self.look_down(axis, false);
    }

    /// Makes `path` the whole selection (or selects nothing).
    fn select_only(&mut self, path: Option<Vec<usize>>) {
        self.range_anchor = path.clone();
        self.selection = path;
        self.also.clear();
    }

    /// Adds a node to the selection, or takes it out when it is in already (Ctrl-click). The node added becomes the
    /// active one (the gizmo's, the panel's, and the source for Align); taking out the active one makes the one picked
    /// before it active.
    fn toggle_selected(&mut self, path: Vec<usize>) {
        self.range_anchor = Some(path.clone());
        if self.selection.as_ref() == Some(&path) {
            self.selection = if self.also.is_empty() { None } else { Some(self.also.remove(0)) };
        } else if let Some(at) = self.also.iter().position(|p| *p == path) {
            self.also.remove(at);
        } else if let Some(before) = self.selection.replace(path) {
            self.also.insert(0, before);
        }
    }

    /// The active node of a selection of several (drawn green), the one tools like Align take as their source.
    fn active_of_several(&self) -> Option<&[usize]> {
        self.selection.as_deref().filter(|_| !self.also.is_empty())
    }

    /// Every selected node that exists, the first (the one with the gizmo) first.
    fn selected_paths(&self) -> Vec<Vec<usize>> {
        self.selection.iter().chain(&self.also).filter(|p| node_at(self.shapes(), p).is_some()).cloned().collect()
    }

    fn is_selected(&self, path: &[usize]) -> bool {
        self.selection.as_deref() == Some(path) || self.also.iter().any(|p| p == path)
    }

    /// The file name and an asterisk for unsaved changes, for the window title.
    pub fn title(&self) -> String {
        let name = self.path.as_ref().and_then(|p| p.file_name()).map_or("untitled".to_string(), |n| n.to_string_lossy().into_owned());
        format!("{name}{}", if self.modified { " *" } else { "" })
    }

    /// Frames the selected node: its place in the view and a distance that shows it whole.
    fn frame_selection(&mut self, rect: egui::Rect) {
        let Some(path) = self.selection.clone() else { return };
        if let Some((at, radius)) = self.point_world(&path) {
            let reach = (radius * 3.0).max(0.05);
            self.camera = self.camera.framing(at.map(|v| v - reach), at.map(|v| v + reach));
            return;
        }
        let Some(g) = self.gizmo_geometry(rect) else { return };
        let Some(node) = node_at(self.shapes(), &path) else { return };
        let size = if node.kind == "group" { 1.0 } else { node.scale[0].abs().max(node.scale[1].abs()).max(node.scale[2].abs()) };
        let reach = (size * 0.75 * g.parent.s).max(0.05);
        self.camera = self.camera.framing([g.origin[0] - reach, g.origin[1] - reach, g.origin[2] - reach], [g.origin[0] + reach, g.origin[1] + reach, g.origin[2] + reach]);
    }

    /// Writes the visible layers as an OBJ or PLY mesh (Z up, like SDF Modeler's exports), on a worker thread.
    fn export_mesh(&mut self) {
        if self.export_job.is_some() {
            return;
        }
        let name = self.path.as_ref().and_then(|p| p.file_stem()).map_or("composition".to_string(), |n| n.to_string_lossy().into_owned());
        let Some(path) = rfd::FileDialog::new().add_filter("OBJ", &["obj"]).add_filter("PLY (binary)", &["ply"]).set_file_name(format!("{name}.obj")).save_file() else { return };
        let (file, samples) = (self.file.clone(), self.export_samples);
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let message = match crate::sdf_mesh::raw_mesh_from_file(&file, samples) {
                Ok(mesh) => {
                    let written = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ply")) { mesh.write_ply(&path) } else { mesh.write_obj(&path) };
                    match written {
                        Ok(()) => format!("Exported {} triangles to {}", mesh.triangles.len(), path.display()),
                        Err(e) => format!("Could not write {}: {e}", path.display()),
                    }
                }
                Err(e) => e,
            };
            let _ = sender.send(message);
        });
        self.export_job = Some(receiver);
        self.status = "Exporting the mesh…".into();
    }

    /// The File and Edit menus of the app's menu bar, while this tab is showing.
    pub fn is_modified(&self) -> bool {
        self.modified
    }

    /// Saves to the file it was opened from or saved to last (a dialog when it has none).
    pub fn save_current(&mut self) {
        self.save(false);
    }

    pub fn set_render_quality(&mut self, scale: f32, steps: u32) {
        self.render_scale = if [1.0, 0.5, 0.25].contains(&scale) { scale } else { 1.0 };
        self.max_steps = steps.clamp(32, 600);
    }

    /// Reads a mesh file on a worker thread and shows it beside the composition once it is ready.
    pub fn load_reference(&mut self, path: PathBuf) {
        self.reference_serial += 1;
        let id = self.reference_serial;
        let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        self.status = format!("Loading {name}…");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(ReferenceMesh::load(&path, id).map(|mesh| (path, mesh)));
        });
        self.reference_load = Some(receiver);
    }

    fn set_reference(&mut self, path: PathBuf, mesh: ReferenceMesh) {
        let settings = match self.reference_settings_pending.take() {
            Some(settings) => ReferenceSettings { path: path.clone(), ..settings },
            None => ReferenceSettings { path: path.clone(), ..ReferenceSettings::default() },
        };
        let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        self.status = format!("Reference {name}: {} triangles", mesh.triangle_count());
        self.reference = Some(Reference { settings, mesh: Arc::new(mesh) });
        self.frame_pending = true;
    }

    fn poll_reference(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.reference_load else { return };
        match receiver.try_recv() {
            Ok(Ok((path, mesh))) => {
                self.reference_load = None;
                self.set_reference(path, mesh);
            }
            Ok(Err(message)) => {
                self.reference_load = None;
                self.reference_settings_pending = None;
                self.status = message;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.reference_load = None,
        }
    }

    /// The reference's placement as a string for the session, empty when there is none.
    pub fn reference_storage(&self) -> String {
        self.reference.as_ref().and_then(|r| serde_json::to_string(&r.settings).ok()).unwrap_or_default()
    }

    pub fn restore_reference(&mut self, json: &str) {
        let Ok(settings) = serde_json::from_str::<ReferenceSettings>(json) else { return };
        if settings.path.is_file() {
            let path = settings.path.clone();
            self.reference_settings_pending = Some(settings);
            self.load_reference(path);
        }
    }

    pub fn set_export_samples(&mut self, samples: usize) {
        self.export_samples = samples.clamp(48, 640);
    }

    /// The File and Edit menus while the composer is shown; Edit > Preferences sets `open_prefs`.
    pub fn menus(&mut self, ui: &mut egui::Ui, open_prefs: &mut bool) {
        ui.menu_button("File", |ui| {
            if crate::icons::menu_item(ui, "new", "New", "Ctrl+N").clicked() {
                self.request(Pending::New);
                ui.close();
            }
            if crate::icons::menu_item(ui, "open", "Open…", "Ctrl+O").clicked() {
                self.request(Pending::Open);
                ui.close();
            }
            if crate::icons::menu_item(ui, "save", "Save", "Ctrl+S").clicked() {
                self.save(false);
                ui.close();
            }
            if crate::icons::menu_item(ui, "save_as", "Save as…", "Ctrl+Shift+S").clicked() {
                self.save(true);
                ui.close();
            }
            ui.separator();
            if crate::icons::menu_item_enabled(ui, "export", "Export mesh…", "", self.export_job.is_none()).clicked() {
                self.export_mesh();
                ui.close();
            }
        });
        ui.menu_button("Edit", |ui| {
            if crate::icons::menu_item_enabled(ui, "undo", "Undo", "Ctrl+Z", !self.undo.is_empty()).clicked() {
                self.undo();
                ui.close();
            }
            if crate::icons::menu_item_enabled(ui, "redo", "Redo", "Ctrl+Y", !self.redo.is_empty()).clicked() {
                self.redo();
                ui.close();
            }
            ui.separator();
            if crate::icons::menu_item(ui, "settings", "Preferences…", "").clicked() {
                *open_prefs = true;
                ui.close();
            }
        });
    }

    fn new_document(&mut self) {
        self.replace_document(blank_file(), None);
        self.status = "New composition".into();
    }

    fn open(&mut self) {
        let Some(path) = crate::library::dialog(crate::library::Kind::Sdf, rfd::FileDialog::new().add_filter("SDF Modeler file", &["sdf"])).pick_file() else { return };
        self.open_path(path);
    }

    pub fn open_path(&mut self, path: PathBuf) {
        match SdfFile::load(&path) {
            Ok(file) => {
                self.status = format!("Opened {}", path.display());
                self.replace_document(file, Some(path));
            }
            Err(e) => self.status = e,
        }
    }

    fn save(&mut self, ask: bool) {
        let path = match (&self.path, ask) {
            (Some(path), false) => path.clone(),
            _ => {
                let name = self.path.as_ref().and_then(|p| p.file_name()).map_or("composition.sdf".to_string(), |n| n.to_string_lossy().into_owned());
                match crate::library::dialog(crate::library::Kind::Sdf, rfd::FileDialog::new().add_filter("SDF Modeler file", &["sdf"]).set_file_name(name)).save_file() {
                    Some(path) => path,
                    None => return,
                }
            }
        };
        match self.file.save(&path) {
            Ok(()) => {
                self.status = format!("Saved {}", path.display());
                crate::library::request_thumbnail(&path);
                self.path = Some(path);
                self.modified = false;
            }
            Err(e) => self.status = e,
        }
    }

    /// Opens `path` (asking about unsaved changes first).
    pub fn open_request(&mut self, path: PathBuf) {
        self.request(Pending::Path(path));
    }

    /// Adds the visible layers of another file to this composition, each as a group that keeps the layer's placement.
    pub fn insert_file(&mut self, path: &std::path::Path) -> Result<(), String> {
        let file = SdfFile::load(path)?;
        let mut groups = Vec::new();
        for layer in file.layers.iter().filter(|l| !l.hidden) {
            let Some(assembly) = file.assemblies.get(layer.assembly) else { continue };
            let mut group = new_group();
            group.name = layer.name.clone();
            group.position = layer.position;
            group.rotation = layer.rotation;
            group.scale = [layer.scale[0]; 3];
            group.children = Some(assembly.shapes.clone());
            groups.push(group);
        }
        if groups.is_empty() {
            return Err("that file has nothing visible to add".into());
        }
        let name = path.file_stem().map_or_else(|| "Inserted".to_string(), |n| n.to_string_lossy().into_owned());
        let node = if groups.len() == 1 {
            let mut only = groups.remove(0);
            only.name = name;
            only
        } else {
            let mut outer = new_group();
            outer.name = name;
            outer.children = Some(groups);
            outer
        };
        self.add_node(node);
        self.status = format!("Added {}", path.display());
        Ok(())
    }

    fn commit_if_settled(&mut self, pointer_down: bool) {
        if !self.changed || pointer_down {
            return;
        }
        self.changed = false;
        if self.file == self.last_committed {
            return;
        }
        self.undo.push(std::mem::replace(&mut self.last_committed, self.file.clone()));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn undo(&mut self) {
        if self.changed {
            self.commit_if_settled(false);
        }
        let Some(previous) = self.undo.pop() else { return };
        self.redo.push(std::mem::replace(&mut self.file, previous));
        self.after_history_move();
    }

    fn redo(&mut self) {
        let Some(next) = self.redo.pop() else { return };
        self.undo.push(std::mem::replace(&mut self.file, next));
        self.after_history_move();
    }

    fn after_history_move(&mut self) {
        self.last_committed = self.file.clone();
        self.layer = self.layer.min(self.file.layers.len().saturating_sub(1));
        self.modified = true;
        self.version += 1;
        self.fields = None;
        if self.selection.as_ref().is_some_and(|path| node_at(self.shapes(), path).is_none()) {
            self.select_only(None);
        }
    }

    // ---- tree edits ----

    fn add_node(&mut self, node: Node) {
        let selection = self.selection.clone();
        let target = match &selection {
            Some(path) => match node_at(self.shapes(), path) {
                Some(selected) if selected.kind == "group" => Some((path.clone(), None)),
                // A new shape goes after the spline, not among its points.
                Some(selected) if is_point(selected) && path.len() >= 2 => Some((path[..path.len() - 2].to_vec(), Some(path[path.len() - 2] + 1))),
                Some(_) => Some((path[..path.len() - 1].to_vec(), Some(path[path.len() - 1] + 1))),
                None => None,
            },
            None => None,
        };
        let (parent, at) = target.unwrap_or((Vec::new(), None));
        let Some(shapes) = self.shapes_mut() else { return };
        let Some(list) = siblings_mut(shapes, &parent) else { return };
        let index = at.unwrap_or(list.len()).min(list.len());
        list.insert(index, node);
        let mut path = parent;
        path.push(index);
        self.select_only(Some(path));
        self.touch();
    }

    /// Adds a control point to the selected spline: after the selected point (halfway to the next one, or past the
    /// last one), or at the end of the selected spline.
    fn add_point(&mut self) {
        let Some(path) = self.selection.clone() else { return };
        let Some(selected) = node_at(self.shapes(), &path) else { return };
        let (spline_path, after) = if is_point(selected) {
            (path[..path.len() - 1].to_vec(), Some(path[path.len() - 1]))
        } else if selected.kind == "spline" {
            (path.clone(), None)
        } else {
            return;
        };
        let Some(spline) = node_at(self.shapes(), &spline_path) else { return };
        let points = spline.children();
        if points.is_empty() {
            return;
        }
        let at = after.unwrap_or(points.len() - 1);
        let point = if at + 1 < points.len() {
            let (a, b) = (&points[at], &points[at + 1]);
            new_control_point([0, 1, 2].map(|k| 0.5 * (a.position[k] + b.position[k])), 0.5 * (a.scale[0].abs() + b.scale[0].abs()))
        } else {
            let last = &points[at];
            let step = if at > 0 { [0, 1, 2].map(|k| last.position[k] - points[at - 1].position[k]) } else { [0.5, 0.0, 0.0] };
            new_control_point([0, 1, 2].map(|k| last.position[k] + step[k]), last.scale[0].abs())
        };
        let Some(shapes) = self.shapes_mut() else { return };
        let Some(list) = node_at_mut(shapes, &spline_path).and_then(|s| s.children.as_mut()) else { return };
        let index = (at + 1).min(list.len());
        list.insert(index, point);
        let mut new_path = spline_path;
        new_path.push(index);
        self.select_only(Some(new_path));
        self.touch();
    }

    /// A spline keeps at least two points: deleting one of the last two is refused.
    fn is_last_points(&self, path: &[usize]) -> bool {
        node_at(self.shapes(), path).is_some_and(is_point) && node_at(self.shapes(), &path[..path.len() - 1]).is_some_and(|s| s.children().len() <= 2)
    }

    fn delete_selected(&mut self) {
        let mut paths = self.selected_paths();
        if paths.len() > 1 {
            // Later paths first, so removing one leaves the paths still to remove where they were.
            paths.sort_by(|a, b| b.cmp(a));
            let mut kept_points = false;
            for path in paths {
                if self.is_last_points(&path) {
                    kept_points = true;
                    continue;
                }
                let (index, parent) = (path[path.len() - 1], path[..path.len() - 1].to_vec());
                if let Some(list) = self.shapes_mut().and_then(|shapes| siblings_mut(shapes, &parent))
                    && index < list.len()
                {
                    list.remove(index);
                }
            }
            if kept_points {
                self.status = "A spline keeps at least two points: some points were not deleted.".into();
            }
            self.select_only(None);
            self.touch();
            return;
        }
        let Some(path) = self.selection.clone() else { return };
        if self.is_last_points(&path) {
            self.status = "A spline needs at least two points: delete the spline instead.".into();
            return;
        }
        let (index, parent) = (path[path.len() - 1], path[..path.len() - 1].to_vec());
        let Some(shapes) = self.shapes_mut() else { return };
        let Some(list) = siblings_mut(shapes, &parent) else { return };
        if index < list.len() {
            list.remove(index);
        }
        // The shape above the deleted one, so a run of deletes can walk up the stack; the first of a list selects the
        // one that took its place, and an emptied group selects the group.
        let remaining = list.len();
        let mut next = parent;
        if index > 0 {
            next.push(index - 1);
            self.select_only(Some(next));
        } else if remaining > 0 {
            next.push(0);
            self.select_only(Some(next));
        } else if next.is_empty() {
            self.select_only(None);
        } else {
            self.select_only(Some(next));
        }
        self.touch();
    }

    /// Hides the selected nodes, or shows them when all of them are hidden already.
    fn toggle_selected_hidden(&mut self) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        let hide = paths.iter().any(|p| node_at(self.shapes(), p).is_some_and(|n| !n.hidden));
        for path in &paths {
            if let Some(node) = self.shapes_mut().and_then(|shapes| node_at_mut(shapes, path)) {
                node.hidden = hide;
            }
        }
        self.touch();
    }

    /// Shows every hidden node of the active layer, inside groups too.
    fn show_all(&mut self) {
        fn walk(nodes: &mut [Node]) -> bool {
            nodes.iter_mut().fold(false, |any, n| std::mem::take(&mut n.hidden) | n.children.as_mut().is_some_and(|c| walk(c)) | any)
        }
        if self.shapes_mut().is_some_and(|shapes| walk(shapes)) {
            self.touch();
        }
    }

    fn duplicate_selected(&mut self) {
        let Some(path) = self.selection.clone() else { return };
        let Some(copy) = node_at(self.shapes(), &path).cloned() else { return };
        let (index, parent) = (path[path.len() - 1], path[..path.len() - 1].to_vec());
        let Some(shapes) = self.shapes_mut() else { return };
        let Some(list) = siblings_mut(shapes, &parent) else { return };
        list.insert(index + 1, copy);
        let mut new_path = parent;
        new_path.push(index + 1);
        self.select_only(Some(new_path));
        self.touch();
    }

    fn move_selected(&mut self, down: bool) {
        let Some(path) = self.selection.clone() else { return };
        let (index, parent) = (path[path.len() - 1], path[..path.len() - 1].to_vec());
        let Some(shapes) = self.shapes_mut() else { return };
        let Some(list) = siblings_mut(shapes, &parent) else { return };
        let target = if down { index + 1 } else { index.wrapping_sub(1) };
        if target >= list.len() {
            return;
        }
        list.swap(index, target);
        let mut new_path = parent;
        new_path.push(target);
        self.select_only(Some(new_path));
        self.touch();
    }

    fn group_selected(&mut self) {
        let Some(path) = self.selection.clone() else { return };
        if node_at(self.shapes(), &path).is_some_and(is_point) {
            return;
        }
        let (index, parent) = (path[path.len() - 1], path[..path.len() - 1].to_vec());
        let Some(shapes) = self.shapes_mut() else { return };
        let Some(list) = siblings_mut(shapes, &parent) else { return };
        if index >= list.len() {
            return;
        }
        let inner = list.remove(index);
        list.insert(index, group_around(vec![inner]));
        let mut new_path = parent;
        new_path.push(index);
        new_path.push(0);
        self.select_only(Some(new_path));
        self.touch();
    }

    /// Moves a node by drag and drop. `onto` is the row it was dropped on; dropping on a shape's middle wraps both in a
    /// new group.
    fn move_node(&mut self, from: &[usize], onto: Option<&[usize]>, zone: DropZone) {
        if from.is_empty() || onto.is_some_and(|o| o == from || o.starts_with(from)) {
            return;
        }
        let Some(node) = node_at(self.shapes(), from).cloned() else { return };
        let (from_index, from_parent) = (from[from.len() - 1], from[..from.len() - 1].to_vec());
        // Points only change places within their own spline, and nothing else moves in among them.
        let onto_point = onto.is_some_and(|o| node_at(self.shapes(), o).is_some_and(is_point));
        if is_point(&node) || onto_point {
            let same_spline = onto.is_some_and(|o| o.len() == from.len() && o[..o.len() - 1] == from_parent[..]);
            if !(is_point(&node) && onto_point && same_spline && zone != DropZone::Inside) {
                return;
            }
        }
        // Where the target sits once the dragged node is out of the tree.
        let onto: Option<Vec<usize>> = onto.map(|target| {
            let mut target = target.to_vec();
            let depth = from.len() - 1;
            if target.len() > depth && target[..depth] == from[..depth] && target[depth] > from_index {
                target[depth] -= 1;
            }
            target
        });
        let Some(shapes) = self.shapes_mut() else { return };
        {
            let Some(list) = siblings_mut(shapes, &from_parent) else { return };
            if from_index >= list.len() {
                return;
            }
            list.remove(from_index);
        }
        let new_path = match onto {
            None => {
                shapes.push(node);
                vec![shapes.len() - 1]
            }
            Some(target) => {
                let (index, parent) = (target[target.len() - 1], target[..target.len() - 1].to_vec());
                let target_is_group = node_at(shapes, &target).is_some_and(|n| n.kind == "group");
                match zone {
                    DropZone::Inside if target_is_group => {
                        let Some(group) = node_at_mut(shapes, &target) else { return };
                        let children = group.children.get_or_insert_with(Vec::new);
                        children.push(node);
                        let mut path = target;
                        path.push(children.len() - 1);
                        path
                    }
                    DropZone::Inside => {
                        let Some(list) = siblings_mut(shapes, &parent) else { return };
                        if index >= list.len() {
                            return;
                        }
                        let existing = list.remove(index);
                        list.insert(index, group_around(vec![existing, node]));
                        let mut path = parent;
                        path.push(index);
                        path.push(1);
                        path
                    }
                    DropZone::Before | DropZone::After => {
                        let Some(list) = siblings_mut(shapes, &parent) else { return };
                        let at = (if zone == DropZone::After { index + 1 } else { index }).min(list.len());
                        list.insert(at, node);
                        let mut path = parent;
                        path.push(at);
                        path
                    }
                }
            }
        };
        self.select_only(Some(new_path));
        self.touch();
    }

    /// A layer's own placement in the scene.
    fn layer_frame(&self, index: usize) -> Xf {
        match self.file.layers.get(index) {
            Some(layer) => Xf { t: layer.position, r: euler_matrix(layer.rotation), s: if layer.scale[0] == 0.0 { 1.0 } else { layer.scale[0] } },
            None => Xf { t: [0.0; 3], r: IDENTITY, s: 1.0 },
        }
    }

    /// Whether the selection can go to layer `to`: not a spline's points, and not a layer showing the same shapes.
    fn can_move_to(&self, to: usize) -> bool {
        self.file.layers.get(to).is_none_or(|l| l.assembly != self.assembly_index())
            && self.selected_paths().iter().any(|p| node_at(self.shapes(), p).is_some_and(|n| !is_point(n)))
    }

    /// Moves the selected nodes to the end of layer `to` (a new layer when there is no such one), each staying where it
    /// is in the scene, and goes there with them selected. Where the two places differ (a placed layer, or a node inside
    /// groups) the node comes wrapped in a group that holds the difference and combines the way the node did.
    fn move_to_layer(&mut self, to: usize) {
        if !self.can_move_to(to) {
            return;
        }
        let mut paths = self.selected_paths();
        paths.retain(|p| node_at(self.shapes(), p).is_some_and(|n| !is_point(n)));
        // What is inside another selected node goes with that one.
        let all = paths.clone();
        paths.retain(|p| !all.iter().any(|o| o.len() < p.len() && p.starts_with(o)));
        paths.sort();
        let to = to.min(self.file.layers.len());
        let target = self.layer_frame(to);
        let back = transpose(&target.r);
        let inverse = Xf { t: rotate(&back, target.t).map(|v| -v / target.s), r: back, s: 1.0 / target.s };
        let moved: Vec<Node> = paths.iter().filter_map(|path| {
            let node = node_at(self.shapes(), path)?.clone();
            Some(placed(node, &compose(&inverse, &self.parent_frame(path))))
        }).collect();
        // Later paths first, so removing one leaves the paths still to remove where they were.
        for path in paths.iter().rev() {
            let (index, parent) = (path[path.len() - 1], &path[..path.len() - 1]);
            if let Some(list) = self.shapes_mut().and_then(|shapes| siblings_mut(shapes, parent)) {
                list.remove(index);
            }
        }
        if to == self.file.layers.len() {
            self.add_layer();
        }
        self.layer = to;
        self.select_only(None);
        let count = moved.len();
        let Some(shapes) = self.shapes_mut() else { return };
        let first = shapes.len();
        shapes.extend(moved);
        let last = shapes.len();
        (first..last).for_each(|i| self.toggle_selected(vec![i]));
        self.status = format!("Moved {count} to {}", self.file.layers[to].name);
        self.touch();
    }

    /// The entries of a "move to layer" menu.
    fn layer_menu(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        for (i, layer) in self.file.layers.iter().enumerate() {
            if i != self.layer && ui.add_enabled(layer.assembly != self.assembly_index(), egui::Button::new(&layer.name)).clicked() {
                actions.push(Action::ToLayer(i));
            }
        }
        if ui.button("New layer").clicked() {
            actions.push(Action::ToLayer(self.file.layers.len()));
        }
    }

    fn add_layer(&mut self) {
        self.file.assemblies.push(Assembly { resolution: 6, shapes: Vec::new(), extra: Map::new() });
        let assembly = self.file.assemblies.len() - 1;
        let name = format!("Layer {}", self.file.layers.len() + 1);
        self.file.layers.push(new_layer(&name, assembly));
        self.layer = self.file.layers.len() - 1;
        self.select_only(None);
        self.touch();
    }

    fn delete_layer(&mut self) {
        if self.file.layers.len() <= 1 {
            return;
        }
        let removed = self.file.layers.remove(self.layer);
        if self.layer < self.mesh_layers.len() {
            self.mesh_layers.remove(self.layer);
        }
        // Built for layer numbers that have moved: built again.
        self.layer_meshes.clear();
        if !self.file.layers.iter().any(|l| l.assembly == removed.assembly) {
            self.file.assemblies.remove(removed.assembly);
            for layer in &mut self.file.layers {
                if layer.assembly > removed.assembly {
                    layer.assembly -= 1;
                }
            }
        }
        self.layer = self.layer.min(self.file.layers.len() - 1);
        self.select_only(None);
        self.touch();
    }

    // ---- derived data ----

    /// The layers of `file` as the view shows them: with `isolate`, only the active one.
    fn view_fields(&self, file: &SdfFile) -> Vec<LayerField> {
        let mut fields = layer_fields(file);
        if self.isolate {
            for (i, field) in fields.iter_mut().enumerate() {
                field.hidden = i != self.layer;
            }
        }
        fields
    }

    fn toggle_isolate(&mut self) {
        self.isolate = !self.isolate;
        self.fields = None;
        self.version += 1;
    }

    fn fields(&mut self) -> Arc<Vec<LayerField>> {
        if self.fields.is_none() {
            self.fields = Some(Arc::new(self.view_fields(&self.file)));
        }
        self.fields.clone().unwrap()
    }

    /// What a layer's mesh is built from (its placement and its assembly's tree), hashed once per document version.
    fn layer_mesh_key(&self, layer: usize) -> u64 {
        self.layer_keys.1.get(layer).copied().unwrap_or(0) ^ self.mesh_samples(layer) as u64
    }

    fn mesh_samples(&self, layer: usize) -> usize {
        self.mesh_layers.get(layer).map_or(crate::composer_layer_mesh::SAMPLES, |m| m.1)
    }

    /// A layer's mesh settings, made when first changed.
    fn mesh_setting(&mut self, layer: usize) -> &mut (bool, usize) {
        if self.mesh_layers.len() <= layer {
            self.mesh_layers.resize(layer + 1, (false, crate::composer_layer_mesh::SAMPLES));
        }
        &mut self.mesh_layers[layer]
    }

    fn refresh_layer_keys(&mut self) {
        use std::hash::{Hash, Hasher};
        if self.layer_keys.0 == self.version {
            return;
        }
        let keys = self.file.layers.iter().map(|l| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            serde_json::to_string(l).unwrap_or_default().hash(&mut h);
            self.file.assemblies.get(l.assembly).map(|a| serde_json::to_string(a).unwrap_or_default()).hash(&mut h);
            h.finish()
        });
        self.layer_keys = (self.version, keys.collect());
    }

    /// The layers that should be drawn as meshes now: switched to it, shown, and not the one edited.
    fn mesh_wanted(&self, layer: usize) -> bool {
        self.mesh_layers.get(layer).is_some_and(|m| m.0) && layer != self.layer && !self.isolate && self.file.layers.get(layer).is_some_and(|l| !l.hidden)
    }

    /// Starts building the meshes the layers drawn as meshes need, and takes in those that are done. A layer is marched
    /// until its mesh (of what it is now) is ready.
    fn update_layer_meshes(&mut self, ctx: &egui::Context) {
        self.refresh_layer_keys();
        let mut done = false;
        for entry in self.layer_meshes.values_mut() {
            if let Some((key, receiver)) = &entry.job {
                match receiver.try_recv() {
                    Ok(Ok(mesh)) => {
                        (entry.key, entry.mesh, entry.job) = (*key, Some(Arc::new(mesh)), None);
                        done = true;
                    }
                    Ok(Err(e)) => {
                        self.status = format!("No mesh for a layer: {e}");
                        entry.job = None;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => entry.job = None,
                }
            }
        }
        if done {
            ctx.request_repaint();
        }
        self.layer_meshes.retain(|&layer, _| layer < self.file.layers.len() && self.mesh_layers.get(layer).is_some_and(|m| m.0));
        let fields = self.fields();
        for layer in 0..self.file.layers.len() {
            if !self.mesh_wanted(layer) {
                continue;
            }
            let key = self.layer_mesh_key(layer);
            let samples = self.mesh_samples(layer);
            let entry = self.layer_meshes.entry(layer).or_default();
            if (entry.mesh.is_some() && entry.key == key) || entry.job.as_ref().is_some_and(|(k, _)| *k == key) {
                continue;
            }
            let (Some(field), Some(shapes)) = (fields.get(layer).cloned(), self.file.assemblies.get(self.file.layers[layer].assembly).map(|a| a.shapes.clone())) else { continue };
            self.layer_mesh_serial += 1;
            let id = self.layer_mesh_serial;
            let (sender, receiver) = std::sync::mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = sender.send(crate::composer_layer_mesh::build(&field, &shapes, samples, id, &|| false));
                ctx.request_repaint();
            });
            entry.job = Some((key, receiver));
        }
    }

    /// The layers drawn as meshes this frame (their meshes are of what they are now), in layer order.
    fn meshed_layers(&self) -> Vec<usize> {
        (0..self.file.layers.len())
            .filter(|&layer| self.mesh_wanted(layer) && self.layer_meshes.get(&layer).is_some_and(|e| e.mesh.is_some() && e.key == self.layer_mesh_key(layer)))
            .collect()
    }

    /// The shape tree flattened for the GPU, rebuilt when the document or the selection changed. Layers drawn as meshes
    /// are left out of it.
    fn scene(&mut self) -> Arc<GpuScene> {
        let ghost = self.place_ghost();
        let ghost_key = ghost.as_ref().map(|(layer, node)| format!("{layer}{}", serde_json::to_string(node).unwrap_or_default()));
        let key = (self.version, self.selected_paths(), self.layer, self.meshed_layers(), ghost_key);
        let mut marked = key.1.clone();
        if let Some((cached, scene)) = &self.scene_cache
            && *cached == key
        {
            return scene.clone();
        }
        let mut fields = self.fields();
        // The shape being placed is drawn (marked) as if it were in its layer, but is not in the document.
        if let Some((layer, node)) = ghost {
            let mut file = self.file.clone();
            if let Some(shapes) = file.layers.get(layer).and_then(|l| file.assemblies.get_mut(l.assembly)).map(|a| &mut a.shapes) {
                shapes.push(node);
                marked = if layer == self.layer { vec![vec![shapes.len() - 1]] } else { Vec::new() };
            }
            fields = Arc::new(self.view_fields(&file));
        }
        if !key.3.is_empty() {
            let mut marched = (*fields).clone();
            for &layer in &key.3 {
                if let Some(f) = marched.get_mut(layer) {
                    f.hidden = true;
                }
            }
            fields = Arc::new(marched);
        }
        let mut scene = file_scene_marked_culled(&fields, self.layer, &marked);
        if scene.ops.len() > crate::composer_gpu::MAX_OPS {
            // The bounds tests do not fit: draw without them.
            scene = file_scene_marked(&fields, self.layer, &marked);
        }
        let scene = Arc::new(scene);
        self.scene_serial += 1;
        self.scene_cache = Some((key, scene.clone()));
        scene
    }

    fn parent_frame(&self, path: &[usize]) -> Xf {
        // The layer's own placement comes first: the scene is drawn in the file's coordinates.
        let mut frame = self.layer_frame(self.layer);
        let mut nodes = self.shapes();
        for &index in &path[..path.len().saturating_sub(1)] {
            let Some(node) = nodes.get(index) else { break };
            frame = compose(&frame, &group_frame(node));
            nodes = node.children();
        }
        frame
    }

    /// Where a node sits in the view's world.
    fn world_of(&self, path: &[usize]) -> Option<V3> {
        let node = node_at(self.shapes(), path)?;
        if is_point(node) {
            return self.point_world(path).map(|(at, _)| at);
        }
        Some(apply(&self.parent_frame(path), node.position))
    }

    /// How a node is turned in the view's world (not for spline points, which have no turn of their own).
    fn world_rotation(&self, path: &[usize]) -> Option<M3> {
        let node = node_at(self.shapes(), path).filter(|n| !is_point(n))?;
        Some(mat_mul(&self.parent_frame(path).r, &euler_matrix(node.rotation)))
    }

    /// Moves or turns every selected node to match the active (green) one, in the world: `part` is "position" or
    /// "rotation", whole or with an axis ("position x"). A rotation axis is the world turn's Euler angle about it. Nodes
    /// inside the active one, or holding it, are left as they are.
    pub(super) fn align_to_active(&mut self, part: &str) {
        let paths = self.selected_paths();
        let Some((source, targets)) = paths.split_first() else { return };
        let axis = match part.rsplit(' ').next() {
            Some("x") => Some(0),
            Some("y") => Some(1),
            Some("z") => Some(2),
            _ => None,
        };
        let moving = part.starts_with("position");
        let (Some(source_at), source_turn) = (self.world_of(source), self.world_rotation(source)) else { return };
        let mut changes: Vec<(Vec<usize>, V3, bool)> = Vec::new();
        for path in targets.iter().filter(|p| !p.starts_with(source) && !source.starts_with(p)) {
            if moving {
                let Some(mut at) = self.world_of(path) else { continue };
                match axis {
                    Some(a) => at[a] = source_at[a],
                    None => at = source_at,
                }
                if let Some(position) = self.position_for_world(path, at) {
                    changes.push((path.clone(), position, true));
                }
            } else {
                let (Some(wanted), Some(own)) = (source_turn, self.world_rotation(path)) else { continue };
                let world = match axis {
                    Some(a) => {
                        let mut angles = euler_from_matrix(&own);
                        angles[a] = euler_from_matrix(&wanted)[a];
                        euler_matrix(angles)
                    }
                    None => wanted,
                };
                let local = mat_mul(&transpose(&self.parent_frame(path).r), &world);
                changes.push((path.clone(), euler_from_matrix(&local), false));
            }
        }
        let assembly = self.assembly_index();
        let mut changed = false;
        for (path, value, is_position) in changes {
            let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) else { continue };
            let slot = if is_position { &mut node.position } else { &mut node.rotation };
            if (0..3).any(|k| (slot[k] - value[k]).abs() > 1e-12) {
                *slot = value;
                changed = true;
            }
        }
        if changed {
            self.touch();
        }
    }

    /// The position in its own parent's frame that puts a node at `world`.
    fn position_for_world(&self, path: &[usize], world: V3) -> Option<V3> {
        let node = node_at(self.shapes(), path)?;
        let into = |xf: &Xf, w: V3| into_frame(&xf.r, [0, 1, 2].map(|k| w[k] - xf.t[k])).map(|v| v / if xf.s.abs() < 1e-12 { 1.0 } else { xf.s });
        if is_point(node) {
            let (outer, t, r, s) = self.point_frame(path)?;
            let in_parent = into(&outer, world);
            let in_spline = into_frame(&r, [0, 1, 2].map(|k| in_parent[k] - t[k]));
            return Some([0, 1, 2].map(|k| in_spline[k] / if s[k].abs() < 1e-12 { 1.0 } else { s[k] }));
        }
        Some(into(&self.parent_frame(path), world))
    }

    /// The selected nodes other than the one with the gizmo, as they are now; a node inside another selected node is
    /// left out, as it moves with that one.
    fn followers(&self) -> Vec<Follower> {
        let all = self.selected_paths();
        all.iter()
            .skip(1)
            .filter(|path| !all.iter().any(|other| other.len() < path.len() && path.starts_with(other)))
            .filter_map(|path| {
                let node = node_at(self.shapes(), path)?;
                Some(Follower { path: path.clone(), rotation: node.rotation, scale: node.scale, world: self.world_of(path)? })
            })
            .collect()
    }

    /// Moves, turns and scales the followers of a drag the way the dragged node moved, turned and scaled, about the
    /// place it started from, so the selection keeps its shape.
    fn follow(&mut self, drag: &Drag) {
        if drag.others.is_empty() {
            return;
        }
        let Some(path) = self.selection.clone() else { return };
        let Some(node) = node_at(self.shapes(), &path).cloned() else { return };
        let Some(now) = self.world_of(&path) else { return };
        let g = &drag.geometry;
        let point_ring = drag.axis == POINT_SIZE;
        // The turn in the world, and the stretch along the dragged node's axes as they were when the drag began.
        let (turn, factors, axes) = if is_point(&node) {
            let f = node.scale[0].abs() / drag.start_scale[0].abs().max(1e-9);
            (IDENTITY, [f; 3], IDENTITY)
        } else {
            let p = g.parent.r;
            let r0 = drag.start_rotation;
            let r1 = euler_matrix(node.rotation);
            let turn = mat_mul(&mat_mul(&p, &mat_mul(&r1, &transpose(&r0))), &transpose(&p));
            let factors = [0, 1, 2].map(|k| node.scale[k].abs() / drag.start_scale[k].abs().max(1e-9));
            let axes = [0, 1, 2].map(|k| rotate(&p, column(&r0, k)));
            (turn, factors, [[axes[0][0], axes[1][0], axes[2][0]], [axes[0][1], axes[1][1], axes[2][1]], [axes[0][2], axes[1][2], axes[2][2]]])
        };
        let uniform = (factors[0] * factors[1] * factors[2]).cbrt();
        for follower in &drag.others {
            let Some(target) = node_at(self.shapes(), &follower.path) else { continue };
            let follower_is_point = is_point(target);
            let frame = self.parent_frame(&follower.path).r;
            let position = if point_ring {
                None
            } else {
                let offset = [0, 1, 2].map(|k| follower.world[k] - g.origin[k]);
                let mut stretched = [0.0; 3];
                for k in 0..3 {
                    let axis = column(&axes, k);
                    let along = dot(offset, axis) * factors[k];
                    for i in 0..3 {
                        stretched[i] += along * axis[i];
                    }
                }
                let turned = rotate(&turn, stretched);
                self.position_for_world(&follower.path, [0, 1, 2].map(|k| now[k] + turned[k]))
            };
            let assembly = self.assembly_index();
            let Some(target) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &follower.path)) else { continue };
            if let Some(position) = position {
                target.position = position;
            }
            if follower_is_point {
                let size = (follower.scale[0].abs() * uniform).max(0.001);
                target.scale = [size; 3];
            } else if !point_ring {
                let start = euler_matrix(follower.rotation);
                let local_turn = mat_mul(&mat_mul(&transpose(&frame), &turn), &frame);
                target.rotation = euler_from_matrix(&mat_mul(&local_turn, &start));
                target.scale = [0, 1, 2].map(|k| (follower.scale[k].abs() * factors[k]).max(0.001) * follower.scale[k].signum());
            }
        }
        self.touch();
    }

    /// The frame a control point's position is in: its spline's parent frame, then the spline's position, rotation
    /// and scale per axis (as `sdf_model::spline_rows` reads them).
    fn point_frame(&self, point_path: &[usize]) -> Option<(Xf, V3, M3, V3)> {
        let spline_path = point_path.get(..point_path.len().checked_sub(1)?)?;
        let spline = node_at(self.shapes(), spline_path)?;
        (spline.kind == "spline").then(|| (self.parent_frame(spline_path), spline.position, euler_matrix(spline.rotation), spline.scale))
    }

    /// Where a control point sits in the view's world, and its radius there.
    fn point_world(&self, point_path: &[usize]) -> Option<(V3, f64)> {
        let (outer, t, r, s) = self.point_frame(point_path)?;
        let point = node_at(self.shapes(), point_path)?;
        let turned = rotate(&r, [0, 1, 2].map(|k| point.position[k] * s[k]));
        let in_parent = [0, 1, 2].map(|k| t[k] + turned[k]);
        Some((apply(&outer, in_parent), 0.5 * point.scale[0].abs() * s[0].abs() * outer.s.abs()))
    }

    /// The control points that show handles (those of each selected spline, and of each spline with a selected point):
    /// each point's path, its place in the view and its ring's radius in pixels.
    fn point_handles(&self, size: egui::Vec2) -> Vec<(Vec<usize>, egui::Pos2, f32)> {
        let mut splines: Vec<Vec<usize>> = Vec::new();
        for path in self.selected_paths() {
            let Some(node) = node_at(self.shapes(), &path) else { continue };
            let spline_path = if node.kind == "spline" {
                path.clone()
            } else if is_point(node) {
                path[..path.len() - 1].to_vec()
            } else {
                continue;
            };
            if !splines.contains(&spline_path) {
                splines.push(spline_path);
            }
        }
        let mut out = Vec::new();
        for spline_path in splines {
            self.spline_handles(&spline_path, size, &mut out);
        }
        out
    }

    fn spline_handles(&self, spline_path: &[usize], size: egui::Vec2, out: &mut Vec<(Vec<usize>, egui::Pos2, f32)>) {
        let Some(spline) = node_at(self.shapes(), spline_path) else { return };
        for (index, point) in spline.children().iter().enumerate() {
            if !is_point(point) || point.hidden {
                continue;
            }
            let mut point_path = spline_path.to_vec();
            point_path.push(index);
            let Some((world, radius)) = self.point_world(&point_path) else { continue };
            let Some(at) = self.camera.project(world, [size.x, size.y]) else { continue };
            let ring = (radius / self.camera.units_per_pixel(world, size.y)) as f32;
            out.push((point_path, egui::pos2(at[0], at[1]), ring.max(POINT_RING_MIN)));
        }
    }

    /// What the pointer is over among the point handles (`pointer` is relative to the view).
    fn hit_point(&self, handles: &[(Vec<usize>, egui::Pos2, f32)], pointer: egui::Vec2) -> Option<PointHit> {
        let p = egui::pos2(pointer.x, pointer.y);
        let primary = self.selection.as_ref();
        for (path, at, ring) in handles {
            let d = (p - *at).length();
            if self.is_selected(path) && d < POINT_DOT_REACH {
                return Some(PointHit::Move(path.clone()));
            }
            if Some(path) == primary && (d - ring).abs() < POINT_RING_REACH {
                return Some(PointHit::Size);
            }
        }
        handles.iter().find(|(_, at, _)| (p - *at).length() < POINT_DOT_REACH).map(|(path, ..)| PointHit::Select(path.clone()))
    }

    fn draw_points(&self, painter: &egui::Painter, rect: egui::Rect, handles: &[(Vec<usize>, egui::Pos2, f32)], lit: Option<&PointHit>) {
        let offset = rect.min.to_vec2();
        let outline = egui::Stroke::new(1.0, egui::Color32::from_gray(20));
        for (path, at, ring) in handles {
            let at = *at + offset;
            let dot_lit = lit == Some(&PointHit::Move(path.clone()));
            if self.selection.as_ref() == Some(path) {
                let ring_lit = lit == Some(&PointHit::Size);
                painter.circle_stroke(at, *ring, egui::Stroke::new(if ring_lit { 3.0 } else { 1.8 }, egui::Color32::WHITE));
                painter.circle(at, if dot_lit { 7.0 } else { 5.5 }, egui::Color32::WHITE, outline);
            } else if self.is_selected(path) {
                painter.circle(at, if dot_lit { 6.5 } else { 5.0 }, egui::Color32::WHITE, outline);
            } else {
                let hovered = lit == Some(&PointHit::Select(path.clone()));
                painter.circle(at, 4.0, if hovered { egui::Color32::WHITE } else { egui::Color32::from_gray(190) }, outline);
            }
        }
    }

    /// Moves a control point in the view's plane, or sizes it by its ring.
    fn apply_point_drag(&mut self, drag: &Drag, pointer: egui::Pos2, size: egui::Vec2) {
        let Some(path) = self.selection.clone() else { return };
        let Some((outer, _, r, s)) = self.point_frame(&path) else { return };
        let per_pixel = drag.view.units_per_pixel(drag.geometry.origin, size.y);
        let snapper = self.snapper();
        let snapped = |value: f64, kind: Snap| snapper.to(value, kind);
        let center = drag.view.project(drag.geometry.origin, [size.x, size.y]).map(|c| egui::pos2(c[0], c[1]));
        let assembly = self.assembly_index();
        let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) else { return };
        if drag.axis == POINT_MOVE {
            let (_, right, up) = drag.view.basis();
            let d = pointer - drag.start_pointer;
            let world: V3 = [0, 1, 2].map(|k| (right[k] * d.x as f64 - up[k] * d.y as f64) * per_pixel);
            let in_parent = into_frame(&outer.r, world).map(|v| v / outer.s.abs().max(1e-9));
            let in_spline = into_frame(&r, in_parent);
            node.position = [0, 1, 2].map(|k| snapped(drag.start_position[k] + in_spline[k] / if s[k].abs() < 1e-9 { 1.0 } else { s[k] }, Snap::Length));
        } else {
            let Some(center) = center else { return };
            let grabbed = (drag.start_pointer - center).length().max(1.0) as f64;
            let factor = (pointer - center).length() as f64 / grabbed;
            let size = snapped((drag.start_scale[0].abs() * factor).max(0.001), Snap::Length).max(0.001);
            node.scale = [size; 3];
        }
        self.touch();
    }

    /// The selected lathe, its frame, and the side its handles sit on: the direction from its axis, in its own frame, that is
    /// square to the view, so they lie on its outline from wherever it is seen (a lathe is round); on the screen's right
    /// of the axis, or above it when the axis lies flat on the screen.
    fn lathe_frame(&self) -> Option<(Vec<usize>, Xf, M3, V3, V3)> {
        let path = self.selection.clone()?;
        let node = node_at(self.shapes(), &path)?;
        if node.kind != "shape" || node.hidden || node.text("brush") != Some("lathe") {
            return None;
        }
        let (parent, r) = (self.parent_frame(&path), euler_matrix(node.rotation));
        let (forward, right, up) = self.camera.basis();
        let own = |w: V3| into_frame(&r, into_frame(&parent.r, w));
        // The axis (Y) crossed with the view; looking straight down the axis every side will do.
        let (f, across) = (own(forward), own(right));
        let square = [f[2], 0.0, -f[0]];
        let side = if square[0].hypot(square[2]) > 1e-9 { square } else { [across[0], 0.0, across[2]] };
        let length = side[0].hypot(side[2]).max(1e-12);
        // Up counts for less than right, so that neither an upright nor a lying axis is near the point where it flips.
        let toward = dot(side, across) + 0.5 * dot(side, own(up));
        let side = side.map(|v| v / if toward < 0.0 { -length } else { length });
        Some((path, parent, r, node.position, side))
    }

    /// Where a profile point `[radius, height]` of the selected lathe sits in the view's world (the size scales the radius
    /// by X and the height by Y, as `sdf_model` does).
    fn lathe_world(frame: &(Vec<usize>, Xf, M3, V3, V3), scale: V3, p: [f64; 2]) -> V3 {
        let (_, parent, r, t, side) = frame;
        let local = [side[0] * p[0] * scale[0].abs(), p[1] * scale[1].abs(), side[2] * p[0] * scale[0].abs()];
        let turned = rotate(r, local);
        apply(parent, [0, 1, 2].map(|k| t[k] + turned[k]))
    }

    fn lathe_handles(&self, size: egui::Vec2) -> Option<LatheHandles> {
        let frame = self.lathe_frame()?;
        let node = node_at(self.shapes(), &frame.0)?;
        let profile = crate::sdf_model::lathe_profile(node);
        let screen = |w: V3| self.camera.project(w, [size.x, size.y]).map(|c| egui::pos2(c[0], c[1]));
        let points = profile.iter().map(|p| screen(Self::lathe_world(&frame, node.scale, *p))).collect::<Option<Vec<_>>>()?;
        let outline = crate::sdf_model::lathe_polyline(&profile).iter().filter_map(|p| screen(Self::lathe_world(&frame, node.scale, *p))).collect();
        Some(LatheHandles { path: frame.0.clone(), side: frame.4, points, outline })
    }

    /// The profile point under the pointer (`pointer` is relative to the view).
    fn hit_lathe(handles: &Option<LatheHandles>, pointer: egui::Vec2) -> Option<usize> {
        let p = egui::pos2(pointer.x, pointer.y);
        let h = handles.as_ref()?;
        (0..h.points.len()).filter(|k| (p - h.points[*k]).length() < POINT_DOT_REACH).min_by(|a, b| (p - h.points[*a]).length().total_cmp(&(p - h.points[*b]).length()))
    }

    fn draw_lathe(painter: &egui::Painter, rect: egui::Rect, handles: &LatheHandles, lit: Option<usize>) {
        let offset = rect.min.to_vec2();
        painter.add(egui::Shape::line(handles.outline.iter().map(|p| *p + offset).collect(), egui::Stroke::new(1.5, egui::Color32::WHITE)));
        let outline = egui::Stroke::new(1.0, egui::Color32::from_gray(20));
        for (k, at) in handles.points.iter().enumerate() {
            painter.circle(*at + offset, if lit == Some(k) { 7.0 } else { 5.5 }, egui::Color32::WHITE, outline);
        }
    }

    /// Moves profile point `k` of the dragged lathe with the pointer in the view's plane: across the axis changes its
    /// radius (never below 0), along it its height, kept between its neighbours' heights so the points keep their order.
    fn apply_lathe_drag(&mut self, drag: &Drag, k: usize, pointer: egui::Pos2, size: egui::Vec2) {
        let Some((path, parent, r, _, side)) = self.lathe_frame() else { return };
        let per_pixel = drag.view.units_per_pixel(drag.geometry.origin, size.y);
        let (_, right, up) = drag.view.basis();
        let d = pointer - drag.start_pointer;
        let world: V3 = [0, 1, 2].map(|a| (right[a] * d.x as f64 - up[a] * d.y as f64) * per_pixel);
        let local = into_frame(&r, into_frame(&parent.r, world).map(|v| v / parent.s.abs().max(1e-9)));
        let snapper = self.snapper();
        let snapped = |value: f64| snapper.to(value, Snap::Lathe);
        let assembly = self.assembly_index();
        let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) else { return };
        let mut profile = crate::sdf_model::lathe_profile(node);
        if k >= profile.len() {
            return;
        }
        let (sx, sy) = (node.scale[0].abs().max(1e-9), node.scale[1].abs().max(1e-9));
        let across = local[0] * side[0] + local[2] * side[2];
        let radius = snapped(drag.start_position[0] + across / sx).max(0.0);
        let lo = if k > 0 { profile[k - 1][1] + 1e-3 } else { f64::MIN };
        let hi = profile.get(k + 1).map_or(f64::MAX, |n| n[1] - 1e-3);
        let height = snapped(drag.start_position[1] + local[1] / sy).clamp(lo, hi.max(lo));
        profile[k] = [radius, height];
        node.set("profile", Value::from(profile.iter().map(|p| p.to_vec()).collect::<Vec<_>>()));
        self.touch();
    }

    fn gizmo_geometry(&self, rect: egui::Rect) -> Option<GizmoGeometry> {
        let path = self.selection.as_ref()?;
        let node = node_at(self.shapes(), path)?;
        // A control point has its own handles (see `point_handles`).
        if is_point(node) {
            return None;
        }
        let parent = self.parent_frame(path);
        let origin = apply(&parent, node.position);
        let local = euler_matrix(node.rotation);
        let local_axes = [0, 1, 2].map(|i| {
            let axis = rotate(&parent.r, column(&local, i));
            axis
        });
        let axes = match (self.tool, self.space) {
            (Tool::Move, Space::Global) => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            _ => local_axes,
        };
        let length = self.camera.units_per_pixel(origin, rect.height()) * 100.0;
        Some(GizmoGeometry { origin, axes, length, parent })
    }
}

// ---- editing several nodes at once ------------------------------------------------------------------------------------

/// While the inspector shows several nodes: the settings they all have, those whose values differ between them, and
/// those changed this frame. A setting is named by a key: "name", "color", "position.0" to "scale.2", or a
/// parameter's key in the file.
#[derive(Default)]
struct SharedEdit {
    active: bool,
    common: HashSet<String>,
    mixed: HashSet<String>,
    touched: Vec<String>,
}

thread_local! {
    static SHARED: std::cell::RefCell<SharedEdit> = std::cell::RefCell::new(SharedEdit::default());
    /// The next row label shows a setting whose values differ.
    static LABEL_MIXED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the inspector shows a setting: always for one node, and for several only when they all have it.
fn shows(key: &str) -> bool {
    SHARED.with(|s| {
        let s = s.borrow();
        !s.active || s.common.contains(key)
    })
}

fn is_mixed(key: &str) -> bool {
    SHARED.with(|s| s.borrow().mixed.contains(key))
}

/// Records that a setting was changed, so it is copied to every selected node.
fn touched(key: &str) {
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        if s.active && !s.touched.iter().any(|k| k == key) {
            s.touched.push(key.to_string());
        }
    });
}

fn touched_vec3(key: &str) {
    for k in 0..3 {
        touched(&format!("{key}.{k}"));
    }
}

/// Draws the next row label as a setting whose values differ when `mixed`.
fn mark(mixed: bool) {
    LABEL_MIXED.with(|c| c.set(mixed));
}

/// The settings a node has, by key (see `SharedEdit`).

fn setting_keys(node: &Node) -> Vec<String> {
    let mut keys = vec!["name".to_string()];
    for prefix in ["position", "rotation", "scale"] {
        keys.extend((0..3).map(|k| format!("{prefix}.{k}")));
    }
    if matches!(node.kind.as_str(), "shape" | "spline") {
        keys.push("color".into());
    }
    keys.extend(node.params.keys().cloned());
    keys
}


fn setting_value(node: &Node, key: &str) -> Option<Value> {
    let component = |prefix: &str, v: &V3| key.strip_prefix(prefix).and_then(|k| k.parse::<usize>().ok()).and_then(|k| v.get(k).copied());
    match key {
        "name" => Some(Value::from(node.name.clone())),
        "color" => Some(Value::from(node.color.to_vec())),
        _ => {
            if let Some(v) = component("position.", &node.position).or_else(|| component("rotation.", &node.rotation)) {
                Some(Value::from(v))
            } else if let Some(v) = component("scale.", &node.scale) {
                Some(Value::from(v.abs()))
            } else {
                node.params.get(key).cloned()
            }
        }
    }
}

/// Copies one setting from `from` into `to` (a scale keeps `to`'s flip).

fn copy_setting(from: &Node, to: &mut Node, key: &str) {
    let component = |prefix: &str| key.strip_prefix(prefix).and_then(|k| k.parse::<usize>().ok()).filter(|k| *k < 3);
    match key {
        "name" => to.name = from.name.clone(),
        "color" => to.color = from.color,
        _ => {
            if let Some(k) = component("position.") {
                to.position[k] = from.position[k];
            } else if let Some(k) = component("rotation.") {
                to.rotation[k] = from.rotation[k];
            } else if let Some(k) = component("scale.") {
                to.scale[k] = from.scale[k].abs() * if to.scale[k] < 0.0 { -1.0 } else { 1.0 };
            } else if let Some(value) = from.params.get(key)
                && to.params.contains_key(key)
            {
                to.params.insert(key.to_string(), value.clone());
            }
        }
    }
}

/// The settings every node in `nodes` has, and those of them whose values differ.

fn shared_settings(nodes: &[&Node]) -> (HashSet<String>, HashSet<String>) {
    let Some((first, rest)) = nodes.split_first() else { return Default::default() };
    let mut common: HashSet<String> = setting_keys(first).into_iter().collect();
    for node in rest {
        let keys: HashSet<String> = setting_keys(node).into_iter().collect();
        common.retain(|k| keys.contains(k));
    }
    let mixed = common.iter().filter(|key| rest.iter().any(|node| setting_value(node, key) != setting_value(first, key))).cloned().collect();
    (common, mixed)
}

// ---- widgets --------------------------------------------------------------------------------------------------------

/// Width of the label column, so every field starts at the same x whatever its label says.
const LABEL_WIDTH: f32 = 92.0;
/// Width of the slot at the end of each row (a reset button, or empty), so every field ends at the same x too.
const ROW_BUTTON: f32 = 24.0;
/// An eye button for a visibility flag: true when it was clicked.
fn eye_toggle(ui: &mut egui::Ui, visible: bool, label: &str, tip: &str) -> bool {
    crate::icons::row_button(ui, if visible { "visibility" } else { "visibility_off" }, label, true, None).on_hover_text(tip).clicked()
}

/// Line heights for labelled_block: a row of icon buttons, and a row of fields or checkboxes.
const ICON_LINE: f32 = 24.0;
/// (0 stands for the style's field height, which the user's style settings can change.)
const FIELD_LINE: f32 = 0.0;

/// A label in the fixed-width label column (cut short with an ellipsis if it does not fit).
fn row_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    row_label_sized(ui, text, ui.spacing().interact_size.y)
}

/// `row_label` centred on a line `height` tall (icon buttons are taller than fields).
fn row_label_sized(ui: &mut egui::Ui, text: &str, height: f32) -> egui::Response {
    let mixed = LABEL_MIXED.with(|c| c.replace(false));
    ui.allocate_ui_with_layout(egui::vec2(LABEL_WIDTH, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(LABEL_WIDTH);
        if mixed {
            ui.add(egui::Label::new(egui::RichText::new(text).color(crate::tone::WARNING)).truncate()).on_hover_text("The selected nodes differ here: a change sets them all to the same value.")
        } else {
            ui.add(egui::Label::new(text).truncate())
        }
    })
    .inner
}

/// One inspector row: the label column, the field area (`add` gets the label's id and the area's width), and the end
/// slot, which holds a reset button when `reset` is `Some((enabled, tooltip))`. Returns `add`'s result and whether the
/// reset button was clicked.
fn field_row<R>(ui: &mut egui::Ui, label: &str, reset: Option<(bool, &str)>, add: impl FnOnce(&mut egui::Ui, egui::Id, f32) -> R) -> (R, bool) {
    ui.horizontal(|ui| {
        let name = row_label(ui, label);
        let spacing = ui.spacing().item_spacing.x;
        // Two gaps follow: label to field area, and field area to the end slot.
        let width = (ui.available_width() - ROW_BUTTON - 2.0 * spacing).max(48.0);
        let height = ui.spacing().interact_size.y;
        let result = ui
            .allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_width(width);
                add(ui, name.id, width)
            })
            .inner;
        let clicked = match reset {
            Some((enabled, tip)) => {
                // As tall as the fields, so a row with a reset button is no taller than one without.
                egui_extras::install_image_loaders(ui.ctx());
                let tint = if enabled { ui.visuals().widgets.inactive.fg_stroke.color } else { ui.visuals().weak_text_color() };
                let button = egui::Button::image(crate::icons::image("reset", 14.0, tint)).min_size(egui::vec2(ROW_BUTTON, height));
                let response = ui.add_enabled(enabled, button);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
                response.on_hover_text(tip).clicked()
            }
            None => {
                ui.add_space(ROW_BUTTON);
                false
            }
        };
        (result, clicked)
    })
    .inner
}

/// What a snapped drag rounds: lengths (moves, scales), angles, or a lathe point.
#[derive(Clone, Copy)]
enum Snap {
    Length,
    Angle,
    Lathe,
}

/// Snapping while dragging: the global toggle rounds to the usual step (0.05, 15 degrees); Ctrl held rounds to a coarse
/// step (0.1, 45 degrees) and Shift to a fine one (0.01, 15 degrees) whether or not the toggle is on.
#[derive(Clone, Copy)]
struct Snapper {
    on: bool,
    coarse: bool,
    fine: bool,
}

impl Snapper {
    fn to(self, value: f64, kind: Snap) -> f64 {
        let (usual, coarse, fine) = match kind {
            Snap::Length => (0.05, 0.1, 0.01),
            Snap::Angle => (15f64.to_radians(), 45f64.to_radians(), 15f64.to_radians()),
            Snap::Lathe => (0.025, 0.1, 0.01),
        };
        let step = if self.coarse {
            coarse
        } else if self.fine {
            fine
        } else if self.on {
            usual
        } else {
            return value;
        };
        (value / step).round() * step
    }
}

fn drag_value<'a>(value: &'a mut f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>) -> egui::DragValue<'a> {
    let widget = crate::numexpr::drag(value).speed(speed);
    match range {
        Some(range) => widget.range(range),
        None => widget,
    }
}

fn number(ui: &mut egui::Ui, label: &str, value: &mut f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>) -> bool {
    number_reset(ui, label, value, speed, range, None).0
}

/// `number` with a reset button: returns (edited, reset clicked).
fn number_reset(ui: &mut egui::Ui, label: &str, value: &mut f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>, reset: Option<(bool, &str)>) -> (bool, bool) {
    number_snap(ui, label, value, speed, range, reset, None)
}

/// `number_reset` where Ctrl-click rounds the value to `snap.0` and Alt-click to `snap.1`.
fn number_snap(ui: &mut egui::Ui, label: &str, value: &mut f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>, reset: Option<(bool, &str)>, snap: Option<(f64, f64)>) -> (bool, bool) {
    let height = ui.spacing().interact_size.y;
    field_row(ui, label, reset, |ui, name, width| {
        let response = ui.add_sized([width, height], drag_value(value, speed, range)).labelled_by(name);
        let rounded = snap.is_some_and(|(coarse, fine)| snap_on_click(ui, &response, value, coarse, fine));
        response.changed() || rounded
    })
}

/// A click on a number field while Ctrl (to `coarse`) or Alt (to `fine`) is held rounds the value to that step instead of
/// opening the field for typing. Whether it rounded.
fn snap_on_click(ui: &mut egui::Ui, response: &egui::Response, value: &mut f64, coarse: f64, fine: f64) -> bool {
    if !response.clicked() {
        return false;
    }
    let modifiers = ui.input(|i| i.modifiers);
    let step = if modifiers.command { coarse } else if modifiers.alt { fine } else { return false };
    // Rounded again to a few decimals, so 0.3 is 0.3 and not 0.30000000000000004.
    *value = ((*value / step).round() * step * 1e6).round() / 1e6;
    if let Some(id) = ui.memory(|m| m.focused()) {
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    true
}

fn vec3(ui: &mut egui::Ui, label: &str, value: &mut [f64; 3], speed: f64) -> bool {
    vec3_reset(ui, label, value, speed, None).0
}

/// Three equal fields; with a reset button when `reset` is given. Returns (edited, reset clicked).
fn vec3_reset(ui: &mut egui::Ui, label: &str, value: &mut [f64; 3], speed: f64, reset: Option<(bool, &str)>) -> (bool, bool) {
    let height = ui.spacing().interact_size.y;
    field_row(ui, label, reset, |ui, name, width| {
        let each = (width - 2.0 * ui.spacing().item_spacing.x) / 3.0;
        let mut changed = false;
        for component in value.iter_mut() {
            changed |= ui.add_sized([each, height], crate::numexpr::drag(component).speed(speed)).labelled_by(name).changed();
        }
        changed
    })
}

/// `vec3_reset` for the components of a setting (`key.0` to `key.2`): a component whose values differ between the
/// selected nodes is drawn in yellow. Returns which components were edited, and whether reset was clicked.
fn vec3_keyed(ui: &mut egui::Ui, label: &str, key: &str, value: &mut [f64; 3], speed: f64, reset: Option<(bool, &str)>, snap: (f64, f64)) -> ([bool; 3], bool) {
    let mixed = [0, 1, 2].map(|k| is_mixed(&format!("{key}.{k}")));
    mark(mixed.iter().any(|m| *m));
    let height = ui.spacing().interact_size.y;
    field_row(ui, label, reset, |ui, name, width| {
        let each = (width - 2.0 * ui.spacing().item_spacing.x) / 3.0;
        let mut changed = [false; 3];
        for (k, component) in value.iter_mut().enumerate() {
            changed[k] = ui
                .scope(|ui| {
                    if mixed[k] {
                        ui.visuals_mut().override_text_color = Some(crate::tone::WARNING);
                    }
                    let response = ui.add_sized([each, height], crate::numexpr::drag(component).speed(speed)).labelled_by(name);
                    let rounded = snap_on_click(ui, &response, component, snap.0, snap.1);
                    response.changed() || rounded
                })
                .inner;
        }
        changed
    })
}

fn param_number(ui: &mut egui::Ui, node: &mut Node, key: &str, label: &str, default: f64, speed: f64, range: Option<std::ops::RangeInclusive<f64>>) -> bool {
    if !shows(key) {
        return false;
    }
    mark(is_mixed(key));
    let mut value = node.number(key).unwrap_or(default);
    if number(ui, label, &mut value, speed, range) {
        node.set(key, Value::from(value));
        touched(key);
        return true;
    }
    false
}

/// A lathe's profile: one row per point (radius, height), with buttons to add a point after it or remove it.
fn profile_rows(ui: &mut egui::Ui, node: &mut Node) -> bool {
    if !shows("profile") {
        return false;
    }
    ui.separator();
    ui.label("Profile (radius, height)");
    let mut points = crate::sdf_model::lathe_profile(node);
    let mut edited = false;
    let mut insert = None;
    let mut remove = None;
    let height = ui.spacing().interact_size.y;
    for (k, p) in points.iter_mut().enumerate() {
        let (changed, _) = field_row(ui, &format!("Point {}", k + 1), None, |ui, name, width| {
            let each = (width - 3.0 * ui.spacing().item_spacing.x - 2.0 * height) / 2.0;
            let mut changed = ui.add_sized([each, height], drag_value(&mut p[0], 0.005, Some(0.0..=f64::MAX))).labelled_by(name).changed();
            changed |= ui.add_sized([each, height], drag_value(&mut p[1], 0.005, None)).labelled_by(name).changed();
            if ui.add_sized([height, height], egui::Button::new("+")).on_hover_text("Add a point after this one").clicked() {
                insert = Some(k);
            }
            if ui.add_sized([height, height], egui::Button::new("-")).on_hover_text("Remove this point").clicked() {
                remove = Some(k);
            }
            changed
        });
        edited |= changed;
    }
    if let Some(k) = insert.filter(|_| points.len() < crate::sdf_model::LATHE_PROFILE_POINTS) {
        let next = points.get(k + 1).copied().unwrap_or([0.0, points[k][1] + 0.2]);
        points.insert(k + 1, [0.5 * (points[k][0] + next[0]), 0.5 * (points[k][1] + next[1])]);
        edited = true;
    }
    if let Some(k) = remove.filter(|_| points.len() > 2) {
        points.remove(k);
        edited = true;
    }
    if edited {
        node.set("profile", Value::from(points.iter().map(|p| p.to_vec()).collect::<Vec<_>>()));
        touched("profile");
    }
    edited
}

fn param_flag(ui: &mut egui::Ui, node: &mut Node, key: &str, label: &str) -> bool {
    if !shows(key) {
        return false;
    }
    let mut value = node.flag(key).unwrap_or(false);
    let text = if is_mixed(key) { egui::RichText::new(label).color(crate::tone::WARNING) } else { egui::RichText::new(label) };
    if ui.checkbox(&mut value, text).changed() {
        node.set(key, Value::from(value));
        touched(key);
        return true;
    }
    false
}

fn param_choice(ui: &mut egui::Ui, node: &mut Node, key: &str, label: &str, options: &[(&str, &str)]) -> bool {
    if !shows(key) {
        return false;
    }
    mark(is_mixed(key));
    let current = node.text(key).unwrap_or(options[0].0).to_string();
    let shown = options.iter().find(|(id, _)| *id == current).map_or(current.as_str(), |(_, name)| name);
    let mut chosen = current.clone();
    field_row(ui, label, None, |ui, name, width| {
        egui::ComboBox::from_id_salt(("composer choice", key)).selected_text(shown).width(width).show_ui(ui, |ui| {
            for (id, option) in options {
                ui.selectable_value(&mut chosen, id.to_string(), *option);
            }
        }).response.labelled_by(name);
    });
    if chosen != current {
        node.set(key, Value::from(chosen));
        touched(key);
        return true;
    }
    false
}

/// A label in the label column with a block of widgets (that may wrap) beside it, top-aligned.
fn labelled_block<R>(ui: &mut egui::Ui, label: &str, line_height: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        // Centred on the block's first line: ICON_LINE for a row of icon buttons, a field's height otherwise.
        let height = if line_height > 0.0 { line_height } else { ui.spacing().interact_size.y };
        row_label_sized(ui, label, height);
        ui.vertical(add).inner
    })
    .inner
}

/// A single-line text field in an inspector row.
fn text_row(ui: &mut egui::Ui, label: &str, text: &mut String) -> bool {
    let height = ui.spacing().interact_size.y;
    field_row(ui, label, None, |ui, name, width| ui.add_sized([width, height], egui::TextEdit::singleline(text)).labelled_by(name).changed()).0
}

/// The Flip row: X, Y and Z buttons with the flip icon; returns the axis clicked.
fn flip_row(ui: &mut egui::Ui, mirrored: bool) -> Option<usize> {
    let mut clicked = None;
    labelled_block(ui, "Flip", FIELD_LINE, |ui| {
        ui.horizontal(|ui| {
            egui_extras::install_image_loaders(ui.ctx());
            let tint = ui.visuals().widgets.inactive.fg_stroke.color;
            for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
                let button = egui::Button::image_and_text(crate::icons::image("flip", 14.0, tint), *name).min_size(egui::vec2(40.0, ui.spacing().interact_size.y));
                let tip = format!("Flip along {name}: mirrors the shape about its position, along the parent's {name} axis");
                let response = ui.add(button);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Flip {name}")));
                if response.on_hover_text(tip).clicked() {
                    clicked = Some(axis);
                }
            }
            if mirrored {
                ui.weak("mirrored").on_hover_text("This node is a mirror image: its Z scale is stored as negative. Flip again to undo it.");
            }
        });
    });
    clicked
}

/// Position, rotation (shown in degrees) and scale rows, each with a reset button. The scale shows its magnitude: its
/// signs are a flip (see `flip_node`), which editing and resetting the scale keep. `uniform` shows one scale field.
fn transform_rows(ui: &mut egui::Ui, position: &mut V3, rotation: &mut V3, scale: &mut V3, uniform: bool) -> bool {
    let mut edited = false;
    let (changed, reset) = vec3_keyed(ui, "Position", "position", position, 0.01, Some((*position != [0.0; 3], "Reset position to 0, 0, 0")), (0.1, 0.01));
    for (k, _) in changed.iter().enumerate().filter(|(_, c)| **c) {
        touched(&format!("position.{k}"));
        edited = true;
    }
    if reset {
        *position = [0.0; 3];
        touched_vec3("position");
        edited = true;
    }
    let mut degrees = rotation.map(f64::to_degrees);
    let (changed, reset) = vec3_keyed(ui, "Rotation", "rotation", &mut degrees, 0.5, Some((*rotation != [0.0; 3], "Reset rotation to 0, 0, 0")), (45.0, 15.0));
    for (k, _) in changed.iter().enumerate().filter(|(_, c)| **c) {
        rotation[k] = degrees[k].to_radians();
        touched(&format!("rotation.{k}"));
        edited = true;
    }
    if reset {
        *rotation = [0.0; 3];
        touched_vec3("rotation");
        edited = true;
    }
    let flips = signs(*scale);
    let mut size = scale.map(f64::abs);
    let unit = size == [1.0; 3];
    let tip = if is_mirrored(*scale) { "Reset scale to 1, 1, 1 (the flip stays)" } else { "Reset scale to 1, 1, 1" };
    let (changed, reset) = if uniform {
        let mut single = size[0];
        mark((0..3).any(|k| is_mixed(&format!("scale.{k}"))));
        let (changed, reset) = number_snap(ui, "Scale", &mut single, 0.01, Some(0.001..=1000.0), Some((!unit, tip)), Some((0.1, 0.01)));
        size = [single; 3];
        ([changed; 3], reset)
    } else {
        vec3_keyed(ui, "Scale", "scale", &mut size, 0.01, Some((!unit, tip)), (0.1, 0.01))
    };
    for (k, _) in changed.iter().enumerate().filter(|(_, c)| **c) {
        scale[k] = size[k].abs().max(0.001) * flips[k];
        touched(&format!("scale.{k}"));
        edited = true;
    }
    if reset {
        *scale = flips;
        touched_vec3("scale");
        edited = true;
    }
    edited
}

/// The repeat settings: linear (counts and steps) or radial (count, radius, axis).
fn repetition_rows(ui: &mut egui::Ui, node: &mut Node) -> bool {
    let mut edited = false;
    ui.separator();
    ui.label("Repetition");
    edited |= param_choice(ui, node, "repeat_mode", "Mode", &[("linear", "Linear"), ("radial", "Radial")]);
    if node.text("repeat_mode") == Some("radial") {
        edited |= param_number(ui, node, "radial_repeats", "Count", 1.0, 0.1, Some(1.0..=128.0));
        edited |= param_number(ui, node, "radius", "Radius", 1.5, 0.01, None);
        edited |= param_choice(ui, node, "repeat_axis", "Axis", &[("x", "X"), ("y", "Y"), ("z", "Z")]);
    } else {
        let mut counts = node.numbers::<3>("linear_repeats").unwrap_or([1.0; 3]);
        let mut steps = node.numbers::<3>("steps").unwrap_or([1.5; 3]);
        mark(is_mixed("linear_repeats"));
        if vec3(ui, "Count", &mut counts, 0.1) {
            node.set("linear_repeats", Value::from(counts.map(|c| c.round().max(1.0)).to_vec()));
            touched("linear_repeats");
            edited = true;
        }
        mark(is_mixed("steps"));
        if vec3(ui, "Steps", &mut steps, 0.01) {
            node.set("steps", Value::from(steps.to_vec()));
            touched("steps");
            edited = true;
        }
    }

    edited
}

/// The mirror toggles and, when one is on, the mirror blend.
fn symmetry_rows(ui: &mut egui::Ui, node: &mut Node) -> bool {
    let mut edited = false;
    labelled_block(ui, "Symmetry", FIELD_LINE, |ui| {
        ui.horizontal(|ui| {
            for (key, label) in [("mirror_x", "X"), ("mirror_y", "Y"), ("mirror_z", "Z")] {
                edited |= param_flag(ui, node, key, label);
            }
        });
    });
    if node.kind != "group" && (node.flag("mirror_x").unwrap_or(false) || node.flag("mirror_y").unwrap_or(false) || node.flag("mirror_z").unwrap_or(false)) {
        edited |= param_number(ui, node, "mirror_blend", "Mirror blend", 0.0, 0.005, Some(0.0..=10.0));
    }
    edited
}

/// A row of icon toggles for a choice; returns the new id when one is picked.
fn icon_choice(ui: &mut egui::Ui, current: &str, options: &[(&str, &str)], icon_of: fn(&str) -> &'static str, color_of: Option<fn(&str) -> egui::Color32>) -> Option<String> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        for (id, label) in options {
            if crate::icons::tinted_button(ui, icon_of(id), label, Some(current == *id), true, color_of.map(|f| f(id))).on_hover_text(*label).clicked() {
                picked = Some(id.to_string());
            }
        }
    });
    picked
}

impl Composer {
    // ---- inspector ----

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let Some(path) = self.selection.clone() else {
            let mut edited = false;
            if let Some(layer) = self.file.layers.get_mut(self.layer) {
                ui.heading("Layer");
                ui.weak("Where this layer sits in the scene. Select a shape in the hierarchy or click one in the view to edit it.");
                edited |= text_row(ui, "Name", &mut layer.name);
                edited |= transform_rows(ui, &mut layer.position, &mut layer.rotation, &mut layer.scale, true);
            }
            let layer = self.layer;
            let (meshed, samples) = self.mesh_setting(layer);
            ui.add_space(6.0);
            ui.checkbox(meshed, "Draw as a mesh").on_hover_text("While another layer is being edited, this one is drawn as a mesh instead of ray marched: faster, as fine as the mesh. Built when you switch away from it.");
            ui.add_enabled_ui(*meshed, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Mesh resolution");
                    for (value, name) in [(200, "Low"), (400, "Medium"), (700, "High")] {
                        ui.selectable_value(samples, value, name).on_hover_text(format!("{value} samples along the layer's longest side"));
                    }
                });
            });
            if edited {
                self.touch();
            }
            return;
        };
        // With several nodes selected the first one's panel is drawn, limited to what they all have (see `SharedEdit`),
        // and whatever is changed on it is then copied to the others.
        let paths = self.selected_paths();
        let multi = paths.len() > 1;
        // A group from an older file has no mirror or repeat settings yet: give it the defaults (no change to its shape).
        let assembly_index = self.assembly_index();
        for path in &paths {
            if let Some(node) = self.file.assemblies.get_mut(assembly_index).and_then(|a| node_at_mut(&mut a.shapes, path))
                && node.kind == "group"
            {
                insert_group_copy_defaults(&mut node.params);
            }
        }
        let others: Vec<Node> = paths.iter().skip(1).filter_map(|p| node_at(self.shapes(), p).cloned()).collect();
        let assembly = self.assembly_index();
        let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) else {
            self.select_only(None);
            return;
        };
        let count = others.len() + 1;
        let all_are = |kind: &str| node.kind == kind && others.iter().all(|o| o.kind == kind);
        let (is_shape, is_spline, is_group, all_points) = (all_are("shape"), all_are("spline"), all_are("group"), all_are("control_point"));
        if multi {
            let points = others.iter().filter(|o| is_point(o)).count() + usize::from(is_point(node));
            if points > 0 && !all_points {
                ui.heading(format!("{count} selected"));
                ui.weak("Points are selected together with other nodes. Select only points, or only shapes, groups and splines, to edit them together.");
                return;
            }
            let mut nodes: Vec<&Node> = vec![&*node];
            nodes.extend(others.iter());
            let (common, mixed) = shared_settings(&nodes);
            SHARED.with(|s| *s.borrow_mut() = SharedEdit { active: true, common, mixed, touched: Vec::new() });
        }
        let mut edited = false;
        let mut add_point = false;
        let mut flipped = None;
        if all_points {
            ui.heading(if multi { format!("{count} points") } else { "Point".to_string() });
            ui.weak("A control point of its spline. In the view, drag its dot to move it and its ring to size it.");
            let at_origin = node.position == [0.0; 3];
            let (changed, reset) = vec3_keyed(ui, "Position", "position", &mut node.position, 0.01, Some((!at_origin, "Reset position to 0, 0, 0")), (0.1, 0.01));
            for (k, _) in changed.iter().enumerate().filter(|(_, c)| **c) {
                touched(&format!("position.{k}"));
                edited = true;
            }
            if reset {
                node.position = [0.0; 3];
                touched_vec3("position");
                edited = true;
            }
            let mut size = node.scale[0].abs();
            mark(is_mixed("scale.0"));
            if number(ui, "Size", &mut size, 0.005, Some(0.001..=1000.0)) {
                node.scale = [size.max(0.001); 3];
                touched_vec3("scale");
                edited = true;
            }
            add_point = ui.button("Add point after this one").clicked();
        } else {
            let heading = match (multi, is_shape, is_spline, is_group) {
                (true, true, ..) => format!("{count} shapes"),
                (true, _, true, _) => format!("{count} splines"),
                (true, _, _, true) => format!("{count} groups"),
                (true, ..) => format!("{count} nodes"),
                (false, true, ..) => "Shape".to_string(),
                (false, _, true, _) => "Spline".to_string(),
                (false, _, _, true) => "Group".to_string(),
                _ => "Unsupported node".to_string(),
            };
            ui.heading(heading);
            if !multi && !is_shape && !is_spline && !is_group {
                ui.weak(format!("A {} is kept in the file but not shown or edited yet.", node.kind));
                return;
            }
            if multi {
                ui.weak("Only what the selected nodes all have is shown. Yellow: their values differ; a change sets them all.");
            }
            mark(is_mixed("name"));
            if text_row(ui, "Name", &mut node.name) {
                touched("name");
                edited = true;
            }
            if is_shape {
                mark(is_mixed("brush"));
                if let Some(brush) = labelled_block(ui, "Form", ICON_LINE, |ui| icon_choice(ui, node.text("brush").unwrap_or("sphere"), &BRUSHES, crate::icons::brush_icon, None)) {
                    node.set("brush", Value::from(brush));
                    touched("brush");
                    edited = true;
                }
            }
            ui.separator();
            edited |= transform_rows(ui, &mut node.position, &mut node.rotation, &mut node.scale, !is_shape && !is_spline);
            if let Some(axis) = flip_row(ui, is_mirrored(node.scale)) {
                flip_node(node, axis);
                flipped = Some(axis);
                edited = true;
            }
            if is_spline {
                ui.separator();
                ui.label("Curve");
                edited |= param_choice(ui, node, "spline_behavior", "Behaviour", &BEHAVIOURS);
                if node.text("spline_behavior") == Some("smooth") {
                    ui.weak("Smooth: the curve passes through the end points only and is pulled toward the others.");
                } else {
                    edited |= param_number(ui, node, "curvature", "Curvature", 1.0, 0.005, Some(0.0..=1.0));
                }
                add_point = ui.button("Add point").on_hover_text("Add a control point at the end of the spline").clicked();
            }
            if is_shape || is_spline || (multi && shows("color")) {
                let mut color = node.color.map(|c| c as f32);
                mark(is_mixed("color"));
                field_row(ui, "Color", None, |ui, name, _| {
                    if ui.color_edit_button_rgb(&mut color).labelled_by(name).changed() {
                        node.color = color.map(f64::from);
                        touched("color");
                        edited = true;
                    }
                });
            }
            ui.separator();
            if shows("mode") {
                mark(is_mixed("mode"));
                if let Some(mode) = labelled_block(ui, "Operation", ICON_LINE, |ui| icon_choice(ui, node.text("mode").unwrap_or("add"), &MODES, crate::icons::mode_icon, Some(crate::icons::mode_color))) {
                    for key in set_mode(node, &mode) {
                        touched(key);
                    }
                    touched("mode");
                    edited = true;
                }
            }
            edited |= param_number(ui, node, "blend", "Blend", 0.02, 0.002, Some(0.0..=10.0));
            let mode = node.text("mode").unwrap_or("add").to_string();
            if matches!(mode.as_str(), "push" | "avoid" | "emboss" | "deboss" | "shell") {
                edited |= param_number(ui, node, "blend_strength", "Radius", 0.0, 0.002, Some(0.0..=10.0));
            }
            if shows("chamfer") {
                edited |= labelled_block(ui, "Blend edge", FIELD_LINE, |ui| param_flag(ui, node, "chamfer", "Chamfer"));
            }
            if is_shape {
                let brush = node.text("brush").unwrap_or("sphere").to_string();
                ui.separator();
                ui.label("Modifiers");
                if brush != "lathe" {
                    edited |= param_number(ui, node, "round", "Round", 0.0, 0.005, Some(0.0..=1.0));
                }
                if brush != "sphere" && brush != "lathe" {
                    edited |= param_number(ui, node, "bevel", "Bevel", 0.0, 0.005, Some(0.0..=1.0));
                }
                if brush == "cube" {
                    edited |= param_number(ui, node, "thickness", "Thickness", 1.0, 0.005, Some(0.0..=1.0));
                    edited |= param_number(ui, node, "cone", "Cone", 0.0, 0.005, Some(0.0..=1.0));
                }
                if brush == "polygon" {
                    edited |= param_number(ui, node, "points", "Points", 6.0, 0.1, Some(3.0..=32.0));
                    edited |= param_number(ui, node, "star", "Star", 0.0, 0.005, Some(0.0..=1.0));
                }
                if brush == "lathe" {
                    edited |= profile_rows(ui, node);
                } else {
                    edited |= repetition_rows(ui, node);
                }
            }
            // A group repeats and mirrors its whole subtree (a mirror there has no blend: the images are united).
            if is_group {
                edited |= repetition_rows(ui, node);
            }
            if node.params.contains_key("mirror_x") && shows("mirror_x") {
                ui.separator();
                edited |= symmetry_rows(ui, node);
            }
        }
        let changed_keys = SHARED.with(|s| std::mem::take(&mut *s.borrow_mut()).touched);
        if multi && (!changed_keys.is_empty() || flipped.is_some()) {
            let first = node.clone();
            for other in paths.iter().skip(1) {
                let Some(target) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, other)) else { continue };
                for key in &changed_keys {
                    copy_setting(&first, target, key);
                }
                if let Some(axis) = flipped {
                    flip_node(target, axis);
                }
            }
        }
        if edited {
            self.touch();
        }
        if add_point {
            self.add_point();
        }
    }

    // ---- hierarchy ----

    /// While `target` is being renamed, draws its text box in place of the name and returns the name once it is
    /// accepted (Enter, or clicking away); Escape drops the change.
    fn rename_box(&mut self, ui: &mut egui::Ui, target: &Renaming) -> Option<String> {
        let (t, text) = self.renaming.as_mut()?;
        if t != target {
            return None;
        }
        let edit = ui.add(egui::TextEdit::singleline(text).desired_width(ui.available_width().max(80.0)));
        if !edit.has_focus() && !edit.lost_focus() {
            edit.request_focus();
        }
        if !edit.lost_focus() {
            return None;
        }
        let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let name = text.trim().to_string();
        self.renaming = None;
        (!cancelled).then_some(name)
    }

    fn switch_layer(&mut self, i: usize) {
        self.layer = i;
        self.select_only(None);
        self.fields = None;
        self.version += 1;
    }

    /// Selects the row `delta` places down the outliner from the selected one (up when negative), stopping at the ends. With
    /// nothing selected, down picks the first row and up the last.
    fn step_selection(&mut self, delta: i32) -> bool {
        let rows: Vec<Row> = self.rows().into_iter().filter(|r| r.supported).collect();
        if rows.is_empty() {
            return false;
        }
        let at = self.selection.as_ref().and_then(|s| rows.iter().position(|r| r.path == *s));
        let next = match at {
            Some(k) => (k as i32 + delta).clamp(0, rows.len() as i32 - 1) as usize,
            None if delta < 0 => rows.len() - 1,
            None => 0,
        };
        self.select_only(Some(rows[next].path.clone()));
        true
    }

    fn snapper(&self) -> Snapper {
        Snapper { on: self.snap, coarse: self.snap_keys.0, fine: self.snap_keys.1 }
    }

    fn rows(&self) -> Vec<Row> {
        fn walk(nodes: &[Node], collapsed: &HashSet<Vec<usize>>, path: &mut Vec<usize>, out: &mut Vec<Row>) {
            for (index, node) in nodes.iter().enumerate() {
                path.push(index);
                let is_group = node.kind == "group";
                let expandable = is_group || node.kind == "spline";
                let supported = matches!(node.kind.as_str(), "shape" | "group" | "spline" | "control_point");
                let brush = node.text("brush").unwrap_or("");
                let brush_name = BRUSHES.iter().find(|(id, _)| *id == brush).map(|(_, name)| name.to_string());
                let label = if node.kind == "spline" {
                    if node.name.is_empty() { "Spline".to_string() } else { node.name.clone() }
                } else if is_point(node) {
                    if node.name.is_empty() { "Point".to_string() } else { node.name.clone() }
                } else if !supported {
                    let mut kind = node.kind.replace('_', " ");
                    if let Some(first) = kind.get_mut(0..1) {
                        first.make_ascii_uppercase();
                    }
                    kind
                } else if is_group {
                    if node.name.is_empty() { "Group".to_string() } else { node.name.clone() }
                } else {
                    // A shape is named by what it is; a name given to it follows, greyed in the row's tooltip.
                    match (&brush_name, node.name.as_str()) {
                        (Some(brush), "" | "Stroke") => brush.clone(),
                        (Some(brush), name) if name == brush => brush.clone(),
                        (Some(_), name) => name.to_string(),
                        (None, "") => node.kind.clone(),
                        (None, name) => name.to_string(),
                    }
                };
                out.push(Row {
                    path: path.clone(),
                    depth: path.len() - 1,
                    label,
                    mode: node.text("mode").unwrap_or("add").to_string(),
                    brush: if node.kind == "shape" { node.text("brush").map(str::to_string) } else { None },
                    hidden: node.hidden,
                    is_group: expandable,
                    is_point: is_point(node),
                    is_spline: node.kind == "spline",
                    supported,
                });
                if expandable && !collapsed.contains(path.as_slice()) {
                    walk(node.children(), collapsed, path, out);
                }
                path.pop();
            }
        }
        let mut out = Vec::new();
        walk(self.shapes(), &self.collapsed, &mut Vec::new(), &mut out);
        out
    }

    fn hierarchy(&mut self, ui: &mut egui::Ui) {
        let with_unsupported: Vec<bool> = self.fields().iter().map(|f| f.has_unsupported).collect();
        let mut actions = Vec::new();
        let mut toggle_mesh = None;
        egui::Panel::top("composer layers").resizable(true).default_size(150.0).size_range(60.0..=420.0).frame(egui::Frame::NONE).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Layers");
                if crate::icons::button(ui, "add_layer", "Add layer", None, true).on_hover_text("Add a layer").clicked() {
                    self.add_layer();
                }
                if crate::icons::button(ui, "delete_layer", "Delete layer", None, self.file.layers.len() > 1).on_hover_text("Delete this layer").clicked() {
                    self.delete_layer();
                }
                let tip = format!("Isolate ({}): show only the active layer. Click again to show the others as before. Exports still follow the eyes.", crate::keymap::text(Key::IsolateLayer));
                if crate::icons::button(ui, "isolate", "Isolate layer", Some(self.isolate), true).on_hover_text(tip).clicked() {
                    self.toggle_isolate();
                }
            });
            crate::tone::content_frame(ui).show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("composer layers").auto_shrink([false, false]).show(ui, |ui| {
                    for i in 0..self.file.layers.len() {
                        ui.horizontal(|ui| {
                            if eye_toggle(ui, !self.file.layers[i].hidden, &format!("Visible: {}", self.file.layers[i].name), "Show or hide this layer") {
                                self.file.layers[i].hidden = !self.file.layers[i].hidden;
                                self.touch();
                            }
                            let target = Renaming::Layer(i);
                            if let Some(name) = self.rename_box(ui, &target) {
                                actions.push(Action::Rename { target, name });
                                return;
                            }
                            if self.renaming.as_ref().is_some_and(|(t, _)| *t == target) {
                                return;
                            }
                            let layer = &self.file.layers[i];
                            let mut text = egui::RichText::new(if with_unsupported.get(i).copied().unwrap_or(false) { format!("{} (some nodes left out)", layer.name) } else { layer.name.clone() });
                            if if self.isolate { i != self.layer } else { layer.hidden } {
                                text = text.weak();
                            }
                            let response = ui.add(egui::Button::selectable(i == self.layer, text).sense(egui::Sense::click())).on_hover_text("Click to show this layer's shapes, double-click to rename. Drop shapes here to move them to it.");
                            let meshed = self.mesh_layers.get(i).is_some_and(|m| m.0);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let (icon, hint) = if meshed {
                                    ("mesh_layer", "Drawn as a mesh while another layer is being edited (faster; as fine as the mesh). Click to always ray march it.")
                                } else {
                                    ("mesh_layer_off", "Ray marched. Click to draw it as a mesh while another layer is being edited: faster, as fine as the mesh, built when you switch away from it.")
                                };
                                if crate::icons::button(ui, icon, &format!("Mesh when not edited: {}", self.file.layers[i].name), Some(meshed), true).on_hover_text(hint).clicked() {
                                    toggle_mesh = Some(i);
                                }
                            });
                            if response.double_clicked() {
                                self.renaming = Some((target, layer.name.clone()));
                                actions.push(Action::SwitchLayer(i));
                            } else if response.clicked() && i != self.layer {
                                actions.push(Action::SwitchLayer(i));
                            }
                            if response.dnd_hover_payload::<Vec<usize>>().is_some() && layer.assembly != self.assembly_index() {
                                ui.painter().rect_stroke(response.rect, 3.0, egui::Stroke::new(2.0, egui::Color32::from_rgb(235, 150, 70)), egui::StrokeKind::Inside);
                                if let Some(payload) = response.dnd_release_payload::<Vec<usize>>() {
                                    actions.push(Action::DropOnLayer { from: (*payload).clone(), to: i });
                                }
                            }
                        });
                    }
                });
            });
        });
        if with_unsupported.get(self.layer).copied().unwrap_or(false) {
            ui.colored_label(crate::tone::WARNING, "This layer has nodes Geode cannot draw yet. They are left out, so anything built on them (emboss, deboss, push, avoid, shell) can look wrong.");
        }
        egui::Panel::top("composer new shapes").frame(egui::Frame::NONE).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                    for (brush, name) in BRUSHES {
                        if crate::icons::button(ui, crate::icons::brush_icon(brush), &format!("Add {}", name.to_lowercase()), None, true).on_hover_text(format!("Add a {}", name.to_lowercase())).clicked() {
                            self.add_node(new_shape(brush));
                        }
                    }
                    if crate::icons::button(ui, "shape_spline", "Add spline", None, true).on_hover_text("Add a spline: a tube through control points").clicked() {
                        self.add_node(new_spline());
                    }
                    if crate::icons::button(ui, "group_row", "Add group", None, true).on_hover_text("Add an empty group").clicked() {
                        self.add_node(new_group());
                    }
                    let in_spline = self.selection.as_ref().and_then(|p| node_at(self.shapes(), p)).is_some_and(|n| n.kind == "spline" || is_point(n));
                    if crate::icons::button(ui, "add_point", "Add point", None, in_spline).on_hover_text("Add a control point to the selected spline").clicked() {
                        self.add_point();
                    }
            });
        });
        let has = self.selection.is_some();
        egui::Panel::right("composer organise").exact_size(32.0).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
            ui.vertical(|ui| {
                    if crate::icons::button(ui, "duplicate", "Duplicate", None, has).on_hover_text("Duplicate (Ctrl+D)").clicked() {
                        self.duplicate_selected();
                    }
                    if crate::icons::button(ui, "delete", "Delete", None, has).on_hover_text("Delete (Del)").clicked() {
                        self.delete_selected();
                    }
                    if crate::icons::button(ui, "up", "Up", None, has).on_hover_text("Earlier: applied before its neighbour").clicked() {
                        self.move_selected(false);
                    }
                    if crate::icons::button(ui, "down", "Down", None, has).on_hover_text("Later: applied after its neighbour").clicked() {
                        self.move_selected(true);
                    }
                    if crate::icons::button(ui, "group", "Wrap in group", None, has).on_hover_text("Wrap in a group (Ctrl+G)").clicked() {
                        self.group_selected();
                    }
            });
        });
        let rows = self.rows();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            crate::tone::content_frame(ui).show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if rows.is_empty() {
                        ui.weak("Empty. Add a shape below.");
                    }
                    for row in &rows {
                        ui.horizontal(|ui| {
                            ui.add_space(row.depth as f32 * 14.0);
                            if row.is_group {
                                let open = !self.collapsed.contains(&row.path);
                                let tip = match (row.is_spline, open) {
                                    (true, true) => "Hide its points",
                                    (true, false) => "Show its points",
                                    (false, true) => "Collapse the group",
                                    (false, false) => "Expand the group",
                                };
                                if crate::icons::row_button(ui, if open { "expanded" } else { "collapsed" }, if open { "Collapse" } else { "Expand" }, true, None).on_hover_text(tip).clicked() {
                                    actions.push(Action::ToggleCollapsed(row.path.clone()));
                                }
                            } else {
                                ui.add_space(crate::icons::ROW_BUTTON + ui.spacing().item_spacing.x);
                            }
                            if eye_toggle(ui, !row.hidden, &format!("Visible: {}", row.label), "Show or hide") {
                                actions.push(Action::ToggleHidden(row.path.clone()));
                            }
                            if row.is_point {
                                // A point has no operation of its own: its spline has.
                                ui.add_sized([crate::icons::ROW_BUTTON; 2], crate::icons::image("spline_point", 14.0, ui.visuals().weak_text_color()));
                            } else {
                                let mode_label = MODES.iter().find(|(id, _)| *id == row.mode).map_or("Add", |(_, label)| label);
                                let mode_button = crate::icons::row_button(ui, crate::icons::mode_icon(&row.mode), &format!("Operation: {mode_label}"), row.supported, Some(crate::icons::mode_color(&row.mode))).on_hover_text(format!("Operation: {mode_label}. Click to change it."));
                                egui::Popup::menu(&mode_button).id(ui.scope_id().with(("composer mode menu", &row.path))).show(|ui| {
                                    for (id, label) in MODES {
                                        let item = egui::Button::image_and_text(crate::icons::image(crate::icons::mode_icon(id), 16.0, crate::icons::mode_color(id)), label).selected(row.mode == id);
                                        if ui.add(item).clicked() {
                                            actions.push(Action::SetText { path: row.path.clone(), key: "mode", value: id.to_string() });
                                        }
                                    }
                                });
                            }
                            if row.is_spline {
                                ui.add_sized([crate::icons::ROW_BUTTON; 2], crate::icons::image("shape_spline", 14.0, ui.visuals().text_color())).on_hover_text("Spline");
                            }
                            if let Some(brush) = &row.brush {
                                let shape_button = crate::icons::row_button(ui, crate::icons::brush_icon(brush), &format!("Shape: {brush}"), true, None).on_hover_text(format!("Shape: {brush}. Click to change it."));
                                egui::Popup::menu(&shape_button).id(ui.scope_id().with(("composer shape menu", &row.path))).show(|ui| {
                                    for (id, label) in BRUSHES {
                                        let item = egui::Button::image_and_text(crate::icons::image(crate::icons::brush_icon(id), 16.0, ui.visuals().text_color()), label).selected(brush == id);
                                        if ui.add(item).clicked() {
                                            actions.push(Action::SetText { path: row.path.clone(), key: "brush", value: id.to_string() });
                                        }
                                    }
                                });
                            }
                            let target = Renaming::Node(row.path.clone());
                            if let Some(name) = self.rename_box(ui, &target) {
                                actions.push(Action::Rename { target, name });
                                return;
                            }
                            if self.renaming.as_ref().is_some_and(|(t, _)| *t == target) {
                                return;
                            }
                            let selected = self.is_selected(&row.path);
                            let text = format!("{}{}", row.label, if row.supported { "" } else { " (not supported)" });
                            let mut label = egui::RichText::new(text);
                            if row.hidden || !row.supported {
                                label = label.weak();
                            }
                            let active = self.active_of_several() == Some(row.path.as_slice());
                            let response = ui
                                .scope(|ui| {
                                    if active {
                                        ui.visuals_mut().selection.bg_fill = crate::tone::ACTIVE;
                                    }
                                    ui.add(egui::Button::selectable(selected, label).sense(egui::Sense::click_and_drag()))
                                })
                                .inner;
                            if selected && ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("composer reveal selection"))).is_some() {
                                response.scroll_to_me(None);
                            }
                            if response.double_clicked() && row.supported {
                                self.renaming = Some((target, row.label.clone()));
                            } else if response.clicked() {
                                // Ctrl adds the row to the selection (or takes it out); Shift selects every row from the
                                // selected one to this one.
                                let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                                actions.push(if ctrl {
                                    Action::Toggle(row.path.clone())
                                } else if shift {
                                    Action::SelectRange(rows_between(&rows, self.range_anchor.as_deref().or(self.selection.as_deref()), &row.path))
                                } else {
                                    Action::Select(row.path.clone())
                                });
                            }
                            if response.drag_started() {
                                response.dnd_set_drag_payload(row.path.clone());
                            }
                            // Right-click selects the row first, unless it is part of the selection already.
                            if response.secondary_clicked() && !selected {
                                actions.push(Action::Select(row.path.clone()));
                            }
                            if !row.is_point {
                                response.context_menu(|ui| _ = ui.menu_button("Move to layer", |ui| self.layer_menu(ui, &mut actions)));
                            }
                            if response.dnd_hover_payload::<Vec<usize>>().is_some()
                                && let Some(pointer) = ui.input(|i| i.pointer.interact_pos())
                            {
                                let fraction = ((pointer.y - response.rect.top()) / response.rect.height().max(1.0)).clamp(0.0, 1.0);
                                let zone = if fraction < 0.25 { DropZone::Before } else if fraction > 0.75 { DropZone::After } else { DropZone::Inside };
                                let stroke = egui::Stroke::new(2.0, egui::Color32::from_rgb(235, 150, 70));
                                match zone {
                                    DropZone::Before => _ = ui.painter().hline(response.rect.x_range(), response.rect.top(), stroke),
                                    DropZone::After => _ = ui.painter().hline(response.rect.x_range(), response.rect.bottom(), stroke),
                                    DropZone::Inside => _ = ui.painter().rect_stroke(response.rect, 3.0, stroke, egui::StrokeKind::Inside),
                                }
                                if let Some(payload) = response.dnd_release_payload::<Vec<usize>>() {
                                    actions.push(Action::Drop { from: (*payload).clone(), onto: Some(row.path.clone()), zone });
                                }
                            }
                        });
                    }
                    let rest = ui.allocate_response(egui::vec2(ui.available_width(), ui.available_height().max(24.0)), egui::Sense::hover());
                    if rest.dnd_hover_payload::<Vec<usize>>().is_some() {
                        ui.painter().rect_stroke(rest.rect, 3.0, egui::Stroke::new(1.5, egui::Color32::from_rgb(235, 150, 70)), egui::StrokeKind::Inside);
                        if let Some(payload) = rest.dnd_release_payload::<Vec<usize>>() {
                            actions.push(Action::Drop { from: (*payload).clone(), onto: None, zone: DropZone::After });
                        }
                    }
                });
            });
        });
        if let Some(i) = toggle_mesh {
            let m = self.mesh_setting(i);
            m.0 = !m.0;
        }
        for action in actions {
            match action {
                Action::Drop { from, onto, zone } => self.move_node(&from, onto.as_deref(), zone),
                Action::Select(path) => self.select_only(Some(path)),
                Action::ToLayer(layer) => self.move_to_layer(layer),
                Action::SwitchLayer(i) => self.switch_layer(i),
                Action::DropOnLayer { from, to } => {
                    if !self.is_selected(&from) {
                        self.select_only(Some(from));
                    }
                    self.move_to_layer(to);
                }
                Action::Rename { target: Renaming::Layer(i), name } => {
                    if let Some(layer) = self.file.layers.get_mut(i) {
                        layer.name = name;
                        self.touch();
                    }
                }
                Action::Rename { target: Renaming::Node(path), name } => {
                    let assembly = self.assembly_index();
                    if let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) {
                        node.name = name;
                        self.touch();
                    }
                }
                Action::Toggle(path) => self.toggle_selected(path),
                Action::SelectRange(paths) => {
                    let anchor = self.range_anchor.take();
                    let mut paths = paths.into_iter();
                    self.select_only(paths.next());
                    self.also = paths.collect();
                    self.range_anchor = anchor;
                }
                Action::SetText { path, key, value } => {
                    let assembly = self.assembly_index();
                    if let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) {
                        if key == "mode" {
                            set_mode(node, &value);
                        } else {
                            node.set(key, Value::from(value));
                        }
                        self.touch();
                    }
                }
                Action::ToggleCollapsed(path) => {
                    if !self.collapsed.remove(&path) {
                        self.collapsed.insert(path);
                    }
                }
                Action::ToggleHidden(path) => {
                    let assembly = self.assembly_index();
                    if let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) {
                        node.hidden = !node.hidden;
                        self.touch();
                    }
                }
            }
        }
    }

    // ---- viewport ----

    fn reference_menu(&mut self, button: &egui::Response) {
        let mut load = false;
        let mut remove = false;
        let mut frame = false;
        egui::Popup::menu(button).id(button.id.with("menu")).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(280.0);
            if ui.button("Load reference model…").on_hover_text("OBJ, PLY, STL, glTF or FBX").clicked() {
                load = true;
            }
            let Some(reference) = &mut self.reference else {
                ui.weak("Nothing loaded.");
                return;
            };
            let name = reference.settings.path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
            ui.weak(format!("{name}: {} triangles", reference.mesh.triangle_count()));
            ui.checkbox(&mut reference.settings.visible, "Show");
            egui::Grid::new("reference placement").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                let label = ui.label("Opacity");
                ui.add(crate::numexpr::slider(&mut reference.settings.opacity, 0.05..=1.0)).labelled_by(label.id);
                ui.end_row();
                let label = ui.label("Up");
                // Buttons, not a drop-down: the drop-down's list opens outside this menu, so a click on it closed the menu.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for up in crate::composer_reference::UpAxis::ALL {
                        ui.selectable_value(&mut reference.settings.up, up, up.label()).on_hover_text("The mesh's axis that points up: +Y for most scans and characters, +Z for Blender and Unreal exports");
                    }
                })
                .response
                .labelled_by(label.id);
                ui.end_row();
                ui.label("Size");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut reference.settings.fit_height, true, "Fit height").on_hover_text("Scaled to stand this tall (a person)");
                    ui.selectable_value(&mut reference.settings.fit_height, false, "Scale").on_hover_text("The mesh's own units times a factor (a model in cm: 0.01)");
                });
                ui.end_row();
                if reference.settings.fit_height {
                    let label = ui.label("Height");
                    ui.add(crate::numexpr::drag(&mut reference.settings.height).range(0.05..=200.0).speed(0.01)).labelled_by(label.id);
                } else {
                    let label = ui.label("Scale");
                    ui.horizontal(|ui| {
                        let speed = reference.settings.scale * 0.005;
                        ui.add(crate::numexpr::drag(&mut reference.settings.scale).range(1e-6..=1e6).speed(speed)).labelled_by(label.id);
                        for (factor, text) in [(0.01, "0.01"), (1.0, "1"), (100.0, "100")] {
                            ui.selectable_value(&mut reference.settings.scale, factor, text);
                        }
                    });
                }
                ui.end_row();
                ui.label("Feet at");
                ui.horizontal(|ui| {
                    for (axis, value) in reference.settings.offset.iter_mut().enumerate() {
                        ui.add(crate::numexpr::drag(value).speed(0.01)).on_hover_text(["x", "y", "z"][axis]);
                    }
                });
                ui.end_row();
                let label = ui.label("Turn");
                ui.add(crate::numexpr::drag(&mut reference.settings.yaw).range(-360.0..=360.0).speed(0.5).suffix("°")).labelled_by(label.id);
                ui.end_row();
            });
            ui.horizontal(|ui| {
                if ui.button("Frame all").clicked() {
                    frame = true;
                }
                if ui.button("Remove").clicked() {
                    remove = true;
                }
            });
        });
        if load
            && let Some(path) = rfd::FileDialog::new().add_filter("Mesh", &["obj", "ply", "stl", "gltf", "glb", "fbx"]).pick_file()
        {
            self.load_reference(path);
        }
        if remove {
            self.reference = None;
            self.status.clear();
        }
        if frame {
            self.frame_pending = true;
        }
    }

    fn viewport(&mut self, ui: &mut egui::Ui, format: wgpu::TextureFormat) {
        let rect = ui.available_rect_before_wrap();
        self.last_view = rect;
        crate::library::set_view_rect(rect);
        // While a pie menu is open, or a press closed one, the view leaves the pointer alone.
        if self.pointer_blocked && !ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
            self.pointer_blocked = false;
        }
        let blocked = self.pie.is_some() || self.pointer_blocked;
        let sense = if blocked { egui::Sense::hover() } else { egui::Sense::click_and_drag() };
        let response = ui.interact(rect, ui.scope_id().with("composer view"), sense);
        let ctx = ui.ctx().clone();
        let size = rect.size();
        let placing = self.is_placing();
        if placing && !blocked {
            self.update_place_spot(rect, response.hover_pos());
        }
        self.update_layer_meshes(&ctx);
        self.camera.ortho = self.ortho || self.axis_view;
        let scene = self.scene();
        let reference_bounds = self.reference.as_ref().filter(|r| r.settings.visible).map(|r| r.bounds());
        let frame_bounds = match (scene.bounds, reference_bounds) {
            (Some((lo, hi)), Some((rlo, rhi))) => Some(([0, 1, 2].map(|k| lo[k].min(rlo[k])), [0, 1, 2].map(|k| hi[k].max(rhi[k])))),
            (bounds, None) => bounds,
            (None, bounds) => bounds,
        };
        if self.frame_pending
            && let Some((lo, hi)) = frame_bounds
        {
            self.camera = self.camera.framing(lo, hi);
            self.frame_pending = false;
        }

        // The gizmo under the pointer, or a drag in progress.
        let geometry = if placing || self.tool == Tool::Array { None } else { self.gizmo_geometry(rect) };
        let array = if placing { None } else { self.array_handles(size) };
        let pointer = response.hover_pos().or_else(|| response.interact_pointer_pos());
        let hovered_axis = match (geometry, pointer, &self.drag) {
            (Some(g), Some(p), None) => self.hit_handle(&g, p - rect.min, size),
            _ => None,
        };
        let axis_letter = match (pointer, &self.drag) {
            (Some(p), None) if !crate::library::capturing() => axis_letters(rect, self.axis_screen()).iter().position(|l| l.distance(p) <= AXIS_BUTTON),
            _ => None,
        };
        // A selected lathe's profile points: dragging one reshapes the profile. They come before the gizmo.
        let lathe = if placing || self.bounding_box().is_some() { None } else { self.lathe_handles(size) };
        let hovered_lathe = match (pointer, &self.drag) {
            (Some(p), None) => Self::hit_lathe(&lathe, p - rect.min),
            _ => None,
        };
        let hovered_axis = hovered_axis.filter(|_| hovered_lathe.is_none());
        let hovered_array = match (pointer, &self.drag) {
            (Some(p), None) => Self::hit_array(&array, p - rect.min),
            _ => None,
        };
        // A spline's control points: the selected one's dot moves it and its ring sizes it; the others select.
        let handles = if placing { Vec::new() } else { self.point_handles(size) };
        let hovered_point = match (pointer, &self.drag) {
            (Some(p), None) => self.hit_point(&handles, p - rect.min),
            _ => None,
        };
        // A drag starts a few pixels after the button went down: the handle is the one under the press, and the
        // drag is measured from there.
        let press = ui.input(|i| i.pointer.press_origin());
        let grabbed_point = match press {
            Some(at) if response.drag_started_by(egui::PointerButton::Primary) => match self.hit_point(&handles, at - rect.min) {
                Some(PointHit::Move(path)) => Some((POINT_MOVE, at, path)),
                Some(PointHit::Size) => self.selection.clone().map(|path| (POINT_SIZE, at, path)),
                _ => None,
            },
            _ => None,
        };
        if let Some((axis, start, path)) = grabbed_point {
            // The point grabbed leads; the rest of the selection follows it.
            if self.selection.as_ref() != Some(&path)
                && let Some(primary) = self.selection.replace(path.clone())
            {
                self.also.retain(|p| *p != path);
                self.also.insert(0, primary);
            }
            if let Some((origin, _)) = self.point_world(&path)
                && let Some(node) = node_at(self.shapes(), &path)
            {
                let (position, scale) = (node.position, node.scale);
                let others = self.followers();
                self.drag = Some(Drag {
                    axis,
                    tool: self.tool,
                    start_pointer: start - rect.min.to_vec2(),
                    start_position: position,
                    start_rotation: IDENTITY,
                    start_scale: scale,
                    geometry: GizmoGeometry { origin, axes: IDENTITY, length: 1.0, parent: Xf { t: [0.0; 3], r: IDENTITY, s: 1.0 } },
                    view: self.camera,
                    others,
                    modal: false,
                });
            }
        }
        let grabbed_lathe = match press {
            Some(at) if response.drag_started_by(egui::PointerButton::Primary) => Self::hit_lathe(&lathe, at - rect.min).map(|k| (k, at)),
            _ => None,
        };
        if let Some((k, start)) = grabbed_lathe
            && let Some(h) = &lathe
            && let Some(frame) = self.lathe_frame()
            && let Some(node) = node_at(self.shapes(), &h.path)
        {
            let p = crate::sdf_model::lathe_profile(node)[k];
            self.drag = Some(Drag {
                axis: LATHE_POINT + k,
                tool: self.tool,
                start_pointer: start - rect.min.to_vec2(),
                start_position: [p[0], p[1], 0.0],
                start_rotation: IDENTITY,
                start_scale: node.scale,
                geometry: GizmoGeometry { origin: Self::lathe_world(&frame, node.scale, p), axes: IDENTITY, length: 1.0, parent: Xf { t: [0.0; 3], r: IDENTITY, s: 1.0 } },
                view: self.camera,
                others: Vec::new(),
                modal: false,
            });
        }
        let grabbed = match (geometry, press) {
            (Some(g), Some(at)) if grabbed_lathe.is_none() && response.drag_started_by(egui::PointerButton::Primary) => self.hit_handle(&g, at - rect.min, size).map(|axis| (axis, at)),
            _ => None,
        };
        if grabbed.is_some() && ui.input(|i| i.modifiers.alt) {
            // Alt-drag leaves the original where it was and drags a copy.
            self.duplicate_selected();
        }
        if let Some((axis, start)) = grabbed
            && let Some(g) = geometry
            && let Some(path) = &self.selection
            && let Some(node) = node_at(self.shapes(), path)
        {
            let (position, rotation, scale) = (node.position, euler_matrix(node.rotation), node.scale);
            let others = self.followers();
            self.drag = Some(Drag {
                axis,
                tool: self.tool,
                start_pointer: start - rect.min.to_vec2(),
                start_position: position,
                start_rotation: rotation,
                start_scale: scale,
                geometry: g,
                view: self.camera,
                others,
                modal: false,
            });
        }
        if response.drag_started_by(egui::PointerButton::Primary)
            && let Some(at) = press
            && let Some(id) = Self::hit_array(&array, at - rect.min)
        {
            self.grab_array(id, at - rect.min.to_vec2());
        }
        self.shift_transform(ui, rect, &response, blocked || placing, geometry);
        if !response.dragged_by(egui::PointerButton::Primary) {
            self.orbit_free = None;
        }
        if let Some(drag) = self.drag.clone() {
            if drag.modal {
                ctx.set_cursor_icon(egui::CursorIcon::Move);
            } else if response.dragged_by(egui::PointerButton::Primary) {
                if let Some(p) = response.interact_pointer_pos() {
                    self.apply_drag(&drag, p - rect.min.to_vec2(), size);
                }
            } else {
                self.drag = None;
            }
        } else if response.dragged_by(egui::PointerButton::Primary) && !ui.input(|i| i.modifiers.shift) {
            // With Alt the view snaps to an axis view (orthographic) when it comes close to one.
            let delta = response.drag_delta();
            let alt = ui.input(|i| i.modifiers.alt);
            let (yaw, pitch) = self.orbit_free.unwrap_or((self.camera.yaw, self.camera.pitch));
            let (yaw, pitch) = (yaw - delta.x as f64 * 0.01, (pitch + delta.y as f64 * 0.01).clamp(-1.5, 1.5));
            let snapped = if alt { snapped_view(yaw, pitch) } else { None };
            self.orbit_free = alt.then_some((yaw, pitch));
            if let Some((yaw, pitch)) = snapped {
                (self.camera.yaw, self.camera.pitch) = (yaw, pitch);
                self.axis_view = true;
            } else {
                if delta != egui::Vec2::ZERO {
                    self.axis_view = false;
                }
                (self.camera.yaw, self.camera.pitch) = (yaw, pitch);
            }
        } else if response.dragged_by(egui::PointerButton::Middle) || response.dragged_by(egui::PointerButton::Secondary) || (response.dragged_by(egui::PointerButton::Primary) && ui.input(|i| i.modifiers.shift)) {
            let delta = response.drag_delta();
            let per_pixel = self.camera.units_per_pixel(self.camera.target, size.y);
            let (_, right, up) = self.camera.basis();
            for axis in 0..3 {
                self.camera.target[axis] += (-right[axis] * delta.x as f64 + up[axis] * delta.y as f64) * per_pixel;
            }
        }
        if response.hovered() && placing {
            let events = ui.input(|i| i.events.clone());
            self.place_wheel(&events);
        } else if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.distance = (self.camera.distance * (1.0 - scroll as f64 * 0.002)).clamp(0.2, 500.0);
            }
        }
        if response.double_clicked() && !placing && hovered_array.is_none() {
            self.frame_pending = true;
        }
        // Ctrl-click adds to the selection or takes out of it; Shift-click picks the group the shape is in (Shift-drag pans).
        let (adding, whole_group) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        if placing && response.clicked_by(egui::PointerButton::Primary) && axis_letter.is_none() {
            self.place_here();
        } else if placing && response.clicked_by(egui::PointerButton::Secondary) {
            self.stop_placing();
        } else if response.clicked_by(egui::PointerButton::Primary)
            && let Some(axis) = axis_letter
        {
            self.look_down(axis, true);
        } else if response.clicked_by(egui::PointerButton::Primary)
            && let Some(id) = hovered_array
        {
            self.click_array(id, adding);
        } else if response.clicked_by(egui::PointerButton::Primary)
            && let Some(PointHit::Select(path)) = &hovered_point
        {
            if adding { self.toggle_selected(path.clone()) } else { self.select_only(Some(path.clone())) }
        } else if response.clicked_by(egui::PointerButton::Primary)
            && hovered_axis.is_none()
            && hovered_point.is_none()
            && hovered_lathe.is_none()
            && let Some(p) = response.interact_pointer_pos()
        {
            let local = p - rect.min;
            let ndc = [2.0 * local.x as f64 / size.x as f64 - 1.0, 1.0 - 2.0 * local.y as f64 / size.y as f64];
            let fields = self.fields();
            let picked = pick(&fields, &self.camera, ndc, size.x as f64 / size.y as f64)
                .map(|(layer, path)| if whole_group && path.len() > 1 { (layer, path[..path.len() - 1].to_vec()) } else { (layer, path) });
            match picked {
                // A selection spans one layer: a node of another layer starts a new one.
                Some((layer, path)) if adding && layer == self.layer => self.toggle_selected(path),
                Some((layer, path)) => {
                    self.layer = layer.min(self.file.layers.len().saturating_sub(1));
                    self.select_only(Some(path));
                }
                None if adding => {}
                None => self.select_only(None),
            }
        }

        // Draw: the GPU interprets the flattened tree straight into this rectangle.
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, egui::Color32::from_gray(30));
        let fits = scene.shape_count <= crate::composer_gpu::MAX_SHAPES && scene.ops.len() <= crate::composer_gpu::MAX_OPS && scene.stack_depth() <= 32;
        if fits {
            let aspect = size.x / size.y.max(1.0);
            let uniforms = Uniforms::new(&self.camera, aspect, &scene, (self.selection.is_some() || self.place.is_some()) && !crate::library::capturing()).with_colors(self.show_colors).with_patches(self.show_patches).with_steps(self.max_steps).with_shading(self.shading).with_occlusion(if self.occlusion.0 { self.occlusion.1 } else { 0.0 }).with_smoothing(self.smooth).with_curvature(if self.curvature.0 { self.curvature.1 } else { 0.0 }).with_grid(self.grid_shown().then_some((self.grid.minor, self.grid.major)));
            let reference = self.reference.as_ref().filter(|r| r.settings.visible).map(|r| ReferenceDraw { mesh: r.mesh.clone(), uniforms: ReferenceUniforms::new(&self.camera, aspect, r.model()), opacity: r.settings.opacity });
            let meshes: Vec<_> = self.meshed_layers().iter().filter_map(|l| self.layer_meshes.get(l).and_then(|e| e.mesh.clone())).collect();
            let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
            let layers = (!meshes.is_empty()).then(|| LayerDraw { meshes, uniforms: ReferenceUniforms::new(&self.camera, aspect, identity) });
            let look = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                // Without the camera: an orbit fills in over a few quarter frames (composer_gpu.rs) instead of halving the resolution.
                bytemuck::bytes_of(&uniforms.without_camera()).hash(&mut h);
                self.scene_serial.hash(&mut h);
                h.finish()
            };
            // While a drag changes the scene every frame, the view marches a quarter of its pixels and fills in the rest
            // (sharper than half the resolution at about the same cost, and its targets keep their size).
            let fast = crate::view::drag_scale(&ctx, 1.0, self.fast_drag, look, &mut self.last_look) < 1.0;
            let scale = ctx.pixels_per_point() * self.render_scale;
            let pixels = [(size.x * scale).round().max(1.0) as u32, (size.y * scale).round().max(1.0) as u32];
            painter.add(egui_wgpu::Callback::new_paint_callback(rect, ViewCallback { uniforms, scene: scene.clone(), version: self.scene_serial, format, pixels, reference, layers, fast, repaint: ctx.clone() }));
        } else {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "This composition is larger than the viewport can draw", egui::FontId::proportional(15.0), crate::tone::WARNING);
        }
        if self.shapes().is_empty() && self.reference.is_none() {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Add a shape from the hierarchy panel", egui::FontId::proportional(15.0), egui::Color32::from_gray(150));
        }
        let capturing = crate::library::capturing();
        if !capturing {
            let over = self.drag.is_none() && pointer.is_some_and(|p| over_axis_indicator(rect, p));
            self.draw_orientation(&painter, rect, axis_letter, over);
        }
        if !capturing {
            draw_hint(&painter, rect, &self.hint());
        }
        let active = self.drag.as_ref().map(|d| d.axis);
        if let Some(g) = geometry.filter(|_| !capturing) {
            self.draw_gizmo(&painter, rect, &g, hovered_axis.or(active));
        }
        if !capturing {
            let lit = match active {
                Some(POINT_MOVE) => self.selection.clone().map(PointHit::Move),
                Some(POINT_SIZE) => Some(PointHit::Size),
                _ => hovered_point.clone(),
            };
            self.draw_points(&painter, rect, &handles, lit.as_ref());
            if let Some(h) = &lathe {
                let lit = active.and_then(|a| a.checked_sub(LATHE_POINT)).or(hovered_lathe);
                Self::draw_lathe(&painter, rect, h, lit);
            }
            if let Some(a) = &array {
                Self::draw_array(&painter, rect, a, active.or(hovered_array));
            }
            if self.tool == Tool::Array && !placing {
                self.array_strip(ui, rect);
            }
        }
        if hovered_array.is_some() || hovered_axis.is_some() || hovered_point.is_some() || hovered_lathe.is_some() {
            ctx.set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

    /// The transform key (Q) held with a node selected and no button down: moving the pointer moves the node in the view's
    /// plane, turns it about the view's direction, or scales it, by the tool. Letting go of the key or a left click keeps
    /// it; a right click or Escape puts it back. Ctrl and Shift snap as in any drag.
    fn shift_transform(&mut self, ui: &egui::Ui, rect: egui::Rect, response: &egui::Response, blocked: bool, geometry: Option<GizmoGeometry>) {
        let (shift, buttons, keep, cancel, pointer) = ui.input(|i| {
            (
                crate::keymap::held_with_any_modifiers(i, Key::ComposerTransform),
                i.pointer.any_down(),
                i.pointer.button_pressed(egui::PointerButton::Primary),
                i.pointer.button_pressed(egui::PointerButton::Secondary) || i.key_pressed(egui::Key::Escape),
                i.pointer.latest_pos(),
            )
        });
        if !shift {
            self.shift_anchor = None;
            self.shift_spent = false;
        }
        if let Some(drag) = self.drag.clone().filter(|d| d.modal) {
            if cancel {
                if let Some(before) = self.shift_before.take() {
                    self.file = before;
                    self.touch();
                }
                self.drag = None;
                (self.pointer_blocked, self.shift_spent) = (true, true);
            } else if keep || !shift {
                self.drag = None;
                self.shift_before = None;
                (self.pointer_blocked, self.shift_spent) = (keep, shift);
            } else if let Some(p) = pointer {
                self.apply_drag(&drag, p - rect.min.to_vec2(), rect.size());
            }
            return;
        }
        if !shift || buttons || blocked || self.shift_spent || self.drag.is_some() || ui.ctx().egui_wants_keyboard_input() {
            if buttons {
                self.shift_anchor = None;
            }
            return;
        }
        let Some(p) = response.hover_pos() else { return };
        let Some(anchor) = self.shift_anchor else {
            self.shift_anchor = Some(p);
            return;
        };
        if p.distance(anchor) <= 3.0 {
            return;
        }
        let (Some(g), Some(path)) = (geometry, self.selection.clone()) else { return };
        let Some(node) = node_at(self.shapes(), &path) else { return };
        let (position, rotation, scale) = (node.position, euler_matrix(node.rotation), node.scale);
        let others = self.followers();
        self.shift_before = Some(self.file.clone());
        self.shift_anchor = None;
        let drag = Drag { axis: 3, tool: self.tool, start_pointer: anchor - rect.min.to_vec2(), start_position: position, start_rotation: rotation, start_scale: scale, geometry: g, view: self.camera, others, modal: true };
        self.apply_drag(&drag, p - rect.min.to_vec2(), rect.size());
        self.drag = Some(drag);
    }

    /// The hint at the foot of the view, for what is going on.
    fn hint(&self) -> Vec<Hint> {
        if self.pie.as_ref().is_some_and(|p| p.is_dragging()) {
            return vec![Hint::new(&["Move"], "change the value"), Hint::new(&["Click"], "keep it"), Hint::new(&["Esc", "/", "RMB"], "put it back")];
        }
        if let Some(pie) = &self.pie {
            return if pie.is_hover_mode() {
                vec![Hint::new(&["Release"], "choose the lit option (a number: drag it)"), Hint::new(&["Esc"], "close")]
            } else {
                vec![
                    Hint::new(&["Click"], "choose"),
                    Hint::new(&["1", "–", "9"], "option by number"),
                    Hint::new(&["Drag"], "change a value"),
                    Hint::new(&["Click"], "type a value"),
                    Hint::new(&["Esc"], "close"),
                ]
            };
        }
        if let Some(hint) = self.place_hint() {
            return hint;
        }
        let shift_does = match self.tool {
            Tool::Move => "move in the view",
            Tool::Rotate => "turn in the view",
            Tool::Scale => "scale",
            Tool::Array => "",
        };
        if self.drag.as_ref().is_some_and(|d| d.modal) {
            return vec![Hint::status(format!("{}: {shift_does}", crate::keymap::text(Key::ComposerTransform))), Hint::new(&["Click", "/", "Release"], "keep"), Hint::new(&["RMB", "/", "Esc"], "cancel")];
        }
        if self.tool == Tool::Array && self.selection.is_some() && self.place.is_none() {
            let mut hints = vec![
                Hint::new(&["Drag"], "+ for copies, dot for spacing"),
                Hint::new(&["Click"], "+ one more"),
                Hint::new(&["Ctrl", "Click"], "+ one less"),
                Hint::key(Key::ToolArray, "linear or radial"),
                Hint::key(Key::ToolMove, "move"),
            ];
            if !self.snap {
                hints.push(Hint::key(Key::ComposerSnap, "snap"));
            }
            return hints;
        }
        if self.place.is_none() && self.bounding_box().is_some() {
            let mut hints = vec![
                Hint::new(&["Drag"], "a dot for one side, a corner for all"),
                Hint::new(&["Alt", "Drag"], "a copy"),
                Hint::key(Key::ToolScale, "scale handles"),
                Hint::key(Key::ToolMove, "move"),
            ];
            hints.extend(if self.snap { vec![Hint::key(Key::ComposerSnap, "snap off"), Hint::new(&["Ctrl"], "coarse"), Hint::new(&["Shift"], "fine")] } else { vec![Hint::key(Key::ComposerSnap, "snap")] });
            return hints;
        }
        // The bar is one line, cut where the view ends: the most useful hints first. With nothing selected, how to
        // get around and add; with a selection, what to do with it.
        let mut hints = if self.selection.is_none() {
            vec![
                Hint::new(&["Drag"], "orbit"),
                Hint::new(&["Shift", "Drag", "/", "RMB"], "pan"),
                Hint::new(&["Wheel"], "zoom"),
                Hint::new(&["Click"], "select"),
                Hint::new(&["Shift", "Click"], "group"),
                Hint::key(Key::PieShape, "add"),
                Hint::key(Key::ComposerFrameAll, "frame"),
                Hint::new(&["1", "3", "7"], "views"),
                Hint::new(&["Alt", "Drag"], "snap view"),
            ]
        } else {
            let mut hints = vec![Hint::key(Key::ComposerTransform, shift_does)];
            if self.tool == Tool::Scale {
                hints.push(Hint::key(Key::ToolScale, "bounding box"));
            }
            if !self.also.is_empty() {
                hints.push(Hint::key(Key::PieAlign, "align to green"));
            }
            hints.extend([
                Hint::key(Key::PieShape, "shape"),
                Hint::key(Key::PieFunction, "operation"),
                Hint::key(Key::PieDetails, "details"),
                Hint::new(&["Ctrl", "Click"], "add or remove"),
                Hint::key(Key::ComposerFrameSelection, "frame"),
                Hint::key(Key::HideSelected, "hide"),
            ]);
            hints
        };
        if self.snap {
            hints.extend([Hint::key(Key::ComposerSnap, "snap off"), Hint::new(&["Ctrl"], "coarse"), Hint::new(&["Shift"], "fine")]);
        } else {
            hints.push(Hint::key(Key::ComposerSnap, "snap"));
        }
        hints.push(Hint::key(Key::PieMain, "menus"));
        hints
    }

    /// The grid and snap menu on the toolbar: snapping on or off, and the grid an axis view draws.
    fn grid_menu(&mut self, ui: &mut egui::Ui) {
        egui_extras::install_image_loaders(ui.ctx());
        let tint = ui.visuals().widgets.inactive.fg_stroke.color;
        let lit = self.snap || self.grid.show;
        let button = egui::Button::image(crate::icons::image("snap", 16.0, tint)).min_size(egui::vec2(24.0, 24.0)).selected(lit);
        let response = ui.add(button).on_hover_text("Grid and snapping");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Grid and snapping"));
        egui::Popup::menu(&response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_width(220.0);
            ui.checkbox(&mut self.snap, format!("Snap ({})", crate::keymap::text(Key::ComposerSnap)))
                .on_hover_text("Move and scale in steps of 0.05, rotate in steps of 15 degrees. While dragging, Ctrl snaps to 0.1 and 45 degrees and Shift to 0.01 and 15 degrees");
            ui.separator();
            ui.checkbox(&mut self.grid.show, "Grid in axis views").on_hover_text("A grid behind the shapes while the view looks orthographically down an axis (an axis letter, 1 3 7, or Alt while orbiting)");
            ui.add_enabled_ui(self.grid.show, |ui| {
                egui::Grid::new("composer grid spacing").num_columns(2).show(ui, |ui| {
                    ui.label("Major lines every");
                    ui.add(crate::numexpr::drag(&mut self.grid.major).range(0.001..=1000.0).speed(0.01).suffix(" units"));
                    ui.end_row();
                    ui.label("Minor lines every");
                    ui.add(crate::numexpr::drag(&mut self.grid.minor).range(0.0001..=1000.0).speed(0.001).suffix(" units"));
                    ui.end_row();
                });
                if ui.add_enabled(self.grid != Grid { show: self.grid.show, ..Grid::default() }, egui::Button::new("Reset to 1 and 0.1")).clicked() {
                    self.grid = Grid { show: self.grid.show, ..Grid::default() };
                }
            });
        });
    }

    /// Whether the grid is drawn: on, and the view orthographic and looking straight down an axis.
    fn grid_shown(&self) -> bool {
        let (forward, _, _) = self.camera.basis();
        self.grid.show && self.camera.ortho && forward.iter().any(|f| f.abs() > 0.9999)
    }

    /// Where each axis points on screen, as `draw_axis_indicator` takes it.
    fn axis_screen(&self) -> [[f64; 2]; 3] {
        let (_, right, up) = self.camera.basis();
        [0, 1, 2].map(|axis| {
            let mut world = [0.0; 3];
            world[axis] = 1.0;
            [dot(world, right), dot(world, up)]
        })
    }

    fn draw_orientation(&self, painter: &egui::Painter, rect: egui::Rect, lit: Option<usize>, hovered: bool) {
        draw_axis_indicator(painter, rect, self.axis_screen(), lit, hovered);
        if lit.is_some() {
            painter.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    /// Looks from the positive end of `axis` towards the target, orthographically until the view is orbited. With `flip`,
    /// an orthographic view already looking down this axis turns to look from the other end.
    fn look_down(&mut self, axis: usize, flip: bool) {
        use std::f64::consts::{FRAC_PI_2, PI};
        let eye = self.camera.eye();
        let along = (eye[axis] - self.camera.target[axis]) / self.camera.eye_distance();
        let negative = flip && self.camera.ortho && along > 0.999;
        // Just short of straight down: the camera's right comes from its forward and the world's up.
        let (yaw, pitch) = match (axis, negative) {
            (0, false) => (FRAC_PI_2, 0.0),
            (0, true) => (-FRAC_PI_2, 0.0),
            (1, false) => (0.0, FRAC_PI_2 - 1e-4),
            (1, true) => (0.0, -(FRAC_PI_2 - 1e-4)),
            (_, false) => (0.0, 0.0),
            (_, true) => (PI, 0.0),
        };
        self.camera.yaw = yaw;
        self.camera.pitch = pitch;
        self.axis_view = true;
    }

    fn handle_segment(&self, g: &GizmoGeometry, axis: usize, size: egui::Vec2) -> Option<(egui::Pos2, egui::Pos2)> {
        let view = [size.x, size.y];
        let a = self.camera.project(g.origin, view)?;
        let tip = [0, 1, 2].map(|k| g.origin[k] + g.axes[axis][k] * g.length);
        let b = self.camera.project(tip, view)?;
        Some((egui::pos2(a[0], a[1]), egui::pos2(b[0], b[1])))
    }

    fn ring_points(&self, g: &GizmoGeometry, axis: usize, size: egui::Vec2) -> Vec<egui::Pos2> {
        let (u, v) = (g.axes[(axis + 1) % 3], g.axes[(axis + 2) % 3]);
        let radius = g.length * 0.85;
        (0..=48)
            .filter_map(|k| {
                let angle = k as f64 / 48.0 * std::f64::consts::TAU;
                let (s, c) = angle.sin_cos();
                let p = [0, 1, 2].map(|i| g.origin[i] + (u[i] * c + v[i] * s) * radius);
                self.camera.project(p, [size.x, size.y]).map(|q| egui::pos2(q[0], q[1]))
            })
            .collect()
    }

    /// The corners on screen of the small square that moves in the plane across `axis` (the other two axes).
    fn plane_corners(&self, g: &GizmoGeometry, axis: usize, size: egui::Vec2) -> Option<[egui::Pos2; 4]> {
        let (u, v) = (g.axes[(axis + 1) % 3], g.axes[(axis + 2) % 3]);
        let (near, far) = (g.length * PLANE_NEAR, g.length * PLANE_FAR);
        let mut corners = [egui::Pos2::ZERO; 4];
        for (corner, (a, b)) in corners.iter_mut().zip([(near, near), (far, near), (far, far), (near, far)]) {
            let world = [0, 1, 2].map(|k| g.origin[k] + u[k] * a + v[k] * b);
            let at = self.camera.project(world, [size.x, size.y])?;
            *corner = egui::pos2(at[0], at[1]);
        }
        Some(corners)
    }

    fn hit_handle(&self, g: &GizmoGeometry, pointer: egui::Vec2, size: egui::Vec2) -> Option<usize> {
        let p = egui::pos2(pointer.x, pointer.y);
        if let Some(shown) = self.bounding_box() {
            return self.hit_box(&shown, p, size);
        }
        if self.tool == Tool::Move {
            // The white dot in the middle moves in the view's plane.
            if let Some(c) = self.camera.project(g.origin, [size.x, size.y])
                && (p - egui::pos2(c[0], c[1])).length() < 7.0
            {
                return Some(3);
            }
            for axis in 0..3 {
                if let Some(corners) = self.plane_corners(g, axis, size)
                    && inside_quad(&corners, p)
                {
                    return Some(4 + axis);
                }
            }
        }
        let mut best: Option<(f32, usize)> = None;
        for axis in 0..4 {
            let distance = if axis == 3 {
                // The middle box of the scale gizmo scales all three axes together.
                if self.tool != Tool::Scale {
                    continue;
                }
                match self.camera.project(g.origin, [size.x, size.y]) {
                    Some(c) => (p - egui::pos2(c[0], c[1])).length(),
                    None => f32::MAX,
                }
            } else if self.tool == Tool::Rotate {
                let points = self.ring_points(g, axis, size);
                points.windows(2).map(|w| point_to_segment(p, w[0], w[1])).fold(f32::MAX, f32::min)
            } else {
                match self.handle_segment(g, axis, size) {
                    Some((a, b)) => point_to_segment(p, a, b),
                    None => f32::MAX,
                }
            };
            // The middle handle wins only when the pointer is really on it, so the axes stay easy to grab.
            let reach = if axis == 3 { 7.0 } else { 9.0 };
            if distance < reach && best.is_none_or(|(d, _)| distance < d || axis == 3) {
                best = Some((distance, axis));
            }
        }
        best.map(|(_, axis)| axis)
    }

    fn draw_gizmo(&self, painter: &egui::Painter, rect: egui::Rect, g: &GizmoGeometry, highlighted: Option<usize>) {
        let size = rect.size();
        if let Some(shown) = self.bounding_box() {
            self.draw_box(painter, rect, &shown, highlighted);
            return;
        }
        if self.tool == Tool::Move {
            for axis in 0..3 {
                if let Some(corners) = self.plane_corners(g, axis, size) {
                    let lit = highlighted == Some(4 + axis);
                    let alpha = if lit { 200 } else { 110 };
                    let base = axis_color(axis);
                    let fill = egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
                    let points: Vec<egui::Pos2> = corners.iter().map(|c| *c + rect.min.to_vec2()).collect();
                    painter.add(egui::Shape::convex_polygon(points, fill, egui::Stroke::new(1.5, if lit { egui::Color32::WHITE } else { base })));
                }
            }
        }
        for axis in 0..3 {
            let lit = highlighted == Some(axis);
            let color = if lit { egui::Color32::WHITE } else { axis_color(axis) };
            let stroke = egui::Stroke::new(if lit { 3.5 } else { 2.5 }, color);
            if self.tool == Tool::Rotate {
                let points: Vec<egui::Pos2> = self.ring_points(g, axis, size).into_iter().map(|p| p + rect.min.to_vec2()).collect();
                painter.add(egui::Shape::line(points, stroke));
            } else if let Some((a, b)) = self.handle_segment(g, axis, size) {
                let (a, b) = (a + rect.min.to_vec2(), b + rect.min.to_vec2());
                painter.line_segment([a, b], stroke);
                if self.tool == Tool::Scale {
                    painter.rect_filled(egui::Rect::from_center_size(b, egui::vec2(9.0, 9.0)), 1.0, color);
                } else {
                    // An arrow head, so a move handle cannot be mistaken for a scale handle.
                    let direction = (b - a).normalized();
                    let side = egui::vec2(-direction.y, direction.x);
                    let tip = b + direction * 10.0;
                    let base = b - direction * 4.0;
                    painter.add(egui::Shape::convex_polygon(vec![tip, base + side * 6.5, base - side * 6.5], color, egui::Stroke::NONE));
                }
            }
        }
        if let Some(c) = self.camera.project(g.origin, [size.x, size.y]) {
            let center = egui::pos2(c[0], c[1]) + rect.min.to_vec2();
            if self.tool == Tool::Scale {
                let lit = highlighted == Some(3);
                painter.rect_filled(egui::Rect::from_center_size(center, egui::vec2(11.0, 11.0)), 2.0, if lit { egui::Color32::WHITE } else { egui::Color32::from_gray(210) });
            } else {
                let lit = highlighted == Some(3);
                if lit && self.tool == Tool::Rotate {
                    // Turning about the view's direction: a ring around the middle.
                    painter.circle_stroke(center, 46.0, egui::Stroke::new(2.0, egui::Color32::WHITE));
                }
                painter.circle_filled(center, if lit { 5.5 } else { 3.5 }, egui::Color32::WHITE);
                if lit && self.tool == Tool::Move {
                    painter.circle_stroke(center, 9.0, egui::Stroke::new(1.5, egui::Color32::WHITE));
                }
            }
        }
    }

    fn apply_drag(&mut self, drag: &Drag, pointer: egui::Pos2, size: egui::Vec2) {
        if let Some(code) = drag.axis.checked_sub(bounding::BOX_HANDLE) {
            self.apply_box_drag(drag, code, pointer, size);
            self.follow(drag);
            return;
        }
        if drag.axis >= array::ARRAY_HANDLE {
            self.apply_array_drag(drag, pointer, size);
            return;
        }
        if let Some(k) = drag.axis.checked_sub(LATHE_POINT) {
            self.apply_lathe_drag(drag, k, pointer, size);
            return;
        }
        if drag.axis == POINT_MOVE || drag.axis == POINT_SIZE {
            self.apply_point_drag(drag, pointer, size);
        } else {
            self.apply_gizmo_drag(drag, pointer, size);
        }
        self.follow(drag);
    }

    fn apply_gizmo_drag(&mut self, drag: &Drag, pointer: egui::Pos2, size: egui::Vec2) {
        let g = &drag.geometry;
        let view = [size.x, size.y];
        let origin = self.camera.project(g.origin, view).map(|p| egui::pos2(p[0], p[1]));
        let Some(path) = self.selection.clone() else { return };
        let snapper = self.snapper();
        let assembly = self.assembly_index();
        let Some(node) = self.file.assemblies.get_mut(assembly).and_then(|a| node_at_mut(&mut a.shapes, &path)) else { return };
        let is_group = node.kind == "group";
        let snapped = |value: f64, kind: Snap| snapper.to(value, kind);
        if drag.tool == Tool::Scale && drag.axis == 3 {
            // Dragging right grows, left shrinks; 100 pixels is a factor of e.
            let factor = ((pointer.x - drag.start_pointer.x) as f64 / 100.0).exp();
            for axis in 0..3 {
                node.scale[axis] = snapped((drag.start_scale[axis].abs() * factor).max(0.001), Snap::Length).max(0.001);
            }
            if is_group {
                let uniform = node.scale[0];
                node.scale = [uniform; 3];
            }
            // The signs are a flip (see `flip_node`); scaling keeps them.
            let flips = signs(drag.start_scale);
            node.scale = [0, 1, 2].map(|k| node.scale[k] * flips[k]);
            self.touch();
            return;
        }
        if drag.tool == Tool::Move && drag.axis >= 3 {
            // A plane square moves in its plane; the middle (axis 3), in the view's plane through the shape.
            let normal = if drag.axis == 3 { drag.view.basis().0 } else { g.axes[drag.axis - 4] };
            let plane_hit = |at: egui::Pos2| -> Option<V3> {
                let ndc = [2.0 * at.x as f64 / size.x as f64 - 1.0, 1.0 - 2.0 * at.y as f64 / size.y as f64];
                let (from, direction) = drag.view.ray(ndc, size.x as f64 / size.y as f64);
                let facing = dot(direction, normal);
                if facing.abs() < 1e-6 {
                    return None;
                }
                let t = dot([g.origin[0] - from[0], g.origin[1] - from[1], g.origin[2] - from[2]], normal) / facing;
                Some([0, 1, 2].map(|k| from[k] + direction[k] * t))
            };
            let (Some(start), Some(now)) = (plane_hit(drag.start_pointer), plane_hit(pointer)) else { return };
            let world = [0, 1, 2].map(|k| (now[k] - start[k]) / g.parent.s.max(1e-9));
            let local = into_frame(&g.parent.r, world);
            node.position = [0, 1, 2].map(|k| snapped(drag.start_position[k] + local[k], Snap::Length));
            self.touch();
            return;
        }
        match drag.tool {
            Tool::Move | Tool::Scale => {
                let tip = [0, 1, 2].map(|k| g.origin[k] + g.axes[drag.axis][k] * g.length);
                let (Some(a), Some(b)) = (origin, drag.view.project(tip, view).map(|p| egui::pos2(p[0], p[1]))) else { return };
                let screen_axis = b - a;
                let pixels_per_unit = (screen_axis.length() as f64 / g.length).max(1e-6);
                let along = ((pointer - drag.start_pointer).dot(screen_axis.normalized()) as f64) / pixels_per_unit;
                let parent_units = along / g.parent.s.max(1e-9);
                if drag.tool == Tool::Move {
                    let direction = into_frame(&g.parent.r, g.axes[drag.axis]);
                    node.position = [0, 1, 2].map(|k| snapped(drag.start_position[k] + direction[k] * parent_units, Snap::Length));
                } else if is_group {
                    let factor = (along / g.length).exp();
                    node.scale = drag.start_scale.map(|s| (s.abs() * factor).max(0.001) * s.signum());
                } else {
                    let start = drag.start_scale[drag.axis];
                    node.scale[drag.axis] = snapped((start.abs() + 2.0 * parent_units).max(0.001), Snap::Length).max(0.001) * signs(drag.start_scale)[drag.axis];
                }
            }
            // Has its own handles (`apply_array_drag`).
            Tool::Array => {}
            Tool::Rotate => {
                let Some(center) = origin else { return };
                let before = drag.start_pointer - center;
                let after = pointer - center;
                let mut delta = (after.y.atan2(after.x) - before.y.atan2(before.x)) as f64;
                while delta > std::f64::consts::PI {
                    delta -= std::f64::consts::TAU;
                }
                while delta < -std::f64::consts::PI {
                    delta += std::f64::consts::TAU;
                }
                let (forward, ..) = drag.view.basis();
                if drag.axis == 3 {
                    // About the view's direction, so the shape turns on screen as the pointer goes round it.
                    let angle = snapped(delta, Snap::Angle);
                    let turn = axis_angle(into_frame(&g.parent.r, forward), angle);
                    node.rotation = euler_from_matrix(&mat_mul(&turn, &drag.start_rotation));
                    self.touch();
                    return;
                }
                let angle = if dot(g.axes[drag.axis], forward) < 0.0 { -delta } else { delta };
                let angle = snapped(angle, Snap::Angle);
                let rotated = mat_mul(&drag.start_rotation, &axis_rotation(drag.axis, angle));
                node.rotation = euler_from_matrix(&rotated);
            }
        }
        self.touch();
    }

    // ---- the whole tab ----

    /// The tab's button bar (drawn by the app above the library drawer, like every tab's).
    pub fn toolbar(&mut self, ui: &mut egui::Ui, pv: &mut crate::Preview) {
        let (mut scale, mut steps, mut occlusion, mut curvature, mut smooth, mut ortho) = (self.render_scale, self.max_steps, self.occlusion, self.curvature, self.smooth, self.ortho);
        crate::toolbar::bar(ui, "composer toolbar", |ui| {
            match crate::toolbar::file_buttons(ui, "composition") {
                Some(crate::toolbar::FileAction::New) => self.request(Pending::New),
                Some(crate::toolbar::FileAction::Open) => self.request(Pending::Open),
                Some(crate::toolbar::FileAction::Save) => self.save(false),
                Some(crate::toolbar::FileAction::SaveAs) => self.save(true),
                None => {}
            }
            ui.separator();
            match crate::toolbar::undo_buttons(ui, !self.undo.is_empty(), !self.redo.is_empty()) {
                Some(false) => self.undo(),
                Some(true) => self.redo(),
                None => {}
            }
            ui.separator();
            if crate::icons::button(ui, "export", "Export mesh…", None, self.export_job.is_none()).on_hover_text("Write the visible layers as an OBJ or PLY mesh").clicked() {
                self.export_mesh();
            }
            ui.add(crate::numexpr::drag(&mut self.export_samples).range(48..=640).speed(2.0).suffix(" samples")).on_hover_text("Samples along the longest side of the mesh extraction: more is finer and slower");
            ui.separator();
            for (tool, name, icon, action) in [(Tool::Move, "Move", "move", Key::ToolMove), (Tool::Rotate, "Rotate", "rotate", Key::ToolRotate), (Tool::Scale, "Scale", "scale", Key::ToolScale), (Tool::Array, "Array", "array", Key::ToolArray)] {
                let key = crate::keymap::text(action);
                let shown = key.split(" / ").next().unwrap_or_default();
                if crate::icons::key_button(ui, icon, name, shown, self.tool == tool).on_hover_text(if tool == Tool::Scale { format!("{name} ({key}); again for a bounding box to resize by") } else { format!("{name} ({key})") }).clicked() {
                    self.pick_tool(tool);
                }
            }
            ui.separator();
            if crate::icons::button(ui, "local", "Local", Some(self.space == Space::Local), true).on_hover_text("Gizmo follows the shape's own axes").clicked() {
                self.space = Space::Local;
            }
            if crate::icons::button(ui, "global", "Global", Some(self.space == Space::Global), true).on_hover_text("Move along the world's axes").clicked() {
                self.space = Space::Global;
            }
            self.grid_menu(ui);
            if crate::icons::button(ui, "paint", "Colours", Some(self.show_colors), true).on_hover_text("Draw the shapes in the colours stored in the file").clicked() {
                self.show_colors = !self.show_colors;
            }
            if crate::icons::button(ui, "patches", "Patches", Some(self.show_patches), true).on_hover_text("Colour each patch of the surface: one per shape, face (a cap is everything beyond the plane half a round width inside the end face), and side of the shape's axis planes (a stretched shape is cut into more tiles along its length)").clicked() {
                self.show_patches = !self.show_patches;
            }
            ui.separator();
            if crate::icons::button(ui, "frame", "Frame", None, true).on_hover_text(format!("Fit the view to the scene ({})", crate::keymap::text(Key::ComposerFrameAll))).clicked() {
                self.frame_pending = true;
            }
            let reference_button = crate::icons::button(ui, "reference", "Reference model", Some(self.reference.is_some()), true).on_hover_text("A mesh to model on top of, such as a character from ZBrush: shown in the viewport, never saved or exported");
            self.reference_menu(&reference_button);
            ui.separator();
            self.status_ui(ui);
        }, |ui| {
            crate::props::look_button(ui, pv, true, Some((&mut occlusion, &mut curvature, &mut ortho)));
            crate::toolbar::quality_button(ui, &mut scale, &mut steps, Some(&mut smooth));
        });
        (self.render_scale, self.max_steps, self.occlusion, self.curvature, self.smooth, self.ortho) = (scale, steps, occlusion, curvature, smooth, ortho);
    }

    /// The file name and the last thing the composer did, at the end of its button bar.
    pub fn status_ui(&self, ui: &mut egui::Ui) {
        let title = self.path.as_ref().and_then(|p| p.file_name()).map_or("untitled".to_string(), |n| n.to_string_lossy().into_owned());
        ui.weak(format!("{title}{}", if self.modified { " *" } else { "" }));
        if !self.status.is_empty() {
            crate::tone::label(ui, &self.status);
        }
    }

    /// The tab; `pv` holds the viewport material and lighting every tab shares.
    pub fn show(&mut self, ui: &mut egui::Ui, format: wgpu::TextureFormat, pv: &mut crate::Preview) {
        let ctx = ui.ctx().clone();
        egui_extras::install_image_loaders(&ctx);
        self.snap_keys = ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
        let pie_was_open = self.pie.is_some();
        let pie_key = self.pie_keys(&ctx);
        if !pie_was_open && !pie_key && self.is_placing() && !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stop_placing();
        }
        // While a pie menu is open its number keys choose options, and the view's shortcuts wait.
        if !ctx.egui_wants_keyboard_input() && !pie_was_open && !pie_key {
            for (action, tool) in [(Key::ToolMove, Tool::Move), (Key::ToolRotate, Tool::Rotate), (Key::ToolScale, Tool::Scale)] {
                if ctx.input(|i| pressed(i, action)) {
                    self.pick_tool(tool);
                }
            }
            if ctx.input(|i| pressed(i, Key::ToolArray)) {
                self.array_key();
            }
            let (undo, redo, delete, frame) = ctx.input(|i| (pressed(i, Key::Undo), pressed(i, Key::Redo), pressed(i, Key::Delete), pressed(i, Key::ComposerFrameAll)));
            if undo {
                self.undo();
            }
            if redo {
                self.redo();
            }
            if delete {
                self.delete_selected();
            }
            if ctx.input(|i| pressed(i, Key::ComposerSnap)) {
                self.snap = !self.snap;
            }
            if ctx.input(|i| pressed(i, Key::IsolateLayer)) {
                self.toggle_isolate();
            }
            if ctx.input(|i| pressed(i, Key::HideSelected)) {
                self.toggle_selected_hidden();
            }
            if ctx.input(|i| pressed(i, Key::ShowAll)) {
                self.show_all();
            }
            let (duplicate, group) = ctx.input(|i| (pressed(i, Key::Duplicate), pressed(i, Key::Group)));
            if duplicate {
                self.duplicate_selected();
            }
            if group {
                self.group_selected();
            }
            if frame {
                self.frame_pending = true;
            }
            let (up, down) = ctx.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
            if (up != down) && self.step_selection(if down { 1 } else { -1 }) {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("composer reveal selection"), true));
            }
            // Looking straight down an axis: 1 front, 3 right, 7 top.
            for (action, axis) in [(Key::ViewFront, 2), (Key::ViewRight, 0), (Key::ViewTop, 1)] {
                if ctx.input(|i| pressed(i, action)) {
                    self.look_down(axis, false);
                }
            }
            if ctx.input(|i| pressed(i, Key::ComposerFrameSelection)) {
                let rect = self.last_view;
                self.frame_selection(rect);
            }
        }
        let (save_as, save, open) = ctx.input(|i| (pressed(i, Key::SaveAs), pressed(i, Key::Save), pressed(i, Key::Open)));
        if save_as {
            self.save(true);
        } else if save {
            self.save(false);
        }
        if open {
            self.request(Pending::Open);
        }
        if ctx.input(|i| pressed(i, Key::New)) {
            self.request(Pending::New);
        }        for dropped in ctx.input(|i| i.raw.dropped_files.clone()) {
            let path = dropped.path().to_path_buf();
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("sdf")) {
                self.request(Pending::Path(path));
            }
        }
        if let Some(action) = self.pending.clone() {
            let mut answer = None;
            egui::Window::new("Unsaved changes").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(&ctx, |ui| {
                ui.label("The composition has changes that are not saved.");
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        answer = Some(Answer::Save);
                    }
                    if ui.button("Discard").clicked() {
                        answer = Some(Answer::Discard);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(Answer::Cancel);
                    }
                });
            });
            match answer {
                Some(Answer::Save) => {
                    self.save(false);
                    if !self.modified {
                        self.pending = None;
                        self.run(action);
                    }
                }
                Some(Answer::Discard) => {
                    self.pending = None;
                    self.modified = false;
                    self.run(action);
                }
                Some(Answer::Cancel) => self.pending = None,
                None => {}
            }
        }

        self.poll_reference(&ctx);
        if let Some(job) = &self.export_job
            && let Ok(message) = job.try_recv()
        {
            self.status = message;
            self.export_job = None;
        }
        if self.export_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        egui::Panel::left("composer hierarchy").default_size(280.0).show(ui, |ui| {
            let _p = crate::profile::scope("composer: hierarchy");
            self.hierarchy(ui)
        });
        egui::Panel::right("composer inspector").default_size(300.0).show(ui, |ui| {
            let _p = crate::profile::scope("composer: inspector");
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.inspector(ui));
        });
        self.shading = pv.shading();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            let _p = crate::profile::scope("composer: viewport");
            self.viewport(ui, format)
        });
        self.pie_ui(&ctx, pv);
        // A number dragged in a pie menu moves with the button up: one undo step when it is clicked.
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.pie.as_ref().is_some_and(|p| p.is_dragging()) || self.drag.as_ref().is_some_and(|d| d.modal);
        self.commit_if_settled(pointer_down);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(c: &Composer) -> usize {
        c.shapes().len()
    }

    #[test]
    fn euler_angles_survive_a_round_trip_through_a_matrix() {
        for angles in [[0.3, -0.5, 1.1], [-1.2, 0.4, 2.9], [0.0, 0.0, 0.0], [3.0, 0.2, -2.0]] {
            let back = euler_from_matrix(&euler_matrix(angles));
            let (a, b) = (euler_matrix(angles), euler_matrix(back));
            for i in 0..3 {
                for j in 0..3 {
                    assert!((a[i][j] - b[i][j]).abs() < 1e-9, "{angles:?}");
                }
            }
        }
    }

    fn distance_of(c: &Composer, p: V3) -> f64 {
        layer_fields(&c.file)[0].distance(p).unwrap()
    }

    /// `p` mirrored along a parent axis about `centre`.
    fn mirrored(p: V3, axis: usize, centre: V3) -> V3 {
        let mut m = p;
        m[axis] = 2.0 * centre[axis] - p[axis];
        m
    }

    const PROBES: [V3; 6] = [[0.9, 0.1, -0.2], [-0.3, 0.7, 0.4], [0.2, -0.6, 0.8], [1.4, 0.3, 0.1], [0.0, 0.0, 0.0], [-0.8, -0.5, -0.9]];

    #[test]
    fn flipping_from_no_rotation_matches_sdf_modeler() {
        use std::f64::consts::PI;
        for (axis, rotation) in [(0, [PI, 0.0, PI]), (1, [PI, 0.0, 0.0]), (2, [0.0, 0.0, 0.0])] {
            let mut node = new_shape("cube");
            flip_node(&mut node, axis);
            let (want, got) = (euler_matrix(rotation), euler_matrix(node.rotation));
            for i in 0..3 {
                for j in 0..3 {
                    assert!((want[i][j] - got[i][j]).abs() < 1e-9, "axis {axis}: {:?}", node.rotation);
                }
            }
            assert_eq!(node.scale, [1.0, 1.0, -1.0], "axis {axis}");
        }
    }

    #[test]
    fn a_flip_mirrors_an_asymmetric_shape_and_twice_undoes_it() {
        // A prism and a coned cube are not symmetric, so a rotation alone could not mirror them.
        for (brush, extra) in [("prism", None), ("cube", Some(("cone", 0.6)))] {
            for axis in 0..3 {
                let mut c = Composer::default();
                let mut node = new_shape(brush);
                if let Some((key, value)) = extra {
                    node.set(key, Value::from(value));
                }
                node.position = [0.4, 0.2, -0.3];
                node.rotation = [0.3, -0.5, 1.1];
                node.scale = [1.2, 0.8, 1.5];
                c.add_node(node.clone());
                let before: Vec<f64> = PROBES.iter().map(|p| distance_of(&c, *p)).collect();
                flip_node(&mut c.file.assemblies[0].shapes[0], axis);
                for (p, d) in PROBES.iter().zip(&before) {
                    let after = distance_of(&c, mirrored(*p, axis, node.position));
                    assert!((after - d).abs() < 1e-9, "{brush} axis {axis} at {p:?}: {after} != {d}");
                }
                flip_node(&mut c.file.assemblies[0].shapes[0], axis);
                let again = &c.file.assemblies[0].shapes[0];
                let (a, b) = (euler_matrix(again.rotation), euler_matrix(node.rotation));
                for i in 0..3 {
                    for j in 0..3 {
                        assert!((a[i][j] - b[i][j]).abs() < 1e-9, "{brush} axis {axis}: rotation not restored");
                    }
                }
                assert_eq!(again.scale, node.scale);
            }
        }
    }

    #[test]
    fn flipping_a_group_mirrors_its_children() {
        for axis in 0..3 {
            let mut c = Composer::default();
            let mut prism = new_shape("prism");
            prism.position = [0.5, 0.3, 0.2];
            prism.rotation = [0.2, 0.7, -0.4];
            c.add_node(prism);
            c.group_selected();
            let group = &mut c.file.assemblies[0].shapes[0];
            group.position = [0.1, -0.2, 0.3];
            group.rotation = [0.5, 0.1, 0.9];
            let centre = group.position;
            let before: Vec<f64> = PROBES.iter().map(|p| distance_of(&c, *p)).collect();
            flip_node(&mut c.file.assemblies[0].shapes[0], axis);
            for (p, d) in PROBES.iter().zip(&before) {
                let after = distance_of(&c, mirrored(*p, axis, centre));
                assert!((after - d).abs() < 1e-9, "axis {axis} at {p:?}: {after} != {d}");
            }
        }
    }

    #[test]
    fn becoming_a_shell_at_radius_0_gives_a_radius_and_leaving_takes_it_back() {
        let mut node = new_shape("sphere");
        assert_eq!(set_mode(&mut node, "shell"), ["blend_strength"]);
        assert_eq!(node.number("blend_strength"), Some(SHELL_RADIUS));
        assert_eq!(set_mode(&mut node, "push"), ["blend_strength"]);
        assert_eq!(node.number("blend_strength"), Some(0.0));
        // A radius of its own stays, either way.
        node.set("blend_strength", Value::from(0.3));
        assert!(set_mode(&mut node, "shell").is_empty());
        assert!(set_mode(&mut node, "add").is_empty());
        assert_eq!((node.text("mode"), node.number("blend_strength")), (Some("add"), Some(0.3)));
    }

    #[test]
    fn becoming_a_seam_at_blend_0_gives_a_blend_and_leaving_takes_it_back() {
        let mut node = new_shape("cube");
        assert_eq!(set_mode(&mut node, "seam"), ["blend"]);
        assert_eq!(node.number("blend"), Some(SEAM_BLEND));
        assert_eq!(set_mode(&mut node, "shell"), ["blend_strength", "blend"]);
        assert_eq!((node.number("blend"), node.number("blend_strength")), (Some(0.0), Some(SHELL_RADIUS)));
        node.set("blend", Value::from(0.1));
        assert_eq!(set_mode(&mut node, "seam"), ["blend_strength"]);
        assert!(set_mode(&mut node, "sub").is_empty());
        assert_eq!(node.number("blend"), Some(0.1));
    }

    #[test]
    fn new_shapes_start_sharp_and_a_new_group_takes_the_first_member_s_operation() {
        let shape = new_shape("cube");
        assert_eq!((shape.number("blend"), shape.number("round")), (Some(0.0), Some(0.0)));
        let mut c = Composer::default();
        let mut cut = new_shape("cube");
        cut.set("mode", Value::from("sub"));
        cut.set("blend", Value::from(0.05));
        c.add_node(cut);
        c.group_selected();
        let group = &c.file.assemblies[0].shapes[0];
        assert_eq!((group.text("mode"), group.number("blend")), (Some("sub"), Some(0.05)));
        assert_eq!(group.children.as_ref().unwrap()[0].text("mode"), Some("add"));
        // Dropping one shape on another wraps both: the one that was there first decides, the other keeps its mode.
        let mut c = Composer::default();
        let mut first = new_shape("cube");
        first.set("mode", Value::from("intersect"));
        let mut second = new_shape("sphere");
        second.set("mode", Value::from("sub"));
        let group = group_around(vec![first, second]);
        let kids = group.children.as_ref().unwrap();
        assert_eq!((group.text("mode"), kids[0].text("mode"), kids[1].text("mode")), (Some("intersect"), Some("add"), Some("sub")));
        c.add_node(group);
    }

    #[test]
    fn a_uniform_negative_group_scale_reads_as_before() {
        // Old files may hold a group scale of (-s, -s, -s): a point reflection, as it was before flips existed.
        let mut c = Composer::default();
        let mut prism = new_shape("prism");
        prism.position = [0.5, 0.3, 0.2];
        c.add_node(prism);
        c.group_selected();
        c.file.assemblies[0].shapes[0].scale = [-1.5; 3];
        for p in PROBES {
            let inverted = p.map(|v| -v / 1.5);
            let child = layer_fields(&c.file)[0].node_distance(&[0, 0], p).unwrap();
            c.file.assemblies[0].shapes[0].scale = [1.0; 3];
            let plain = layer_fields(&c.file)[0].distance(inverted).unwrap() * 1.5;
            c.file.assemblies[0].shapes[0].scale = [-1.5; 3];
            assert!((child - plain).abs() < 1e-9, "at {p:?}: {child} != {plain}");
        }
    }

    #[test]
    fn shapes_can_be_added_grouped_duplicated_and_deleted() {
        let mut c = Composer::default();
        c.add_node(new_shape("cube"));
        c.add_node(new_shape("sphere"));
        assert_eq!(count(&c), 2);
        assert_eq!(c.selection, Some(vec![1]));
        c.group_selected();
        assert_eq!(c.selection, Some(vec![1, 0]));
        assert_eq!(c.shapes()[1].kind, "group");
        c.duplicate_selected();
        assert_eq!(c.shapes()[1].children().len(), 2);
        c.delete_selected();
        assert_eq!(c.shapes()[1].children().len(), 1);
        assert_eq!(c.selection, Some(vec![1, 0]));
        c.selection = Some(vec![1, 0]);
        c.duplicate_selected();
        c.selection = Some(vec![1, 1]);
        c.move_selected(false);
        assert_eq!(c.selection, Some(vec![1, 0]));
        c.move_selected(false); // already first
        assert_eq!(c.selection, Some(vec![1, 0]));
    }

    #[test]
    fn a_selected_group_receives_new_shapes() {
        let mut c = Composer::default();
        c.add_node(new_group());
        c.add_node(new_shape("cube"));
        assert_eq!(c.shapes()[0].children().len(), 1);
        assert_eq!(c.selection, Some(vec![0, 0]));
    }

    #[test]
    fn undo_and_redo_step_through_edits() {
        let mut c = Composer::default();
        c.add_node(new_shape("cube"));
        c.commit_if_settled(false);
        c.add_node(new_shape("sphere"));
        c.commit_if_settled(false);
        assert_eq!(count(&c), 2);
        c.undo();
        assert_eq!(count(&c), 1);
        c.undo();
        assert_eq!(count(&c), 0);
        c.redo();
        c.redo();
        assert_eq!(count(&c), 2);
    }

    #[test]
    fn an_edit_during_a_drag_is_one_undo_step() {
        let mut c = Composer::default();
        c.add_node(new_shape("cube"));
        c.commit_if_settled(false);
        for step in 1..=5 {
            c.shapes_mut().unwrap()[0].position[0] = step as f64;
            c.touch();
            c.commit_if_settled(true); // the pointer is still down
        }
        c.commit_if_settled(false);
        assert_eq!(c.undo.len(), 2);
        c.undo();
        assert_eq!(c.shapes()[0].position[0], 0.0);
    }

    #[test]
    fn dragging_the_move_handle_moves_the_shape_by_the_distance_dragged() {
        let mut c = Composer::default();
        c.add_node(new_shape("cube"));
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let g = c.gizmo_geometry(rect).unwrap();
        let size = rect.size();
        let start = c.camera.project(g.origin, [size.x, size.y]).unwrap();
        let tip_world = [0, 1, 2].map(|k| g.origin[k] + g.axes[0][k] * g.length);
        let tip = c.camera.project(tip_world, [size.x, size.y]).unwrap();
        let handle = egui::vec2(tip[0] - start[0], tip[1] - start[1]);
        let drag = Drag {
            axis: 0,
            tool: Tool::Move,
            start_pointer: egui::pos2(start[0], start[1]),
            start_position: [0.0; 3],
            start_rotation: IDENTITY,
            start_scale: [1.0; 3],
            geometry: g,
            view: c.camera, others: Vec::new(), modal: false,
        };
        // Dragging by half the handle's length on screen moves half of its world length.
        let pointer = egui::pos2(start[0], start[1]) + handle * 0.5;
        c.apply_drag(&drag, pointer, size);
        let moved = c.shapes()[0].position[0];
        assert!((moved - g.length * 0.5).abs() < 1e-6 * g.length.max(1.0), "moved {moved}, expected {}", g.length * 0.5);
    }

    #[test]
    fn rotating_about_an_axis_turns_the_shape_by_the_dragged_angle() {
        let mut c = Composer::default();
        c.add_node(new_shape("cube"));
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        c.tool = Tool::Rotate;
        let g = c.gizmo_geometry(rect).unwrap();
        let size = rect.size();
        let center = c.camera.project(g.origin, [size.x, size.y]).unwrap();
        let center = egui::pos2(center[0], center[1]);
        let drag = Drag {
            axis: 1,
            tool: Tool::Rotate,
            start_pointer: center + egui::vec2(100.0, 0.0),
            start_position: [0.0; 3],
            start_rotation: IDENTITY,
            start_scale: [1.0; 3],
            geometry: g,
            view: c.camera, others: Vec::new(), modal: false,
        };
        // A quarter turn around the centre of the gizmo on screen.
        c.apply_drag(&drag, center + egui::vec2(0.0, 100.0), size);
        let r = euler_matrix(c.shapes()[0].rotation);
        // About y by 90 degrees, in one direction or the other.
        assert!((r[0][2].abs() - 1.0).abs() < 1e-6 && (r[1][1] - 1.0).abs() < 1e-6, "{r:?}");
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;

    const SIZE: u32 = 64;

    fn sphere_reference(radius: f32, centre: V3) -> Reference {
        let mesh = ReferenceMesh::from_mesh(&crate::mesh::shapes::icosphere(radius, 3), 1);
        let settings = ReferenceSettings { height: 2.0 * radius as f64, offset: [centre[0], centre[1] - radius as f64, centre[2]], ..ReferenceSettings::default() };
        Reference { settings, mesh: Arc::new(mesh) }
    }

    /// The centre pixel and a corner pixel of a frame drawn on the GPU, as RGB.
    fn draw(c: &mut Composer, reference: Option<&Reference>) -> Option<([u8; 3], [u8; 3])> {
        let gpu = crate::gpu_tests::gpu()?;
        let scene = c.scene();
        let aspect = 1.0;
        let uniforms = Uniforms::new(&c.camera, aspect, &scene, false).with_colors(false).with_steps(c.max_steps);
        let draw = reference.map(|r| ReferenceDraw { mesh: r.mesh.clone(), uniforms: ReferenceUniforms::new(&c.camera, aspect, r.model()), opacity: r.settings.opacity });
        let mut view = crate::composer_gpu::ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, draw.as_ref(), None, [SIZE, SIZE]);
        gpu.queue.submit([encoder.finish()]);
        let (_, pixels) = view.read_picture(&gpu.device, &gpu.queue);
        let at = |x: u32, y: u32| {
            let i = ((y * SIZE + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        };
        Some((at(SIZE / 2, SIZE / 2), at(2, 2)))
    }

    fn is_blue(p: [u8; 3]) -> bool {
        p[2] as i32 > p[0] as i32 + 25
    }

    fn composer_with_a_sphere(size: f64) -> Composer {
        let mut c = Composer::default();
        let mut node = new_shape("sphere");
        node.scale = [size, size, size];
        c.add_node(node);
        c
    }

    #[test]
    fn a_reference_alone_is_drawn_over_the_background() {
        let mut c = Composer::default();
        let reference = sphere_reference(1.0, [0.0; 3]);
        let Some((centre, corner)) = draw(&mut c, Some(&reference)) else { return };
        assert!(is_blue(centre), "centre {centre:?}");
        assert!(!is_blue(corner), "corner {corner:?}");
    }

    #[test]
    fn a_shape_in_front_of_the_reference_hides_it_and_one_behind_does_not() {
        let mut c = composer_with_a_sphere(1.0);
        // Inside the shape: the shape is nearer along every ray.
        let inside = sphere_reference(0.4, [0.0; 3]);
        let Some((centre, _)) = draw(&mut c, Some(&inside)) else { return };
        assert!(!is_blue(centre), "the shape should hide a reference inside it: {centre:?}");
        // Between the camera and the shape.
        let eye = c.camera.eye();
        let towards = |k: f64| [eye[0] * k, eye[1] * k, eye[2] * k];
        let front = sphere_reference(0.4, towards(0.0625));
        let Some((centre, _)) = draw(&mut c, Some(&front)) else { return };
        assert!(is_blue(centre), "the reference in front should show: {centre:?}");
    }

    #[test]
    fn opacity_lets_the_composition_show_through_the_reference() {
        let mut c = composer_with_a_sphere(1.0);
        let eye = c.camera.eye();
        let mut front = sphere_reference(0.4, [eye[0] * 0.0625, eye[1] * 0.0625, eye[2] * 0.0625]);
        let Some((solid, _)) = draw(&mut c, Some(&front)) else { return };
        front.settings.opacity = 0.5;
        let Some((ghost, _)) = draw(&mut c, Some(&front)) else { return };
        let red = |p: [u8; 3]| p[0] as i32;
        assert!(red(ghost) > red(solid) + 15, "half opaque shows more of the grey shape behind: {solid:?} {ghost:?}");
        assert!(is_blue(ghost) || ghost[2] >= ghost[0], "{ghost:?}");
    }

    #[test]
    fn a_session_remembers_the_placement() {
        let mut c = Composer::default();
        let mut reference = sphere_reference(1.0, [0.0; 3]);
        reference.settings.opacity = 0.4;
        reference.settings.yaw = 33.0;
        c.reference = Some(reference);
        let json = c.reference_storage();
        let back: ReferenceSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.opacity, 0.4);
        assert_eq!(back.yaw, 33.0);
        assert!(Composer::default().reference_storage().is_empty());
    }

    #[test]
    fn the_quality_setting_only_takes_known_values() {
        let mut c = Composer::default();
        c.set_render_quality(0.5, 10_000);
        assert_eq!((c.render_scale, c.max_steps), (0.5, 600));
        c.set_render_quality(0.3, 1);
        assert_eq!((c.render_scale, c.max_steps), (1.0, 32));
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;

    fn composer_with(names: &[&str]) -> Composer {
        let mut c = Composer::default();
        for name in names {
            c.add_node(new_shape("cube"));
            let last = c.selection.clone().unwrap();
            node_at_mut(c.shapes_mut().unwrap(), &last).unwrap().name = name.to_string();
        }
        c
    }

    fn names(c: &Composer) -> Vec<String> {
        c.shapes().iter().map(|n| n.name.clone()).collect()
    }

    #[test]
    fn deleting_selects_the_shape_above_so_a_run_of_deletes_walks_up_the_stack() {
        let mut c = composer_with(&["A", "B", "C", "D"]);
        c.selection = Some(vec![3]);
        c.delete_selected();
        assert_eq!(c.selection, Some(vec![2]));
        c.delete_selected();
        assert_eq!(c.selection, Some(vec![1]));
        c.selection = Some(vec![0]);
        c.delete_selected();
        assert_eq!(names(&c), ["B"]);
        assert_eq!(c.selection, Some(vec![0]), "the first one hands the selection to the one that took its place");
        c.delete_selected();
        assert_eq!(c.selection, None);
        assert!(c.shapes().is_empty());
    }

    #[test]
    fn moving_to_another_layer_keeps_the_shapes_where_they_are() {
        let mut c = composer_with(&["a", "b"]);
        // "b" subtracts with a blend, inside a turned and moved group, clear of "a".
        let b = node_at_mut(c.shapes_mut().unwrap(), &[1]).unwrap();
        b.position = [0.5, 0.0, 0.0];
        b.scale = [1.0, 2.0, 1.0];
        b.set("blend", 0.1);
        let mut group = new_group();
        // No blend with "a": between two layers nothing blends.
        group.set("blend", 0.0);
        group.position = [6.0, 1.0, 0.0];
        group.rotation = [0.3, 0.5, 0.1];
        group.scale = [-2.0, 2.0, 2.0];
        group.children = Some(vec![b.clone()]);
        c.shapes_mut().unwrap()[1] = group;
        c.add_layer();
        c.file.layers[1].position = [0.0, 3.0, 0.0];
        c.file.layers[1].rotation = [0.0, 1.0, 0.0];
        c.file.layers[1].scale = [0.5; 3];
        c.layer = 0;
        let distances = |c: &Composer| {
            let fields = layer_fields(&c.file);
            (0..60).map(|i| {
                let p = [i as f64 * 0.2 - 2.0, (i % 7) as f64 * 0.5 - 1.0, (i % 5) as f64 * 0.4 - 0.8];
                fields.iter().filter_map(|f| f.distance(p)).fold(f64::MAX, f64::min)
            }).collect::<Vec<_>>()
        };
        let before = distances(&c);
        // The same move with "b" subtracting: the wrapper must do the subtracting.
        let mut cut = Composer::default();
        cut.file = c.file.clone();
        node_at_mut(&mut cut.file.assemblies[0].shapes, &[1, 0]).unwrap().set("mode", "sub");
        cut.select_only(Some(vec![1, 0]));
        cut.move_to_layer(1);
        assert_eq!((cut.shapes()[0].text("mode"), cut.shapes()[0].number("blend")), (Some("sub"), Some(0.1 * 2.0 / 0.5)));
        c.select_only(Some(vec![1, 0]));
        c.move_to_layer(1);
        assert_eq!((c.layer, c.shapes().len(), c.selection.clone()), (1, 1, Some(vec![0])));
        let wrapper = &c.shapes()[0];
        assert_eq!((wrapper.kind.as_str(), wrapper.name.as_str(), wrapper.text("mode")), ("group", "b", Some("add")));
        assert_eq!(wrapper.children()[0].name, "b");
        for (x, y) in before.iter().zip(distances(&c)) {
            assert!((x - y).abs() < 1e-6, "{x} {y}");
        }
        // Between layers placed alike nothing is wrapped, and a new layer can be made on the way.
        c.layer = 0;
        c.select_only(Some(vec![0]));
        c.move_to_layer(2);
        assert_eq!((c.file.layers.len(), c.layer, names(&c)), (3, 2, vec!["a".to_string()]));
        assert!(c.file.assemblies[c.file.layers[0].assembly].shapes.iter().all(|n| n.name != "a"));
    }

    #[test]
    fn dropping_on_the_edges_reorders() {
        let mut c = composer_with(&["a", "b", "c"]);
        c.move_node(&[0], Some(&[2]), DropZone::After);
        assert_eq!(names(&c), ["b", "c", "a"]);
        c.move_node(&[2], Some(&[0]), DropZone::Before);
        assert_eq!(names(&c), ["a", "b", "c"]);
    }

    #[test]
    fn dropping_a_shape_on_a_shape_makes_a_group_of_both() {
        let mut c = composer_with(&["a", "b", "c"]);
        c.move_node(&[0], Some(&[2]), DropZone::Inside);
        assert_eq!(c.shapes().len(), 2);
        assert_eq!(c.shapes()[1].kind, "group");
        let inner: Vec<_> = c.shapes()[1].children().iter().map(|n| n.name.as_str()).collect();
        assert_eq!(inner, ["c", "a"]);
        assert_eq!(c.selection, Some(vec![1, 1]));
    }

    #[test]
    fn shapes_move_into_and_out_of_groups() {
        let mut c = composer_with(&["a", "b"]);
        c.add_node(new_group());
        assert_eq!(c.shapes().len(), 3);
        c.move_node(&[0], Some(&[2]), DropZone::Inside);
        assert_eq!(c.shapes().len(), 2);
        assert_eq!(c.shapes()[1].children().len(), 1);
        c.move_node(&[1, 0], None, DropZone::After);
        assert_eq!(c.shapes().len(), 3);
        assert_eq!(c.shapes()[2].name, "a");
        assert!(c.shapes()[1].children().is_empty());
    }

    #[test]
    fn a_group_cannot_be_dropped_into_itself() {
        let mut c = composer_with(&["a"]);
        c.add_node(new_group());
        c.move_node(&[1], Some(&[1]), DropZone::Inside);
        assert_eq!(c.shapes().len(), 2);
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;

    #[test]
    fn new_asks_first_when_there_are_unsaved_changes() {
        let mut c = Composer::default();
        c.add_node(new_shape("cube"));
        assert!(c.modified);
        c.request(Pending::New);
        assert!(c.pending.is_some());
        assert_eq!(c.shapes().len(), 1, "nothing happens until the question is answered");
        c.pending = None;
        c.modified = false;
        c.request(Pending::New);
        assert!(c.pending.is_none());
        assert_eq!(c.shapes().len(), 0);
    }

    #[test]
    fn the_document_survives_a_restart() {
        let mut c = Composer::default();
        assert!(c.storage().is_none(), "an empty blank composition is not worth keeping");
        c.add_node(new_shape("sphere"));
        c.add_node(new_shape("cube"));
        let (json, path, modified) = c.storage().unwrap();
        let mut restored = Composer::default();
        restored.restore(&json, (!path.is_empty()).then(|| PathBuf::from(path)), modified);
        assert_eq!(restored.shapes().len(), 2);
        assert!(restored.modified);
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn harness() -> Harness<'static, Composer> {
        Harness::builder().with_size(egui::Vec2::new(1200.0, 800.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, composer: &mut Composer| {
                let mut pv = crate::Preview::default();
                composer.toolbar(ui, &mut pv);
                composer.show(ui, wgpu::TextureFormat::Rgba8Unorm, &mut pv);
            },
            Composer::default(),
        )
    }

    /// The first widget with this label (a name can appear twice: a button and a combo's current value).
    fn click(h: &mut Harness<'static, Composer>, label: &str) {
        h.get_all_by_label(label).next().unwrap_or_else(|| panic!("no widget labelled {label}")).click();
        h.run();
    }

    fn press(h: &mut Harness<'static, Composer>, pos: egui::Pos2, pressed: bool) {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.run();
    }

    #[test]
    fn alt_orbiting_near_an_axis_view_snaps_to_it() {
        use std::f64::consts::FRAC_PI_2;
        assert_eq!(snapped_view(0.1, 0.05), Some((0.0, 0.0)), "the front");
        assert_eq!(snapped_view(FRAC_PI_2 + 0.2, -0.1), Some((FRAC_PI_2, 0.0)), "a side");
        assert_eq!(snapped_view(0.5, 0.0), None, "too far round");
        assert_eq!(snapped_view(0.1, 0.5), None, "too far up");
        let (yaw, pitch) = snapped_view(-1.4, 1.4).unwrap();
        assert!((yaw + FRAC_PI_2).abs() < 1e-12 && pitch > 1.57, "the top, turned to the nearest quarter: {yaw} {pitch}");
    }

    #[test]
    fn align_moves_and_turns_the_others_to_the_green_one() {
        let mut h = harness();
        h.run();
        two_selected_cubes(&mut h);
        let c = h.state_mut();
        assert_eq!(c.active_of_several(), Some(&[0][..]));
        let first = node_at_mut(c.shapes_mut().unwrap(), &[0]).unwrap();
        first.position = [0.5, 1.0, -1.0];
        first.rotation = [0.0, 0.0, 0.5];
        c.touch();
        c.align_to_active("position x");
        assert_eq!(c.shapes()[1].position, [0.5, 0.0, 0.0], "only x");
        c.align_to_active("rotation");
        let turned = c.shapes()[1].rotation;
        assert!((turned[2] - 0.5).abs() < 1e-9 && turned[0].abs() < 1e-9 && turned[1].abs() < 1e-9, "{turned:?}");
        c.align_to_active("position");
        assert_eq!(c.shapes()[1].position, [0.5, 1.0, -1.0]);
        assert_eq!(c.shapes()[0].position, [0.5, 1.0, -1.0], "the green one stays");
    }

    #[test]
    fn the_hints_follow_what_is_selected_and_the_snap() {
        let labels = |c: &Composer| c.hint().into_iter().map(|h| h.label).collect::<Vec<_>>();
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        let c = h.state_mut();
        c.select_only(None);
        assert!(labels(c).contains(&"orbit".to_string()), "{:?}", labels(c));
        assert!(!labels(c).contains(&"coarse".to_string()));
        c.select_only(Some(vec![0]));
        assert!(!labels(c).contains(&"orbit".to_string()), "a selection shows what to do with it: {:?}", labels(c));
        c.snap = true;
        assert!(labels(c).contains(&"coarse".to_string()), "{:?}", labels(c));
    }

    #[test]
    fn the_add_buttons_add_shapes_and_a_row_selects_one() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        assert_eq!(h.state().shapes().len(), 2);
        assert_eq!(h.state().shapes()[0].text("brush"), Some("cube"));
        assert_eq!(h.state().shapes()[1].text("brush"), Some("sphere"));
        click(&mut h, "Cube");
        assert_eq!(h.state().selection, Some(vec![0]));
        // The inspector now shows the selected shape.
        h.get_by_label("Shape");
    }

    #[test]
    fn dragging_a_row_onto_another_makes_a_group() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        let from = h.get_all_by_label("Cube").next().unwrap().rect().center();
        let to = h.get_all_by_label("Sphere").next().unwrap().rect().center();
        h.hover_at(from);
        h.run();
        press(&mut h, from, true);
        for step in 1..=10 {
            h.hover_at(from + (to - from) * step as f32 / 10.0);
            h.run();
        }
        press(&mut h, to, false);
        assert_eq!(h.state().shapes().len(), 1, "the two shapes are now one group: {:?}", h.state().shapes().iter().map(|n| &n.kind).collect::<Vec<_>>());
        assert_eq!(h.state().shapes()[0].kind, "group");
        assert_eq!(h.state().shapes()[0].children().len(), 2);
    }

    #[test]
    fn undo_in_the_toolbar_takes_the_last_edit_back() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        assert_eq!(h.state().shapes().len(), 2);
        click(&mut h, "Undo");
        assert_eq!(h.state().shapes().len(), 1);
        click(&mut h, "Redo");
        assert_eq!(h.state().shapes().len(), 2);
    }

    #[test]
    fn the_quality_button_lowers_the_viewport_resolution() {
        let mut h = harness();
        h.run();
        click(&mut h, "Viewport quality");
        click(&mut h, "Half");
        assert_eq!(h.state().render_scale, 0.5);
    }

    #[test]
    fn deleting_with_the_toolbar_button_selects_the_shape_above() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        click(&mut h, "Delete");
        assert_eq!(h.state().shapes().len(), 1);
        assert_eq!(h.state().selection, Some(vec![0]));
    }

    #[test]
    fn duplicate_and_delete_work_on_the_selected_row() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add polygon");
        assert_eq!(h.state().shapes().len(), 1);
        click(&mut h, "Duplicate");
        assert_eq!(h.state().shapes().len(), 2);
        click(&mut h, "Delete");
        assert_eq!(h.state().shapes().len(), 1);
    }

    #[test]
    fn dragging_a_position_value_in_the_inspector_moves_the_shape() {
        use egui::accesskit::Role;
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        let fields: Vec<_> = h.get_all_by_role_and_label(Role::SpinButton, "Position").collect();
        assert_eq!(fields.len(), 3, "x, y and z");
        let from = fields[0].rect().center();
        drop(fields);
        h.hover_at(from);
        h.run();
        press(&mut h, from, true);
        for step in 1..=8 {
            h.hover_at(from + egui::vec2(5.0 * step as f32, 0.0));
            h.run();
        }
        press(&mut h, from + egui::vec2(40.0, 0.0), false);
        let moved = h.state().shapes()[0].position[0];
        assert!(moved > 0.1, "the shape's x moved to {moved}");
        assert_eq!(h.state().shapes()[0].position[1], 0.0);
        assert!(h.state().undo.len() == 2 || h.state().changed, "the move is an undo step (or about to become one)");
    }

    #[test]
    fn the_inspector_keeps_its_width_and_its_fields_line_up() {
        use egui::accesskit::Role;
        let mut h = harness();
        h.run();
        click(&mut h, "Add cylinder");
        h.run();
        let view = h.state().last_view;
        for _ in 0..20 {
            h.run();
        }
        assert_eq!(h.state().last_view, view, "the inspector does not grow frame by frame");
        let rects = |h: &Harness<'static, Composer>, label: &str| -> Vec<egui::Rect> { h.get_all_by_role_and_label(Role::SpinButton, label).map(|n| n.rect()).collect() };
        let (position, scale, round) = (rects(&h, "Position"), rects(&h, "Scale"), rects(&h, "Round"));
        assert_eq!((position.len(), scale.len(), round.len()), (3, 3, 1));
        for (p, s) in position.iter().zip(&scale) {
            assert!((p.left() - s.left()).abs() < 0.5 && (p.width() - s.width()).abs() < 0.5, "Position and Scale fields line up: {p:?} {s:?}");
        }
        assert!((position[0].left() - round[0].left()).abs() < 0.5, "every field starts at the same x");
        assert!((position[2].right() - round[0].right()).abs() < 0.5, "and ends at the same x");
    }

    #[test]
    fn ctrl_and_alt_click_round_a_transform_value() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        {
            let node = &mut h.state_mut().file.assemblies[0].shapes[0];
            node.position = [0.123, 0.0, 0.0];
            node.rotation = [20.0_f64.to_radians(), 0.0, 0.0];
        }
        h.run();
        use egui::accesskit::Role;
        h.get_all_by_role_and_label(Role::SpinButton, "Position").next().unwrap().click_modifiers(egui::Modifiers::COMMAND);
        h.run();
        assert_eq!(h.state().shapes()[0].position[0], 0.1, "Ctrl rounds to 0.1");
        h.state_mut().file.assemblies[0].shapes[0].position[0] = 0.123;
        h.run();
        h.get_all_by_role_and_label(Role::SpinButton, "Position").next().unwrap().click_modifiers(egui::Modifiers::ALT);
        h.run();
        assert_eq!(h.state().shapes()[0].position[0], 0.12, "Alt rounds to 0.01");
        h.get_all_by_role_and_label(Role::SpinButton, "Rotation").next().unwrap().click_modifiers(egui::Modifiers::ALT);
        h.run();
        assert!((h.state().shapes()[0].rotation[0].to_degrees() - 15.0).abs() < 1e-6, "Alt rounds a rotation to 15 degrees: {}", h.state().shapes()[0].rotation[0].to_degrees());
        h.state_mut().file.assemblies[0].shapes[0].rotation[0] = 20.0_f64.to_radians();
        h.run();
        h.get_all_by_role_and_label(Role::SpinButton, "Rotation").next().unwrap().click_modifiers(egui::Modifiers::COMMAND);
        h.run();
        assert!((h.state().shapes()[0].rotation[0].to_degrees()).abs() < 1e-6, "Ctrl rounds a rotation to 45 degrees (20 goes to 0)");
    }

    #[test]
    fn up_and_down_arrows_step_the_selection_through_the_outliner() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add sphere");
        click(&mut h, "Add cube");
        h.state_mut().select_only(Some(vec![0]));
        h.run();
        h.key_press(egui::Key::ArrowDown);
        h.run();
        assert_eq!(h.state().selection, Some(vec![1]));
        h.key_press(egui::Key::ArrowDown);
        h.run();
        assert_eq!(h.state().selection, Some(vec![1]), "it stops at the last row");
        h.key_press(egui::Key::ArrowUp);
        h.run();
        assert_eq!(h.state().selection, Some(vec![0]));
        h.key_press(egui::Key::ArrowUp);
        h.run();
        assert_eq!(h.state().selection, Some(vec![0]), "and at the first");
    }

    #[test]
    fn the_reset_and_flip_buttons_edit_the_transform() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add prism");
        h.state_mut().file.assemblies[0].shapes[0].position = [1.0, 2.0, 3.0];
        h.state_mut().file.assemblies[0].shapes[0].scale = [2.0, 3.0, 4.0];
        h.run();
        click(&mut h, "Reset position to 0, 0, 0");
        assert_eq!(h.state().shapes()[0].position, [0.0; 3]);
        click(&mut h, "Flip X");
        let node = &h.state().shapes()[0];
        assert_eq!(node.scale, [2.0, 3.0, -4.0], "a flip is a negative Z scale");
        assert!((node.rotation[0].abs() - std::f64::consts::PI).abs() < 1e-9 && (node.rotation[2].abs() - std::f64::consts::PI).abs() < 1e-9, "{:?}", node.rotation);
        click(&mut h, "Reset scale to 1, 1, 1 (the flip stays)");
        assert_eq!(h.state().shapes()[0].scale, [1.0, 1.0, -1.0]);
        click(&mut h, "Reset rotation to 0, 0, 0");
        assert_eq!(h.state().shapes()[0].rotation, [0.0; 3]);
        click(&mut h, "Flip Z");
        assert_eq!(h.state().shapes()[0].scale, [1.0; 3], "flipping Z again undoes the mirror");
    }

    #[test]
    fn the_mirror_checkboxes_set_the_shape_s_mirror_flags() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add sphere");
        assert_eq!(h.state().shapes()[0].flag("mirror_x"), Some(false));
        click(&mut h, "X");
        assert_eq!(h.state().shapes()[0].flag("mirror_x"), Some(true));
        // A blend width appears once a mirror is on.
        h.get_by_label("Mirror blend");
    }

    #[test]
    fn a_group_has_mirror_and_repeat_settings_without_a_mirror_blend() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add sphere");
        click(&mut h, "Wrap in group");
        assert_eq!(h.state().shapes()[0].kind, "group");
        h.state_mut().select_only(Some(vec![0]));
        h.run();
        h.get_by_label("Repetition");
        click(&mut h, "X");
        assert_eq!(h.state().shapes()[0].flag("mirror_x"), Some(true));
        assert!(h.query_by_label("Mirror blend").is_none(), "a group's images are united: no blend");
        assert_eq!(h.state().shapes()[0].text("repeat_mode"), Some("linear"));
    }

    /// Drags from `from` to `to` with the primary button, in small steps.
    fn drag(h: &mut Harness<'static, Composer>, from: egui::Pos2, to: egui::Pos2) {
        h.hover_at(from);
        h.run();
        press(h, from, true);
        for step in 1..=12 {
            h.hover_at(from + (to - from) * step as f32 / 12.0);
            h.run();
        }
        press(h, to, false);
    }

    fn view_projection(c: &Composer, p: V3) -> egui::Pos2 {
        let rect = c.last_view;
        let q = c.camera.project(p, [rect.width(), rect.height()]).expect("in front of the camera");
        rect.min + egui::vec2(q[0], q[1])
    }

    #[test]
    fn dragging_the_move_handle_in_the_viewport_moves_the_shape() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        h.run();
        let c = h.state();
        let rect = c.last_view;
        let g = c.gizmo_geometry(rect).expect("the new shape is selected");
        // Grab the X handle halfway along, and drag it along its own screen direction.
        let origin = view_projection(c, g.origin);
        let tip = view_projection(c, [0, 1, 2].map(|k| g.origin[k] + g.axes[0][k] * g.length));
        let grab = origin + (tip - origin) * 0.5;
        let to = grab + (tip - origin) * 0.5;
        drag(&mut h, grab, to);
        let moved = h.state().shapes()[0].position;
        assert!(moved[0] > 0.1, "x moved to {}", moved[0]);
        assert!(moved[1].abs() < 1e-6 && moved[2].abs() < 1e-6, "only x moves: {moved:?}");
    }

    /// However the lathe is turned and looked at, its handles are on its outline: a radius away from the axis on screen,
    /// to the right of it, or above it when it lies flat.
    #[test]
    fn a_lathe_s_handles_lie_on_its_outline_from_every_side() {
        use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
        let mut c = Composer::default();
        c.add_node(new_shape("lathe"));
        c.select_only(Some(vec![0]));
        c.camera.ortho = true;
        let size = egui::vec2(800.0, 600.0);
        for turn in [[0.0; 3], [FRAC_PI_2, 0.0, 0.0], [0.0, 0.0, FRAC_PI_2], [0.0, 0.0, -FRAC_PI_2], [0.0, FRAC_PI_4, 0.0], [0.4, 0.9, -1.2]] {
            c.shapes_mut().unwrap()[0].rotation = turn;
            c.touch();
            for (yaw, pitch) in [(0.0, 0.0), (FRAC_PI_2, 0.0), (-FRAC_PI_2, 0.0), (2.0 * FRAC_PI_2, 0.0), (FRAC_PI_4, 0.0), (0.0, FRAC_PI_2 - 1e-4), (0.7, 0.5)] {
                (c.camera.yaw, c.camera.pitch) = (yaw, pitch);
                let node = c.shapes()[0].clone();
                let on_axis = |h: f64| {
                    let at = rotate(&euler_matrix(node.rotation), [0.0, h * node.scale[1], 0.0]);
                    let q = c.camera.project([0, 1, 2].map(|k| node.position[k] + at[k]), [size.x, size.y]).unwrap();
                    egui::vec2(q[0], q[1])
                };
                let handles = c.lathe_handles(size).unwrap();
                let axis = on_axis(1.0) - on_axis(-1.0);
                for (p, at) in crate::sdf_model::lathe_profile(&node).iter().zip(&handles.points) {
                    let out = at.to_vec2() - on_axis(p[1]);
                    let radius = (p[0] * node.scale[0] / c.camera.units_per_pixel(node.position, size.y)) as f32;
                    let what = format!("turned {turn:?}, seen from {yaw} {pitch}: {out:?}, radius {radius}");
                    assert!((out.length() - radius).abs() < 0.02 * radius + 0.1, "{what}");
                    if axis.length() > 1.0 && radius > 1.0 {
                        assert!(out.dot(axis.normalized()).abs() < 0.02 * radius + 0.1, "square to the axis, {what}");
                        assert!(if axis.x.abs() < 0.5 { out.x > 0.0 } else if axis.y.abs() < 0.5 { out.y < 0.0 } else { true }, "right or above, {what}");
                    }
                }
            }
        }
    }

    #[test]
    fn dragging_a_lathe_point_in_the_viewport_reshapes_its_profile() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add lathe");
        h.run();
        let before = crate::sdf_model::lathe_profile(&h.state().shapes()[0]);
        let size = h.state().last_view.size();
        let handles = h.state().lathe_handles(size).expect("a selected lathe shows its profile points");
        assert_eq!(handles.points.len(), before.len());
        let rect = h.state().last_view;
        // The first point (the widest, at the bottom): drag it away from the axis on screen; it widens, its height stays.
        let axis_bottom = h.state().camera.project(h.state().world_of(&[0]).unwrap(), [size.x, size.y]).unwrap();
        let grab = handles.points[0] + rect.min.to_vec2();
        let out = (handles.points[0] - egui::pos2(axis_bottom[0], handles.points[0].y)).normalized();
        drag(&mut h, grab, grab + out * 40.0);
        let after = crate::sdf_model::lathe_profile(&h.state().shapes()[0]);
        assert!(after[0][0] > before[0][0] + 0.05, "the radius grew: {:?} -> {:?}", before[0], after[0]);
        assert!((after[0][1] - before[0][1]).abs() < 0.02, "the height stayed: {:?} -> {:?}", before[0], after[0]);
        // The top point dragged far upward stays the top; dragged far down it stops above its neighbour.
        let top = before.len() - 1;
        let handles = h.state().lathe_handles(size).unwrap();
        let grab = handles.points[top] + rect.min.to_vec2();
        drag(&mut h, grab, grab + egui::vec2(0.0, 400.0));
        let after = crate::sdf_model::lathe_profile(&h.state().shapes()[0]);
        assert_eq!(after.len(), before.len());
        assert!(after[top][1] > after[top - 1][1], "the points keep their order: {after:?}");
    }

    #[test]
    fn dragging_a_plane_square_moves_the_shape_along_two_axes() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        h.run();
        let c = h.state();
        let rect = c.last_view;
        let g = c.gizmo_geometry(rect).expect("the new shape is selected");
        // The square across the Z axis spans X and Y.
        let middle = (PLANE_NEAR + PLANE_FAR) * 0.5 * g.length;
        let at = |a: f64, b: f64| view_projection(c, [0, 1, 2].map(|k| g.origin[k] + g.axes[0][k] * a + g.axes[1][k] * b));
        let grab = at(middle, middle);
        let to = at(middle + 0.5, middle + 0.5);
        drag(&mut h, grab, to);
        let moved = h.state().shapes()[0].position;
        assert!(moved[0] > 0.1 && moved[1] > 0.1, "x and y both moved: {moved:?}");
        assert!(moved[2].abs() < 1e-6, "z stays: {moved:?}");
    }

    #[test]
    fn alt_dragging_a_handle_moves_a_copy() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        h.run();
        let c = h.state();
        let g = c.gizmo_geometry(c.last_view).expect("the new shape is selected");
        let origin = view_projection(c, g.origin);
        let tip = view_projection(c, [0, 1, 2].map(|k| g.origin[k] + g.axes[0][k] * g.length));
        let grab = origin + (tip - origin) * 0.5;
        let to = grab + (tip - origin) * 0.5;
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
        h.run();
        drag(&mut h, grab, to);
        let shapes = h.state().shapes();
        assert_eq!(shapes.len(), 2, "a copy was made");
        assert!(shapes[0].position[0].abs() < 1e-6, "the original stays: {:?}", shapes[0].position);
        assert!(shapes[1].position[0] > 0.1, "the copy moved: {:?}", shapes[1].position);
    }

    #[test]
    fn dragging_empty_space_orbits_the_camera() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        let before = h.state().camera;
        let rect = h.state().last_view;
        let from = rect.min + egui::vec2(rect.width() * 0.2, rect.height() * 0.8);
        drag(&mut h, from, from + egui::vec2(80.0, 0.0));
        let after = h.state().camera;
        assert!((after.yaw - before.yaw).abs() > 0.3, "yaw {} -> {}", before.yaw, after.yaw);
        assert_eq!(after.distance, before.distance);
    }

    #[test]
    fn clicking_an_axis_letter_looks_down_it_until_an_orbit() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        let rect = h.state().last_view;
        let x = axis_letters(rect, h.state().axis_screen())[0];
        h.hover_at(x);
        h.run();
        press(&mut h, x, true);
        press(&mut h, x, false);
        h.run();
        let c = h.state().camera;
        assert!(c.ortho && (c.yaw - std::f64::consts::FRAC_PI_2).abs() < 1e-9 && c.pitch == 0.0, "{c:?}");
        // Looking down x, its letter sits where the axes meet; clicking it again looks from the other end.
        let x = axis_letters(rect, h.state().axis_screen())[0];
        h.hover_at(x);
        h.run();
        press(&mut h, x, true);
        press(&mut h, x, false);
        h.run();
        let c = h.state().camera;
        assert!(c.ortho && (c.yaw + std::f64::consts::FRAC_PI_2).abs() < 1e-9, "{c:?}");
        let from = rect.min + egui::vec2(rect.width() * 0.2, rect.height() * 0.8);
        drag(&mut h, from, from + egui::vec2(80.0, 0.0));
        h.run();
        assert!(!h.state().camera.ortho, "orbiting goes back to perspective");
        h.state_mut().ortho = true;
        h.run();
        drag(&mut h, from, from + egui::vec2(80.0, 0.0));
        h.run();
        assert!(h.state().camera.ortho, "the menu's orthographic stays on through an orbit");
    }

    #[test]
    fn clicking_a_shape_in_the_viewport_selects_it() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add sphere");
        click(&mut h, "Add cube");
        h.run();
        // Frame the view on the shapes, then click the middle of it.
        h.state_mut().selection = None;
        h.run();
        h.run();
        let rect = h.state().last_view;
        let center = view_projection(h.state(), h.state().camera.target);
        assert!(rect.contains(center));
        h.hover_at(center);
        h.run();
        press(&mut h, center, true);
        press(&mut h, center, false);
        assert!(h.state().selection.is_some(), "a shape sits at the middle of the framed view");
    }

    #[test]
    fn shift_clicking_a_shape_in_the_viewport_selects_its_group() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add sphere");
        click(&mut h, "Add cube");
        {
            let c = h.state_mut();
            // The cube, under the middle of the view, into a group of its own.
            c.select_only(Some(vec![1]));
            c.group_selected();
            c.selection = None;
        }
        h.run();
        h.run();
        let center = view_projection(h.state(), h.state().camera.target);
        h.hover_at(center);
        h.run();
        press(&mut h, center, true);
        press(&mut h, center, false);
        let one = h.state().selected_paths();
        assert_eq!(one, vec![vec![1, 0]], "a plain click picks the shape in the group");
        // Unselected again, so the gizmo is not under the pointer.
        h.state_mut().selection = None;
        h.run();
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: center, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::SHIFT });
            h.run();
        }
        assert_eq!(h.state().selected_paths(), vec![vec![1]], "Shift-click picks the group");
    }

    #[test]
    fn snapping_rounds_a_dragged_position_to_the_grid() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        h.state_mut().snap = true;
        h.run();
        let c = h.state();
        let g = c.gizmo_geometry(c.last_view).unwrap();
        let origin = view_projection(c, g.origin);
        let tip = view_projection(c, [0, 1, 2].map(|k| g.origin[k] + g.axes[0][k] * g.length));
        let grab = origin + (tip - origin) * 0.5;
        drag(&mut h, grab, grab + (tip - origin) * 0.31);
        let x = h.state().shapes()[0].position[0];
        assert!(x > 0.05, "moved: {x}");
        assert!(((x / 0.05).round() * 0.05 - x).abs() < 1e-9, "{x} is a multiple of 0.05");
    }

    #[test]
    fn ctrl_and_alt_snap_a_drag_coarsely_and_finely_and_v_turns_snapping_on() {
        for (modifiers, step) in [(egui::Modifiers::COMMAND, 0.1), (egui::Modifiers::SHIFT, 0.01)] {
            let mut h = harness();
            h.run();
            click(&mut h, "Add cube");
            h.run();
            let c = h.state();
            let g = c.gizmo_geometry(c.last_view).unwrap();
            let origin = view_projection(c, g.origin);
            let tip = view_projection(c, [0, 1, 2].map(|k| g.origin[k] + g.axes[0][k] * g.length));
            let grab = origin + (tip - origin) * 0.5;
            assert!(!h.state().snap, "snapping is off");
            h.event(egui::Event::ModifiersChanged(modifiers));
            h.run();
            drag(&mut h, grab, grab + (tip - origin) * 0.37);
            let x = h.state().shapes()[0].position[0];
            assert!(x.abs() > 0.05, "moved: {x}");
            assert!(((x / step).round() * step - x).abs() < 1e-9, "{x} is a multiple of {step}");
        }
        let mut h = harness();
        h.run();
        h.hover_at(h.state().last_view.center());
        h.run();
        h.key_press(egui::Key::V);
        h.run();
        assert!(h.state().snap, "V turns snapping on");
        h.key_press(egui::Key::V);
        h.run();
        assert!(!h.state().snap, "and off");
    }

    #[test]
    fn the_middle_box_of_the_scale_gizmo_scales_every_axis() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        h.state_mut().tool = Tool::Scale;
        h.run();
        let c = h.state();
        let g = c.gizmo_geometry(c.last_view).unwrap();
        let middle = view_projection(c, g.origin);
        drag(&mut h, middle, middle + egui::vec2(70.0, 0.0));
        let scale = h.state().shapes()[0].scale;
        assert!(scale[0] > 1.5 && (scale[0] - scale[1]).abs() < 1e-9 && (scale[1] - scale[2]).abs() < 1e-9, "{scale:?}");
    }

    /// Two cubes, the second one at x = 2 with a different blend, both selected (the first holds the gizmo).
    fn two_selected_cubes(h: &mut Harness<'static, Composer>) {
        click(h, "Add cube");
        click(h, "Add cube");
        {
            let c = h.state_mut();
            let second = node_at_mut(c.shapes_mut().unwrap(), &[1]).unwrap();
            second.position = [2.0, 0.0, 0.0];
            second.set("blend", Value::from(0.3));
            c.touch();
            // The one picked last is the active one, with the gizmo: the first cube.
            c.select_only(Some(vec![1]));
            c.toggle_selected(vec![0]);
        }
        h.run();
    }

    #[test]
    fn ctrl_click_in_the_outliner_adds_to_the_selection() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        click(&mut h, "Cube");
        h.get_all_by_label("Sphere").next().unwrap().click_modifiers(egui::Modifiers::COMMAND);
        h.run();
        assert_eq!(h.state().selected_paths(), vec![vec![1], vec![0]], "the row added is the active one, first");
        h.get_by_label("2 shapes");
        // Again takes it out.
        h.get_all_by_label("Sphere").next().unwrap().click_modifiers(egui::Modifiers::COMMAND);
        h.run();
        assert_eq!(h.state().selected_paths(), vec![vec![0]]);
    }

    #[test]
    fn shift_click_in_the_outliner_selects_the_rows_between() {
        let mut h = Harness::builder().with_size(egui::Vec2::new(1200.0, 800.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, composer: &mut Composer| {
                crate::fieldclip::install(ui.ctx());
                let mut pv = crate::Preview::default();
                composer.toolbar(ui, &mut pv);
                composer.show(ui, wgpu::TextureFormat::Rgba8Unorm, &mut pv);
            },
            Composer::default(),
        );
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        click(&mut h, "Add cylinder");
        click(&mut h, "Cube");
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        h.run();
        h.get_all_by_label("Cylinder").next().unwrap().click_modifiers(egui::Modifiers::SHIFT);
        h.run();
        assert_eq!(h.state().selected_paths(), vec![vec![2], vec![0], vec![1]], "from the selected row to the clicked one");
        assert_eq!(h.state().selection, Some(vec![2]), "the row clicked is the active one");
        h.get_all_by_label("Sphere").next().unwrap().click_modifiers(egui::Modifiers::SHIFT);
        h.run();
        assert_eq!(h.state().selected_paths(), vec![vec![1], vec![0]], "a shorter range from the same start replaces the longer one");
    }

    #[test]
    fn moving_the_first_of_two_selected_shapes_moves_both() {
        let mut h = harness();
        h.run();
        two_selected_cubes(&mut h);
        let c = h.state();
        let g = c.gizmo_geometry(c.last_view).expect("the first cube has the gizmo");
        let origin = view_projection(c, g.origin);
        let tip = view_projection(c, [0, 1, 2].map(|k| g.origin[k] + g.axes[1][k] * g.length));
        let grab = origin + (tip - origin) * 0.5;
        drag(&mut h, grab, grab + (tip - origin) * 0.5);
        let shapes = h.state().shapes();
        let (a, b) = (shapes[0].position, shapes[1].position);
        assert!(a[1] > 0.1, "the first moved up: {a:?}");
        assert!((b[1] - a[1]).abs() < 1e-9 && (b[0] - 2.0).abs() < 1e-9, "the second moved the same: {b:?}");
    }

    #[test]
    fn scaling_two_selected_shapes_keeps_their_arrangement() {
        let mut h = harness();
        h.run();
        two_selected_cubes(&mut h);
        h.state_mut().tool = Tool::Scale;
        h.run();
        let c = h.state();
        let g = c.gizmo_geometry(c.last_view).unwrap();
        let middle = view_projection(c, g.origin);
        drag(&mut h, middle, middle + egui::vec2(70.0, 0.0));
        let shapes = h.state().shapes();
        let factor = shapes[0].scale[0];
        assert!(factor > 1.5, "{factor}");
        assert!((shapes[1].scale[0] - factor).abs() < 1e-6, "the second grew as much: {:?}", shapes[1].scale);
        assert!((shapes[1].position[0] - 2.0 * factor).abs() < 1e-6, "and moved away from the first as much: {:?}", shapes[1].position);
    }

    #[test]
    fn the_inspector_edits_every_selected_shape() {
        use egui::accesskit::Role;
        let mut h = harness();
        h.run();
        two_selected_cubes(&mut h);
        assert!(SHARED.with(|s| !s.borrow().active), "the shared edit ends with the frame");
        let (common, mixed) = {
            let shapes = h.state().shapes();
            shared_settings(&[&shapes[0], &shapes[1]])
        };
        assert!(common.contains("blend") && common.contains("round"));
        assert!(mixed.contains("blend") && mixed.contains("position.0") && !mixed.contains("position.1") && !mixed.contains("round"));
        // Dragging the Blend field sets both cubes' blend to the first one's new value.
        let from = h.get_by_role_and_label(Role::SpinButton, "Blend").rect().center();
        drag(&mut h, from, from + egui::vec2(40.0, 0.0));
        let shapes = h.state().shapes();
        let (a, b) = (shapes[0].number("blend").unwrap(), shapes[1].number("blend").unwrap());
        assert!((a - 0.02).abs() > 1e-6, "the blend changed: {a}");
        assert_eq!(a, b, "and is the same for both");
        assert_eq!(shapes[1].position[0], 2.0, "nothing else was copied");
    }

    #[test]
    fn a_shape_and_a_group_share_only_what_both_have() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        h.state_mut().add_node(new_group());
        h.state_mut().select_only(Some(vec![0]));
        h.state_mut().toggle_selected(vec![1]);
        h.run();
        h.get_by_label("2 nodes");
        assert!(h.query_by_label("Round").is_none(), "a group has no modifiers");
        assert!(h.query_by_label("Form").is_none());
        h.get_by_label("Blend");
    }

    #[test]
    fn delete_removes_every_selected_node() {
        let mut c = Composer::default();
        for brush in ["cube", "sphere", "cylinder"] {
            c.add_node(new_shape(brush));
        }
        c.select_only(Some(vec![0]));
        c.toggle_selected(vec![2]);
        c.delete_selected();
        assert_eq!(c.shapes().len(), 1);
        assert_eq!(c.shapes()[0].text("brush"), Some("sphere"));
        assert_eq!(c.selection, None);
    }

    #[test]
    fn with_nothing_selected_the_inspector_edits_the_layer() {
        use egui::accesskit::Role;
        let mut h = harness();
        h.run();
        let fields: Vec<_> = h.get_all_by_role_and_label(Role::SpinButton, "Position").collect();
        assert_eq!(fields.len(), 3);
        let from = fields[1].rect().center();
        drop(fields);
        drag(&mut h, from, from + egui::vec2(40.0, 0.0));
        assert!(h.state().file.layers[0].position[1] > 0.1, "{:?}", h.state().file.layers[0].position);
        assert_eq!(h.state().file.layers[0].position[0], 0.0);
    }

    #[test]
    fn control_d_duplicates_the_selected_shape() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add sphere");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::D);
        h.run();
        assert_eq!(h.state().shapes().len(), 2);
    }

    #[test]
    fn x_and_delete_both_delete_the_selected_shape() {
        for key in [egui::Key::X, egui::Key::Delete] {
            let mut h = harness();
            h.run();
            click(&mut h, "Add cube");
            click(&mut h, "Add sphere");
            h.key_press(key);
            h.run();
            assert_eq!(h.state().shapes().len(), 1, "{key:?}");
        }
    }

    #[test]
    fn the_visibility_checkbox_hides_a_shape_and_c_frames_the_selection() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        assert!(!h.state().shapes()[0].hidden);
        click(&mut h, "Visible: Cube");
        assert!(h.state().shapes()[0].hidden, "the cube is hidden");
        assert!(!h.state().shapes()[1].hidden);
        // Move the sphere away, then C brings the camera to it.
        h.state_mut().shapes_mut().unwrap()[1].position = [30.0, 0.0, 0.0];
        h.state_mut().touch();
        h.run();
        h.key_press(egui::Key::C);
        h.run();
        let target = h.state().camera.target;
        assert!((target[0] - 30.0).abs() < 1e-6, "the camera looks at the sphere: {target:?}");
    }

    #[test]
    fn h_hides_and_shows_the_selection_and_shift_h_shows_all_of_the_layer() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        click(&mut h, "Add sphere");
        let hidden = |h: &Harness<Composer>| h.state().shapes().iter().map(|n| n.hidden).collect::<Vec<_>>();
        h.key_press(egui::Key::H);
        h.run();
        assert_eq!(hidden(&h), [false, true], "the selected sphere");
        // One of the two is still shown: both go, then both come back.
        h.state_mut().select_several(vec![vec![0], vec![1]]);
        h.key_press(egui::Key::H);
        h.run();
        assert_eq!(hidden(&h), [true, true]);
        h.key_press(egui::Key::H);
        h.run();
        assert_eq!(hidden(&h), [false, false]);
        // Shift+H reaches into groups, and leaves other layers alone.
        h.state_mut().select_only(Some(vec![1]));
        h.state_mut().group_selected();
        h.state_mut().shapes_mut().unwrap()[0].hidden = true;
        h.state_mut().shapes_mut().unwrap()[1].children.as_mut().unwrap()[0].hidden = true;
        h.state_mut().add_layer();
        let mut other = new_shape("cube");
        other.hidden = true;
        h.state_mut().shapes_mut().unwrap().push(other);
        h.state_mut().switch_layer(0);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::H);
        h.run();
        assert_eq!(hidden(&h), [false, false]);
        assert!(!h.state().shapes()[1].children()[0].hidden, "inside the group");
        h.state_mut().switch_layer(1);
        assert_eq!(hidden(&h), [true], "the other layer");
    }

    #[test]
    fn the_layer_eye_hides_the_layer() {
        let mut h = harness();
        h.run();
        let name = h.state().file.layers[0].name.clone();
        click(&mut h, &format!("Visible: {name}"));
        assert!(h.state().file.layers[0].hidden);
        click(&mut h, &format!("Visible: {name}"));
        assert!(!h.state().file.layers[0].hidden);
    }

    #[test]
    fn the_window_title_follows_the_composition() {
        let mut c = Composer::default();
        assert_eq!(c.title(), "untitled");
        c.add_node(new_shape("cube"));
        assert_eq!(c.title(), "untitled *");
    }

    #[test]
    fn saving_into_the_library_asks_for_a_picture() {
        let _turn = crate::library::TURN.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join("geode_composer_library");
        crate::library::create_folders(&root).unwrap();
        crate::library::set_root(Some(root.clone()));
        crate::library::set_thumbnails(true);
        crate::library::take_requests();
        let mut c = Composer::default();
        c.add_node(new_shape("sphere"));
        c.path = Some(root.join("SDFs").join("ball.sdf"));
        c.save(false);
        let asked = crate::library::take_requests();
        crate::library::set_root(None);
        assert_eq!(asked, vec![root.join("SDFs").join("ball.sdf")]);
        assert!(root.join("SDFs").join("ball.sdf").is_file());
    }

    #[test]
    fn isolate_shows_only_the_active_layer_and_leaves_the_document_alone() {
        let mut h = harness();
        h.state_mut().add_layer();
        h.state_mut().add_layer();
        h.state_mut().file.layers[0].hidden = true;
        h.state_mut().fields = None;
        h.run();
        let shown = |h: &mut Harness<Composer>| h.state_mut().fields().iter().map(|f| !f.hidden).collect::<Vec<_>>();
        let before = serde_json::to_string(&h.state().file).unwrap();
        assert_eq!(shown(&mut h), [false, true, true]);
        h.key_press(egui::Key::I);
        h.run();
        assert_eq!(shown(&mut h), [false, false, true]);
        // It follows the active layer, also to one whose eye is off.
        h.state_mut().switch_layer(0);
        h.run();
        assert_eq!(shown(&mut h), [true, false, false]);
        click(&mut h, "Isolate layer");
        assert_eq!(shown(&mut h), [false, true, true]);
        assert_eq!(serde_json::to_string(&h.state().file).unwrap(), before);
    }

    #[test]
    fn a_layer_with_unknown_nodes_says_so() {
        let mut h = harness();
        h.run();
        let mut odd = new_shape("sphere");
        odd.kind = "sculpt".into();
        h.state_mut().add_node(odd);
        h.state_mut().add_node(new_shape("sphere"));
        h.run();
        h.get_by_label_contains("cannot draw yet");
    }

    #[test]
    fn a_new_spline_is_drawn_and_lists_its_points() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add spline");
        let spline = &h.state().shapes()[0];
        assert_eq!(spline.kind, "spline");
        assert_eq!(spline.children().len(), 3);
        assert_eq!(h.get_all_by_label("Point").count(), 3, "the outliner lists the points");
        let field = layer_fields(&h.state().file).remove(0);
        assert!(!field.has_unsupported);
        assert!(field.distance([0.0, 0.2, 0.0]).unwrap() < -0.1, "the middle point is inside the tube");
        assert!(field.distance([0.0, 2.0, 0.0]).unwrap() > 1.0);
        // The add-point button adds after the end and selects the new point.
        click(&mut h, "Add point");
        assert_eq!(h.state().shapes()[0].children().len(), 4);
        assert_eq!(h.state().selection, Some(vec![0, 3]));
        h.get_by_label("Add point after this one");
    }

    #[test]
    fn points_stay_in_their_spline() {
        let mut c = Composer::default();
        c.add_node(new_spline());
        c.add_node(new_shape("cube"));
        assert_eq!(c.shapes().len(), 2);
        // A shape added while a point is selected goes after the spline.
        c.selection = Some(vec![0, 1]);
        c.add_node(new_shape("sphere"));
        assert_eq!(c.selection, Some(vec![1]));
        assert_eq!(c.shapes()[0].children().len(), 3);
        // A point cannot leave its spline, be grouped or be dropped onto by a shape.
        c.move_node(&[0, 1], Some(&[2]), DropZone::After);
        c.move_node(&[2], Some(&[0, 1]), DropZone::Before);
        c.selection = Some(vec![0, 1]);
        c.group_selected();
        assert_eq!(c.shapes().len(), 3);
        assert_eq!(c.shapes()[0].children().len(), 3);
        // Points can change places within it.
        let first = c.shapes()[0].children()[0].position;
        c.move_node(&[0, 0], Some(&[0, 2]), DropZone::After);
        assert_eq!(c.shapes()[0].children()[2].position, first);
        // Deleting stops at two points.
        c.selection = Some(vec![0, 0]);
        c.delete_selected();
        c.selection = Some(vec![0, 0]);
        c.delete_selected();
        assert_eq!(c.shapes()[0].children().len(), 2);
    }

    #[test]
    fn a_points_dot_moves_it_and_its_ring_sizes_it() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add spline");
        h.state_mut().selection = Some(vec![0, 1]);
        h.run();
        assert!(h.state().gizmo_geometry(h.state().last_view).is_none(), "a point has no move gizmo");
        let rect = h.state().last_view;
        let handles = h.state().point_handles(rect.size());
        assert_eq!(handles.len(), 3, "every point of the spline shows a handle");
        let (_, at, ring) = handles.iter().find(|(path, ..)| *path == vec![0, 1]).unwrap().clone();
        let before = h.state().shapes()[0].children()[1].clone();
        drag(&mut h, rect.min + at.to_vec2(), rect.min + at.to_vec2() + egui::vec2(60.0, 0.0));
        let moved = h.state().shapes()[0].children()[1].clone();
        assert!(moved.position[0] > before.position[0] + 0.05, "{:?} -> {:?}", before.position, moved.position);
        assert_eq!(moved.scale, before.scale);
        // Grab the ring on its right side and pull it out to twice the radius.
        let rect = h.state().last_view;
        let (_, at, ring2) = h.state().point_handles(rect.size()).into_iter().find(|(path, ..)| *path == vec![0, 1]).unwrap();
        assert!((ring2 - ring).abs() < 1.0);
        drag(&mut h, rect.min + at.to_vec2() + egui::vec2(ring2, 0.0), rect.min + at.to_vec2() + egui::vec2(2.0 * ring2, 0.0));
        let sized = h.state().shapes()[0].children()[1].scale;
        assert!(sized[0] > 1.6 * before.scale[0] && sized[0] == sized[1] && sized[1] == sized[2], "{sized:?}");
        // Clicking another point's dot selects it.
        let rect = h.state().last_view;
        let (_, other, _) = h.state().point_handles(rect.size()).into_iter().find(|(path, ..)| *path == vec![0, 2]).unwrap();
        h.hover_at(rect.min + other.to_vec2());
        h.run();
        press(&mut h, rect.min + other.to_vec2(), true);
        press(&mut h, rect.min + other.to_vec2(), false);
        assert_eq!(h.state().selection, Some(vec![0, 2]));
    }

    #[test]
    fn the_number_keys_look_down_an_axis() {
        let mut h = harness();
        h.run();
        h.key_press(egui::Key::Num3);
        h.run();
        assert!((h.state().camera.yaw - std::f64::consts::FRAC_PI_2).abs() < 1e-9 && h.state().camera.pitch == 0.0);
        h.key_press(egui::Key::Num7);
        h.run();
        assert!(h.state().camera.pitch > 1.4);
    }

    #[test]
    fn the_outliner_dropdowns_change_the_operation_and_the_shape() {
        let mut h = harness();
        h.run();
        click(&mut h, "Add cube");
        h.state_mut().selection = None;
        h.run();
        click(&mut h, "Operation: Add");
        click(&mut h, "Subtract");
        assert_eq!(h.state().shapes()[0].text("mode"), Some("sub"));
        click(&mut h, "Shape: cube");
        click(&mut h, "Cylinder");
        assert_eq!(h.state().shapes()[0].text("brush"), Some("cylinder"));
    }

    #[test]
    fn inserting_a_file_adds_a_group_per_layer_with_its_placement() {
        let path = std::env::temp_dir().join("geode_insert_test.sdf");
        let mut file = blank_file();
        file.assemblies[0].shapes.push(new_shape("sphere"));
        file.layers[0].name = "First".into();
        let mut second = new_layer("Second", 0);
        second.position = [4.0, 0.0, 0.0];
        second.scale = [2.0; 3];
        file.layers.push(second);
        file.save(&path).unwrap();
        let mut c = Composer::default();
        c.insert_file(&path).unwrap();
        let outer = &c.shapes()[0];
        assert_eq!(outer.kind, "group");
        assert_eq!(outer.name, "geode_insert_test");
        let layers = outer.children();
        assert_eq!(layers.len(), 2);
        assert_eq!((layers[0].name.as_str(), layers[0].position), ("First", [0.0; 3]));
        assert_eq!((layers[1].name.as_str(), layers[1].position, layers[1].scale), ("Second", [4.0, 0.0, 0.0], [2.0; 3]));
        assert_eq!(layers[1].children().len(), 1);
    }
}

#[cfg(test)]
mod pie_tests {
    use super::*;
    use crate::pie::slot_direction;
    use egui_kittest::{Harness, kittest::Queryable};
    use pie_menus::Menu;

    fn harness() -> Harness<'static, Composer> {
        Harness::builder().with_size(egui::Vec2::new(1200.0, 800.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            |ui, composer: &mut Composer| {
                let mut pv = crate::Preview::default();
                composer.toolbar(ui, &mut pv);
                composer.show(ui, wgpu::TextureFormat::Rgba8Unorm, &mut pv);
            },
            Composer::default(),
        )
    }

    fn click_at(h: &mut Harness<'static, Composer>, pos: egui::Pos2, button: egui::PointerButton) {
        h.hover_at(pos);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() });
            h.run();
        }
    }

    fn centre(h: &Harness<'static, Composer>) -> egui::Pos2 {
        h.state().last_view.center()
    }

    fn menu(h: &Harness<'static, Composer>) -> Option<Menu> {
        h.state().pie.as_ref().map(|p| p.menu)
    }

    /// A composer with one shape of `brush`, selected, and the pointer over the middle of the view.
    fn with_shape(brush: &str) -> Harness<'static, Composer> {
        let mut h = harness();
        h.run();
        h.get_by_label(&format!("Add {brush}")).click();
        h.run();
        let c = centre(&h);
        h.hover_at(c + egui::vec2(-300.0, 200.0));
        h.run();
        h
    }

    /// Clicks option `index` of the open pie (by place: a toolbar or inspector widget may share its name).
    fn click_item(h: &mut Harness<'static, Composer>, index: usize) {
        let at = h.state().pie.as_ref().expect("a pie is open").item_rects()[index].left_center() + egui::vec2(12.0, 0.0);
        click_at(h, at, egui::PointerButton::Primary);
    }

    fn tap(h: &mut Harness<'static, Composer>, key: egui::Key) {
        h.key_press(key);
        h.run();
    }

    /// Holds `key`, moves the pointer toward option `index` of `count`, and lets go.
    fn flick(h: &mut Harness<'static, Composer>, key: egui::Key, index: usize, count: usize) {
        let from = h.state().last_view.center();
        h.hover_at(from);
        h.run();
        h.key_down(key);
        h.run();
        assert!(h.state().pie.is_some(), "the pie opens on {key:?}");
        for step in 1..=4 {
            h.hover_at(from + slot_direction(index, count) * 30.0 * step as f32);
            h.run();
        }
        assert!(h.state().pie.as_ref().unwrap().is_hover_mode());
        h.key_up(key);
        h.run();
    }

    #[test]
    fn tapping_s_with_nothing_selected_opens_the_add_menu_and_clicking_an_option_starts_placing_it() {
        let mut h = harness();
        h.run();
        h.hover_at(centre(&h));
        h.run();
        tap(&mut h, egui::Key::S);
        assert_eq!(menu(&h), Some(Menu::Shape));
        assert!(h.state().shape_menu_adds());
        assert!(!h.state().pie.as_ref().unwrap().is_hover_mode(), "a tap leaves the menu open");
        h.run();
        assert_eq!(menu(&h), Some(Menu::Shape), "it stays open after the key is up");
        h.get_by_label("Cube").click();
        h.run();
        assert_eq!(menu(&h), None);
        assert_eq!(h.state().place.as_ref().and_then(|p| p.node.text("brush")), Some("cube"));
    }

    #[test]
    fn holding_s_and_letting_go_toward_an_option_runs_it() {
        let mut h = with_shape("cube");
        // Shape menu: sphere, cube, cylinder, prism, polygon, lathe.
        flick(&mut h, egui::Key::S, 2, BRUSHES.len());
        assert_eq!(menu(&h), None);
        assert_eq!(h.state().shapes()[0].text("brush"), Some("cylinder"));
        assert_eq!(h.state().shapes()[0].name, "Cylinder");
    }

    #[test]
    fn the_same_key_escape_and_another_pie_key_close_or_switch_the_menu() {
        let mut h = with_shape("cube");
        h.hover_at(centre(&h));
        h.run();
        tap(&mut h, egui::Key::A);
        tap(&mut h, egui::Key::A);
        assert_eq!(menu(&h), None, "the same key closes it");
        tap(&mut h, egui::Key::Z);
        assert_eq!(menu(&h), Some(Menu::Function));
        tap(&mut h, egui::Key::Escape);
        assert_eq!(menu(&h), None, "Escape closes it");
        tap(&mut h, egui::Key::D);
        tap(&mut h, egui::Key::Space);
        assert_eq!(menu(&h), Some(Menu::Main), "another pie key opens its menu instead");
        // Its number keys choose options, and do not turn the view (1 is also "look at the front").
        let yaw = h.state().camera.yaw;
        tap(&mut h, egui::Key::Num1);
        assert_eq!(menu(&h), Some(Menu::Shape), "1 is the Shape submenu");
        assert_eq!(h.state().camera.yaw, yaw);
    }

    #[test]
    fn a_held_key_s_repeats_do_not_close_the_menu() {
        let mut h = with_shape("cube");
        h.hover_at(centre(&h));
        h.run();
        h.key_down(egui::Key::A);
        h.run();
        for _ in 0..3 {
            h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: true, modifiers: Default::default() });
            h.run();
        }
        assert_eq!(menu(&h), Some(Menu::Align));
        h.key_up(egui::Key::A);
        h.run();
        assert_eq!(menu(&h), Some(Menu::Align), "let go without moving: it stays open");
    }

    #[test]
    fn letting_go_on_a_number_drags_it_and_a_click_keeps_it_as_one_undo_step() {
        let mut h = with_shape("sphere");
        // Function menu for "add": ten operations, blend range, blend edge.
        flick(&mut h, egui::Key::Z, MODES.len(), MODES.len() + 2);
        assert!(h.state().pie.as_ref().is_some_and(|p| p.is_dragging()));
        // 100 points to the right at 0.002 a point.
        let from = h.state().last_view.center() + slot_direction(MODES.len(), MODES.len() + 2) * 120.0;
        h.hover_at(from + egui::vec2(100.0, 0.0));
        h.run();
        let blend = h.state().shapes()[0].number("blend").unwrap();
        assert!((blend - 0.2).abs() < 1e-6, "{blend}");
        assert!(h.state().undo.len() == 1, "nothing is committed while dragging");
        click_at(&mut h, from + egui::vec2(100.0, 0.0), egui::PointerButton::Primary);
        assert_eq!(menu(&h), None);
        assert_eq!(h.state().selection, Some(vec![0]), "the click that kept the value did not reach the view");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run();
        assert_eq!(h.state().shapes().len(), 1);
        assert_eq!(h.state().shapes()[0].number("blend"), Some(0.0));
    }

    #[test]
    fn escape_puts_a_dragged_number_back() {
        let mut h = with_shape("cube");
        flick(&mut h, egui::Key::Z, MODES.len(), MODES.len() + 2);
        let c = centre(&h);
        h.hover_at(c + egui::vec2(250.0, 0.0));
        h.run();
        tap(&mut h, egui::Key::Escape);
        assert_eq!(menu(&h), None);
        assert_eq!(h.state().shapes()[0].number("blend"), Some(0.0));
    }

    #[test]
    fn a_click_outside_closes_the_menu_and_leaves_the_selection() {
        let mut h = with_shape("cube");
        h.hover_at(centre(&h));
        h.run();
        tap(&mut h, egui::Key::D);
        assert_eq!(menu(&h), Some(Menu::Details));
        let corner = h.state().last_view.left_top() + egui::vec2(20.0, 60.0);
        click_at(&mut h, corner, egui::PointerButton::Primary);
        assert_eq!(menu(&h), None);
        assert_eq!(h.state().selection, Some(vec![0]));
    }

    #[test]
    fn a_click_in_the_middle_closes_the_menu() {
        let mut h = with_shape("cube");
        let c = centre(&h);
        h.hover_at(c);
        h.run();
        tap(&mut h, egui::Key::S);
        assert_eq!(menu(&h), Some(Menu::Shape));
        click_at(&mut h, c, egui::PointerButton::Primary);
        assert_eq!(menu(&h), None);
        assert_eq!(h.state().shapes()[0].text("brush"), Some("cube"));
        assert_eq!(h.state().selection, Some(vec![0]));
    }

    #[test]
    fn the_details_menu_edits_the_selected_shape() {
        let mut h = with_shape("cube");
        h.hover_at(centre(&h));
        h.run();
        tap(&mut h, egui::Key::D);
        click_item(&mut h, 0);
        assert_eq!(h.state().shapes()[0].flag("chamfer"), Some(true));
        assert_eq!(menu(&h), Some(Menu::Details), "a click on a switch keeps the menu open");
        // Chamfer, round, bevel, thickness, cone, repeats.
        h.get_by_label("Repeats: linear").click();
        h.run();
        assert_eq!(h.state().shapes()[0].text("repeat_mode"), Some("radial"));
    }

    fn projected(c: &Composer, p: V3) -> egui::Pos2 {
        let rect = c.last_view;
        let q = c.camera.project(p, [rect.width(), rect.height()]).expect("in front of the camera");
        rect.min + egui::vec2(q[0], q[1])
    }

    #[test]
    fn a_click_in_place_mode_puts_the_shape_on_the_surface_and_selects_it() {
        let mut h = with_shape("sphere");
        let sphere = h.state().file.clone();
        h.state_mut().start_placing("cube");
        h.run();
        let at = projected(h.state(), [0.3, 0.2, 0.0]);
        h.hover_at(at);
        h.run();
        assert!(h.state().place_ghost().is_some(), "the shape follows the pointer");
        assert_eq!(h.state().shapes().len(), 1, "the ghost is not in the document");
        click_at(&mut h, at, egui::PointerButton::Primary);
        let c = h.state();
        assert_eq!(c.shapes().len(), 2);
        let placed = &c.shapes()[1];
        assert_eq!(placed.text("brush"), Some("cube"));
        assert_eq!(c.selection, Some(vec![1]));
        let d = layer_fields(&sphere)[0].distance(placed.position).unwrap();
        assert!(d.abs() < 0.01, "on the sphere's surface: {d}");
        // Standing along the normal: its +Y points away from the sphere's centre.
        let up = column(&euler_matrix(placed.rotation), 1);
        let out = placed.position.map(|v| v / dot(placed.position, placed.position).sqrt());
        assert!(dot(up, out) > 0.95, "{up:?} {out:?}");
        assert!(c.is_placing(), "place mode goes on");
    }

    #[test]
    fn in_an_empty_scene_a_shape_is_placed_on_the_ground() {
        let mut h = harness();
        h.run();
        h.state_mut().start_placing("sphere");
        let at = centre(&h) + egui::vec2(0.0, 40.0);
        click_at(&mut h, at, egui::PointerButton::Primary);
        assert_eq!(h.state().shapes().len(), 1);
        assert!(h.state().shapes()[0].position[1].abs() < 1e-6);
    }

    fn wheel(h: &mut Harness<'static, Composer>, modifiers: egui::Modifiers) {
        h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: egui::vec2(0.0, 1.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers });
        // egui eases scrolling out over several frames.
        h.run_steps(20);
    }

    #[test]
    fn the_wheel_sizes_and_with_shift_ctrl_alt_changes_blend_form_and_operation() {
        let mut h = harness();
        h.run();
        h.state_mut().start_placing("sphere");
        h.hover_at(centre(&h));
        h.run();
        let distance = h.state().camera.distance;
        let size = h.state().place.as_ref().unwrap().size;
        wheel(&mut h, egui::Modifiers::NONE);
        assert!(h.state().place.as_ref().unwrap().size > size);
        assert_eq!(h.state().camera.distance, distance, "the wheel does not zoom while placing");
        wheel(&mut h, egui::Modifiers::SHIFT);
        assert!(h.state().place.as_ref().unwrap().node.number("blend").unwrap() > 0.0);
        wheel(&mut h, egui::Modifiers::COMMAND);
        assert_eq!(h.state().place.as_ref().unwrap().node.text("brush"), Some("lathe"), "wheel up goes back round the list");
        wheel(&mut h, egui::Modifiers::ALT);
        assert_eq!(h.state().place.as_ref().unwrap().node.text("mode"), Some(MODES[MODES.len() - 1].0));
        assert!(h.state().hint()[0].label.starts_with("Placing Lathe (Seam"), "{:?}", h.state().hint());
    }

    #[test]
    fn escape_and_a_right_click_stop_placing() {
        let mut h = with_shape("sphere");
        h.state_mut().start_placing("cube");
        h.run();
        tap(&mut h, egui::Key::Escape);
        assert!(!h.state().is_placing());
        h.state_mut().start_placing("cube");
        let at = centre(&h) + egui::vec2(300.0, -200.0);
        click_at(&mut h, at, egui::PointerButton::Secondary);
        assert!(!h.state().is_placing());
        assert_eq!(h.state().shapes().len(), 1);
    }

    /// The transform key (Q) down or up.
    fn q(h: &mut Harness<'static, Composer>, down: bool) {
        if down {
            h.key_down(egui::Key::Q);
        } else {
            h.key_up(egui::Key::Q);
        }
        h.run();
    }

    fn shift(h: &mut Harness<'static, Composer>, down: bool) {
        h.event(egui::Event::ModifiersChanged(if down { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE }));
        h.run();
    }

    /// A cube at the origin, selected, with `tool`; the pointer at the cube's middle.
    fn cube_with(tool: Tool) -> (Harness<'static, Composer>, egui::Pos2) {
        let mut h = with_shape("cube");
        h.state_mut().tool = tool;
        h.run();
        let middle = projected(h.state(), [0.0; 3]);
        h.hover_at(middle);
        h.run();
        (h, middle)
    }

    /// Depth along the view and the screen point of `p`.
    fn on_screen(c: &Composer, p: V3) -> (f64, egui::Pos2) {
        let (forward, ..) = c.camera.basis();
        let eye = c.camera.eye();
        (dot([0, 1, 2].map(|k| p[k] - eye[k]), forward), projected(c, p))
    }

    #[test]
    fn dragging_the_move_gizmo_s_middle_dot_moves_in_the_view_plane() {
        let (mut h, middle) = cube_with(Tool::Move);
        let (depth, _) = on_screen(h.state(), [0.0; 3]);
        let to = middle + egui::vec2(60.0, 25.0);
        drag_to(&mut h, middle, to);
        let p = h.state().shapes()[0].position;
        let (d, at) = on_screen(h.state(), p);
        assert!((d - depth).abs() < 1e-6, "stays at its depth: {d} {depth}");
        // Measured in this frame's view (the panels beside it may have changed its width a little).
        let moved = at - on_screen(h.state(), [0.0; 3]).1;
        assert!((moved - (to - middle)).length() < 1.0, "follows the pointer: {moved:?}");
    }

    fn drag_to(h: &mut Harness<'static, Composer>, from: egui::Pos2, to: egui::Pos2) {
        h.hover_at(from);
        h.run();
        h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.run();
        for step in 1..=10 {
            h.hover_at(from + (to - from) * step as f32 / 10.0);
            h.run();
        }
        h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.run();
    }

    #[test]
    fn holding_q_and_moving_moves_the_shape_in_the_view_and_letting_go_keeps_it() {
        let (mut h, middle) = cube_with(Tool::Move);
        let start = middle + egui::vec2(-80.0, 40.0);
        h.hover_at(start);
        h.run();
        let undo = h.state().undo.len();
        q(&mut h, true);
        let to = start + egui::vec2(50.0, -30.0);
        h.hover_at(to);
        h.run();
        assert!(h.state().drag.as_ref().is_some_and(|d| d.modal));
        let (_, at) = on_screen(h.state(), h.state().shapes()[0].position);
        let moved = at - on_screen(h.state(), [0.0; 3]).1;
        assert!((moved - egui::vec2(50.0, -30.0)).length() < 1.0, "{moved:?}");
        assert_eq!(h.state().undo.len(), undo, "nothing is committed while it moves");
        q(&mut h, false);
        assert!(h.state().drag.is_none());
        assert_eq!(h.state().undo.len(), undo + 1);
        let moved = h.state().shapes()[0].position;
        h.hover_at(to + egui::vec2(40.0, 0.0));
        h.run();
        assert_eq!(h.state().shapes()[0].position, moved, "the pointer no longer moves it");
    }

    #[test]
    fn ctrl_held_with_q_snaps_the_transform_to_coarse_steps() {
        let (mut h, middle) = cube_with(Tool::Move);
        let start = middle + egui::vec2(-80.0, 40.0);
        h.hover_at(start);
        h.run();
        q(&mut h, true);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
        h.run();
        h.hover_at(start + egui::vec2(53.0, -31.0));
        h.run();
        assert!(h.state().drag.as_ref().is_some_and(|d| d.modal), "Ctrl does not end the transform");
        let p = h.state().shapes()[0].position;
        assert!(p.iter().any(|v| v.abs() > 0.05), "moved: {p:?}");
        assert!(p.iter().all(|v| ((v / 0.1).round() * 0.1 - v).abs() < 1e-9), "{p:?} in steps of 0.1");
    }

    #[test]
    fn q_with_rotate_turns_the_shape_on_screen_the_way_the_pointer_goes_round() {
        let (mut h, _) = cube_with(Tool::Rotate);
        let middle = projected(h.state(), [0.0; 3]);
        let start = middle + egui::vec2(100.0, 0.0);
        h.hover_at(start);
        h.run();
        q(&mut h, true);
        // A quarter turn clockwise on screen: from right of the middle to below it.
        for step in 1..=6 {
            let middle = projected(h.state(), [0.0; 3]);
            let a = std::f32::consts::FRAC_PI_2 * step as f32 / 6.0;
            h.hover_at(middle + egui::vec2(a.cos(), a.sin()) * 100.0);
            h.run();
        }
        let c = h.state();
        let r = euler_matrix(c.shapes()[0].rotation);
        let (forward, right, _) = c.camera.basis();
        let f = rotate(&r, forward);
        assert!(dot(f, forward) > 0.999, "turned about the view's direction");
        // What pointed right on screen now points down.
        let tip = rotate(&r, right);
        let (_, a) = on_screen(c, [0.0; 3]);
        let (_, b) = on_screen(c, tip.map(|v| v * 0.5));
        let d = (b - a).normalized();
        assert!(d.y > 0.99, "{d:?}");
    }

    #[test]
    fn q_with_scale_grows_to_the_right_and_a_right_click_puts_it_back() {
        let (mut h, middle) = cube_with(Tool::Scale);
        let start = middle + egui::vec2(-50.0, 60.0);
        h.hover_at(start);
        h.run();
        q(&mut h, true);
        h.hover_at(start + egui::vec2(100.0, 0.0));
        h.run();
        let s = h.state().shapes()[0].scale;
        assert!((s[0] - std::f64::consts::E).abs() < 1e-6 && s[0] == s[1] && s[1] == s[2], "{s:?}");
        let undo = h.state().undo.len();
        click_at(&mut h, start + egui::vec2(100.0, 0.0), egui::PointerButton::Secondary);
        assert_eq!(h.state().shapes()[0].scale, [1.0; 3]);
        assert_eq!(h.state().undo.len(), undo, "a cancel leaves no undo step");
        h.hover_at(start + egui::vec2(140.0, 0.0));
        h.run();
        assert_eq!(h.state().shapes()[0].scale, [1.0; 3], "still holding Q does not start again");
    }

    #[test]
    fn shift_drag_with_the_button_down_still_pans() {
        let (mut h, middle) = cube_with(Tool::Move);
        let start = middle + egui::vec2(-150.0, 100.0);
        h.hover_at(start);
        h.run();
        shift(&mut h, true);
        let target = h.state().camera.target;
        h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::SHIFT });
        h.run();
        for step in 1..=10 {
            h.hover_at(start + egui::vec2(6.0 * step as f32, 0.0));
            h.run();
        }
        assert_ne!(h.state().camera.target, target);
        assert_eq!(h.state().shapes()[0].position, [0.0; 3]);
    }

    #[test]
    fn the_space_menu_switches_view_options_and_asks_for_the_preferences() {
        let mut h = harness();
        h.run();
        h.hover_at(centre(&h));
        h.run();
        tap(&mut h, egui::Key::Space);
        click_item(&mut h, 5);
        assert!(h.state().show_patches);
        h.get_by_label("Preferences…").click();
        h.run();
        assert!(h.state().wants_preferences);
        assert_eq!(menu(&h), None);
    }
}
