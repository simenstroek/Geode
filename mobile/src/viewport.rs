//! The mesh viewport: a `.sdf` meshed in chunks (GPU samples, CPU surface nets) and drawn as triangles, so orbiting costs
//! only the triangles and an idle view nothing.
//!
//! Input: a tap (pen, finger or mouse) selects; the pen (or the left mouse button) drags shapes, and orbits where it
//! misses; fingers (or the right mouse button) drag to orbit; pinch or the wheel zooms; a two-finger tap undoes, a three-finger tap redoes. The selected shape
//! has a gizmo: dragging one of its three arrow tips (pen, finger or mouse) moves the shape along that axis, dragging its
//! centre moves it in the view plane. An edit
//! remeshes only the chunks the moved shape reaches.

use crate::chunks::{self, ChunkMesh, Lattice, Model};
use crate::edit::{Doc, NodeRef};
use crate::gpu_sampler::Sampler;
use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use wgpu::util::DeviceExt;

pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The examples bundled into the app.
pub const EXAMPLES: [(&str, &str); 6] = [
    ("ToyRobot", include_str!("../../examples/SDFs/ToyRobot.sdf")),
    ("Snowman", include_str!("../../examples/SDFs/Snowman.sdf")),
    ("Mushroom", include_str!("../../examples/SDFs/Mushroom.sdf")),
    ("Lamp", include_str!("../../examples/SDFs/Lamp.sdf")),
    ("Gear", include_str!("../../examples/SDFs/Gear.sdf")),
    ("Rook", include_str!("../../examples/SDFs/Rook.sdf")),
];

/// What started the current press.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Pen,
    Finger,
    Mouse,
}

/// A shape being dragged: the depth of the plane it moves in (or the gizmo axis it moves along), and the move not yet
/// applied.
struct Drag {
    depth: f32,
    axis: Option<usize>,
    pending: [f64; 3],
}

/// The gizmo's arrows: x, y and z in file space (Y up), their colours, and their length on screen in points.
const AXES: [egui::Color32; 3] = [egui::Color32::from_rgb(235, 85, 80), egui::Color32::from_rgb(120, 205, 90), egui::Color32::from_rgb(80, 145, 245)];
const ARROW: f32 = 90.0;
/// How near a press must be to an arrow tip to take it (points; a fingertip is about 40).
const GRAB: f32 = 32.0;
/// `grab`'s answer for the gizmo's centre.
const CENTRE: usize = 3;

/// Taps with two or three fingers: every finger down and up again within `TAP_S`, none moving more than `TAP_SLOP` points.
#[derive(Default)]
pub struct Taps {
    down: HashMap<u64, egui::Pos2>,
    start: f64,
    most: usize,
    spoiled: bool,
}

const TAP_S: f64 = 0.35;
const TAP_SLOP: f32 = 20.0;

impl Taps {
    /// One finger's touch event; returns the number of fingers when the last of them lifts and it was a tap.
    pub fn touch(&mut self, id: u64, phase: egui::TouchPhase, pos: egui::Pos2, time: f64) -> Option<usize> {
        match phase {
            egui::TouchPhase::Start => {
                if self.down.is_empty() {
                    (self.start, self.most, self.spoiled) = (time, 0, false);
                }
                self.down.insert(id, pos);
                self.most = self.most.max(self.down.len());
                None
            }
            egui::TouchPhase::Move => {
                if self.down.get(&id).is_some_and(|p| p.distance(pos) > TAP_SLOP) {
                    self.spoiled = true;
                }
                None
            }
            egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                self.down.remove(&id)?;
                self.spoiled |= phase == egui::TouchPhase::Cancel;
                let tap = self.down.is_empty() && !self.spoiled && time - self.start <= TAP_S && self.most >= 2;
                tap.then_some(self.most)
            }
        }
    }
}

pub struct Viewport {
    pub doc: Doc,
    model: Model,
    sampler: Sampler,
    lattice: Lattice,
    meshes: HashMap<[usize; 3], ChunkMesh>,
    /// While dragging: half-resolution meshes of the chunks the drag has changed (drawn instead of their fine meshes),
    /// and those chunks.
    coarse: HashMap<[usize; 3], ChunkMesh>,
    drag_dirty: HashSet<[usize; 3]>,
    pub resolution: usize,
    yaw: f32,
    pitch: f32,
    distance: f32,
    target: [f32; 3],
    /// The selected node and the field (index into `model.fields`) it is drawn by.
    pub selected: Option<(usize, NodeRef)>,
    /// The layer new shapes go to when nothing is selected (the selection's layer follows).
    pub active_layer: usize,
    /// Where the gizmo sits: the middle of the selected node's visible surface.
    anchor: Option<[f64; 3]>,
    taps: Taps,
    /// A short note drawn over the view (what a tap did) and until when.
    flash: Option<(&'static str, f64)>,
    /// The name of the node under the hovering pen.
    pub hover: Option<String>,
    tool: Tool,
    drag: Option<Drag>,
    /// The current gesture has had two fingers down: it zooms, and does not orbit or edit, until every finger is up.
    pinching: bool,
    pub triangles: usize,
    pub chunks: usize,
    /// Whole-model meshing: sampling, nets, upload in ms.
    pub timing: [f64; 3],
    /// The last edit: chunks remeshed and ms (half resolution while dragging).
    pub last_edit: Option<(usize, f64)>,
    /// The last full-resolution pass after a drag: chunks and ms.
    pub last_refine: Option<(usize, f64)>,
    /// Where an edit's time goes, summed since the last reset (ms): model and scene, dirty chunk list, emptiness test,
    /// GPU samples, surface nets, tint and upload.
    pub profile: [f64; 6],
    /// A panel slider is held: edits mesh at half resolution until it is let go (as a drag does).
    pub holding: bool,
    /// The viewport's rectangle last frame (for the Bench button, which is outside it).
    pub rect: egui::Rect,
}

pub const PROFILE_STAGES: [&str; 6] = ["model", "dirty", "empty test", "samples", "nets", "tint+upload"];

/// What the paint callback draws: one vertex and index buffer per chunk.
struct Gpu {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    /// Keyed by chunk and whether it is a coarse (half-resolution) chunk.
    meshes: HashMap<([usize; 3], bool), (wgpu::Buffer, wgpu::Buffer, u32)>,
}

impl Viewport {
    pub fn new(rs: &egui_wgpu::RenderState, doc: Doc, resolution: usize) -> Result<Viewport, String> {
        let model = Model::of(&doc.file);
        let (lo, hi) = model.bounds().ok_or("nothing visible")?;
        // A shader or limit a mobile GPU rejects is shown as text instead of wgpu's panic.
        let scope = rs.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let sampler = Sampler::with_device(rs.device.clone(), rs.queue.clone(), &model);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) as f32;
        let target = [0, 1, 2].map(|a| ((lo[a] + hi[a]) / 2.0) as f32);
        let mut v = Viewport {
            doc, model, sampler, lattice: Lattice::around(lo, hi, resolution), meshes: HashMap::new(), resolution,
            coarse: HashMap::new(), drag_dirty: HashSet::new(), last_refine: None, profile: [0.0; 6], rect: egui::Rect::NOTHING, holding: false,
            yaw: 0.6, pitch: 0.3, distance: size * 2.0, target, selected: None, active_layer: 0, anchor: None, taps: Taps::default(), flash: None, hover: None, tool: Tool::Mouse, drag: None, pinching: false,
            triangles: 0, chunks: 0, timing: [0.0; 3], last_edit: None,
        };
        if rs.renderer.read().callback_resources.get::<Gpu>().is_none() {
            let gpu = Gpu::new(rs);
            rs.renderer.write().callback_resources.insert(gpu);
        }
        v.remesh(rs);
        if let Some(e) = pollster::block_on(scope.pop()) {
            rs.renderer.write().callback_resources.remove::<Gpu>();
            return Err(format!("GPU error: {e}"));
        }
        Ok(v)
    }

    /// False after the renderer was made again (Android recreates it when the app comes back): open the file again.
    pub fn alive(rs: &egui_wgpu::RenderState) -> bool {
        rs.renderer.read().callback_resources.get::<Gpu>().is_some()
    }

    /// Meshes every chunk again (on open and after a resolution change). The lattice covers the model's bounds with
    /// half its size to spare on each side, so a shape can be moved a little way out and still be meshed.
    pub fn remesh(&mut self, rs: &egui_wgpu::RenderState) {
        let Some((lo, hi)) = self.model.bounds() else {
            // Everything hidden: nothing to draw.
            let all: Vec<[usize; 3]> = self.meshes.keys().copied().collect();
            self.drop_gpu(rs, &all, false);
            self.meshes.clear();
            self.count();
            return;
        };
        let spare = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * 0.5;
        self.lattice = Lattice::around(lo.map(|x| x - spare), hi.map(|x| x + spare), self.resolution * 2);
        let cell = (3f64.sqrt() * self.lattice.step) as f32;
        let t = std::time::Instant::now();
        let all = self.lattice.chunk_list();
        let centres = self.sampler.centres(&self.lattice, &all, 0.0);
        let far = self.lattice.empty_beyond() as f32;
        let live: Vec<[usize; 3]> = all.iter().zip(&centres).filter(|(_, d)| d.abs() <= far).map(|(c, _)| *c).collect();
        let samples = self.sampler.sample(&self.lattice, &live, cell);
        self.timing[0] = ms(t);
        let t = std::time::Instant::now();
        let lattice = self.lattice;
        self.meshes = live.par_iter().zip(&samples).map(|(c, s)| (*c, chunks::chunk_mesh(s, &lattice, *c))).filter(|(_, m)| !m.triangles.is_empty()).collect();
        self.timing[1] = ms(t);
        let t = std::time::Instant::now();
        if let Some(gpu) = rs.renderer.write().callback_resources.get_mut::<Gpu>() {
            gpu.meshes.clear();
        }
        self.coarse.clear();
        self.drag_dirty.clear();
        let keys: Vec<[usize; 3]> = self.meshes.keys().copied().collect();
        self.upload(rs, &keys);
        self.timing[2] = ms(t);
        self.count();
    }

    fn count(&mut self) {
        self.triangles = self.meshes.values().map(|m| m.triangles.len()).sum();
        self.chunks = self.meshes.len();
    }

    /// Meshes these chunks again from the current model, on the fine lattice (`coarse` false) or the half-resolution one.
    fn remesh_chunks(&mut self, rs: &egui_wgpu::RenderState, list: &[[usize; 3]], coarse: bool) {
        let lattice = if coarse { self.lattice.coarse() } else { self.lattice };
        let cell = (3f64.sqrt() * lattice.step) as f32;
        let t = std::time::Instant::now();
        let samples = self.sampler.sample(&lattice, list, cell);
        self.profile[3] += ms(t);
        let t = std::time::Instant::now();
        let meshes: Vec<([usize; 3], ChunkMesh)> = list.par_iter().zip(&samples).map(|(c, s)| (*c, chunks::chunk_mesh(s, &lattice, *c))).collect();
        self.profile[4] += ms(t);
        let t = std::time::Instant::now();
        self.drop_gpu(rs, list, coarse);
        let store = if coarse { &mut self.coarse } else { &mut self.meshes };
        for (c, m) in meshes {
            if m.triangles.is_empty() {
                store.remove(&c);
            } else {
                store.insert(c, m);
            }
        }
        self.upload_level(rs, list, coarse);
        self.count();
        self.profile[5] += ms(t);
    }

    /// Stops drawing these chunks (their CPU meshes stay).
    fn drop_gpu(&self, rs: &egui_wgpu::RenderState, list: &[[usize; 3]], coarse: bool) {
        if let Some(gpu) = rs.renderer.write().callback_resources.get_mut::<Gpu>() {
            for c in list {
                gpu.meshes.remove(&(*c, coarse));
            }
        }
    }

    fn upload(&self, rs: &egui_wgpu::RenderState, keys: &[[usize; 3]]) {
        self.upload_level(rs, keys, false);
    }

    /// Sends these chunks' meshes to the GPU, the selected node's surface tinted.
    fn upload_level(&self, rs: &egui_wgpu::RenderState, keys: &[[usize; 3]], coarse: bool) {
        let (lattice, store) = if coarse { (self.lattice.coarse(), &self.coarse) } else { (self.lattice, &self.meshes) };
        let near = 0.75 * lattice.step;
        let reach = lattice.empty_beyond();
        let selected = self.selected.as_ref();
        let built: Vec<([usize; 3], Vec<[f32; 7]>, &ChunkMesh)> = keys.par_iter().filter_map(|c| {
            let m = store.get(c)?;
            // Only chunks the selected node can reach need the per-vertex test.
            let tinted = selected.filter(|(f, r)| self.model.node_distance(*f, &r.path, lattice.center(*c)).is_some_and(|d| d.abs() <= reach));
            let vertices = m.positions.iter().zip(&m.normals).map(|(p, n)| {
                let tint = tinted.and_then(|(f, r)| self.model.node_distance(*f, &r.path, p.map(f64::from))).map_or(0.0, |d| if d.abs() < near { 1.0 } else { 0.0 });
                [p[0], p[1], p[2], n[0], n[1], n[2], tint]
            }).collect();
            Some((*c, vertices, m))
        }).collect();
        let mut renderer = rs.renderer.write();
        let Some(gpu) = renderer.callback_resources.get_mut::<Gpu>() else { return };
        for (c, vertices, m) in built {
            gpu.meshes.insert((c, coarse), upload(&rs.device, &vertices, &m.triangles));
        }
    }


    /// Selects a node (or nothing) and redraws the tint.
    fn select(&mut self, rs: &egui_wgpu::RenderState, pick: Option<(usize, Vec<usize>)>) {
        let next = pick.map(|(f, path)| (f, NodeRef { layer: self.model.layer_of[f], path }));
        if next == self.selected {
            return;
        }
        if let Some((_, r)) = &next {
            self.active_layer = r.layer;
        }
        self.selected = next;
        self.anchor = self.surface_middle();
        let keys: Vec<[usize; 3]> = self.meshes.keys().copied().collect();
        self.upload(rs, &keys);
    }

    /// Selects a node of the file (from the tree), or nothing.
    pub fn select_ref(&mut self, rs: &egui_wgpu::RenderState, r: Option<NodeRef>) {
        let pick = r.and_then(|r| Some((self.model.layer_of.iter().position(|l| *l == r.layer)?, r.path)));
        self.select(rs, pick);
    }

    /// Selects what is under a viewport point (for scripted checks).
    pub fn select_at(&mut self, rs: &egui_wgpu::RenderState, at: egui::Pos2) {
        let pick = self.pick(self.rect, at).map(|(n, _)| n);
        self.select(rs, pick);
    }

    /// A change of structure (add, delete, reorder, regroup, layer): `op` gets the document and the selection and returns
    /// what to select afterwards (None: nothing changed). The model is meshed again whole, and the selection follows.
    pub fn structural(&mut self, rs: &egui_wgpu::RenderState, op: impl FnOnce(&mut Doc, Option<&NodeRef>) -> Option<Option<NodeRef>>) -> bool {
        let sel = self.selected.as_ref().map(|(_, r)| r.clone());
        let Some(next) = op(&mut self.doc, sel.as_ref()) else { return false };
        self.selected = None;
        self.reload(rs);
        if let Some(r) = &next {
            self.active_layer = r.layer;
        }
        self.select_ref(rs, next);
        true
    }

    /// `structural` for an operation on the selected node that returns the node's new place.
    pub fn restructure(&mut self, rs: &egui_wgpu::RenderState, op: impl FnOnce(&mut Doc, &NodeRef) -> Option<NodeRef>) -> bool {
        self.structural(rs, |doc, sel| op(doc, sel?).map(Some))
    }

    /// Adds a shape of `brush` (or an empty group with "group") at the middle of the view, about a sixth of the view's
    /// distance across, next to the selected node (inside it, if it is a group) or at the end of the active layer.
    pub fn add_shape(&mut self, rs: &egui_wgpu::RenderState, kind: &str) -> bool {
        let group = kind == "group";
        let node = if group { crate::edit::new_group() } else { crate::edit::new_shape(kind) };
        let (world, size) = (self.target.map(f64::from), if group { 0.0 } else { f64::from(self.distance) / 6.0 });
        let layer = self.active_layer.min(self.doc.file.layers.len().saturating_sub(1));
        self.structural(rs, |doc, sel| doc.add_near(layer, sel, node, world, size).map(Some))
    }

    /// Copies the selected node, a little to the right in the view.
    pub fn duplicate_selected(&mut self, rs: &egui_wgpu::RenderState) -> bool {
        let right = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0).right;
        let offset = right.map(|x| f64::from(x * self.distance) * 0.06);
        self.restructure(rs, |doc, r| doc.duplicate_node(r, offset))
    }

    pub fn delete_selected(&mut self, rs: &egui_wgpu::RenderState) -> bool {
        self.structural(rs, |doc, sel| doc.delete_node(sel?))
    }

    /// Changes the selected node through `apply_edit`; the gizmo moves to its new surface unless a slider is still held
    /// (then on release, in `finish_drag`).
    pub fn edit_selected(&mut self, rs: &egui_wgpu::RenderState, edit: impl FnOnce(&mut crate::sdf_file::Node) -> bool) -> bool {
        let Some((field, r)) = self.selected.clone() else { return false };
        let changed = self.apply_edit(rs, field, &r, |doc| doc.node_mut(&r).is_some_and(edit));
        if changed && !self.holding {
            self.anchor = self.surface_middle();
        }
        changed
    }

    /// Triangles after a partial remesh and after meshing every chunk again on the same lattice: equal when the partial
    /// remesh missed nothing (scripted checks).
    pub fn partial_and_full(&mut self, rs: &egui_wgpu::RenderState) -> (usize, usize) {
        let partial = self.triangles;
        let all = self.lattice.chunk_list();
        self.remesh_chunks(rs, &all, false);
        (partial, self.triangles)
    }

    /// The middle (bounds centre) of the selected node's surface in the fine meshes: the vertices the tint marks.
    fn surface_middle(&self) -> Option<[f64; 3]> {
        let (f, r) = self.selected.as_ref()?;
        let (near, reach) = (0.75 * self.lattice.step, self.lattice.empty_beyond());
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for (c, m) in &self.meshes {
            if !self.model.node_distance(*f, &r.path, self.lattice.center(*c)).is_some_and(|d| d.abs() <= reach) {
                continue;
            }
            for p in &m.positions {
                let p = p.map(f64::from);
                if self.model.node_distance(*f, &r.path, p).is_some_and(|d| d.abs() < near) {
                    for a in 0..3 {
                        (lo[a], hi[a]) = (lo[a].min(p[a]), hi[a].max(p[a]));
                    }
                }
            }
        }
        (lo[0] <= hi[0]).then(|| [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0))
    }

    /// Where a point is on screen (None behind the eye).
    fn project(&self, rect: egui::Rect, p: [f64; 3]) -> Option<egui::Pos2> {
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, rect.width() / rect.height().max(1.0));
        let v = [0, 1, 2].map(|k| p[k] as f32 - c.eye[k]);
        let dot = |a: [f32; 3]| v[0] * a[0] + v[1] * a[1] + v[2] * a[2];
        let z = dot(c.forward);
        (z > 1e-4).then(|| {
            let x = dot(c.right) / (z * c.tan * c.aspect);
            let y = dot(c.up) / (z * c.tan);
            egui::pos2(rect.center().x + x * rect.width() / 2.0, rect.center().y - y * rect.height() / 2.0)
        })
    }

    /// The gizmo on screen: its centre, and for each axis the tip and the screen points per file unit along it (None where
    /// the axis points at the eye and has no length to grab).
    fn gizmo(&self, rect: egui::Rect) -> Option<(egui::Pos2, [Option<(egui::Pos2, egui::Vec2)>; 3])> {
        let a = self.anchor?;
        let o = self.project(rect, a)?;
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
        let depth: f32 = (0..3).map(|k| (a[k] as f32 - c.eye[k]) * c.forward[k]).sum();
        // The file length that is ARROW points on screen at the anchor's depth.
        let length = (ARROW * 2.0 * depth * c.tan / rect.height().max(1.0)) as f64;
        let axes = [0, 1, 2].map(|axis| {
            let mut tip = a;
            tip[axis] += length;
            let t = self.project(rect, tip)?;
            ((t - o).length() > ARROW * 0.2).then(|| (t, (t - o) / length as f32))
        });
        Some((o, axes))
    }

    /// The gizmo handle nearest a screen point, within reach: an axis tip (0..3) or the centre (`CENTRE`).
    fn grab(&self, rect: egui::Rect, at: egui::Pos2) -> Option<usize> {
        let (o, axes) = self.gizmo(rect)?;
        let tips = (0..3).filter_map(|k| axes[k].map(|(t, _)| (k, t.distance(at))));
        tips.chain([(CENTRE, o.distance(at))]).filter(|(_, d)| *d <= GRAB).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(k, _)| k)
    }

    fn draw_gizmo(&self, painter: &egui::Painter, rect: egui::Rect) {
        let Some((o, axes)) = self.gizmo(rect) else { return };
        let active = self.drag.as_ref().and_then(|d| d.axis);
        for (k, axis) in axes.iter().enumerate() {
            let Some((tip, _)) = axis else { continue };
            let (width, radius) = if active == Some(k) { (5.0, 13.0) } else { (3.0, 10.0) };
            painter.line_segment([o, *tip], egui::Stroke::new(width, AXES[k]));
            painter.circle(*tip, radius, AXES[k], egui::Stroke::new(1.5, egui::Color32::from_gray(20)));
        }
        // The centre moves the shape in the view plane (as a pen drag on the shape does).
        let radius = if self.drag.as_ref().is_some_and(|d| d.axis.is_none()) { 13.0 } else { 10.0 };
        painter.circle(o, radius, egui::Color32::from_gray(235), egui::Stroke::new(1.5, egui::Color32::from_gray(20)));
    }

    pub fn selected_name(&self) -> Option<String> {
        let (_, r) = self.selected.as_ref()?;
        self.doc.node(r).map(|n| if n.name.is_empty() { n.kind.clone() } else { n.name.clone() })
    }

    /// After undo/redo or anything else that changed the file wholesale.
    pub fn reload(&mut self, rs: &egui_wgpu::RenderState) {
        self.model = Model::of(&self.doc.file);
        self.sampler.set_scene(&self.model);
        let keep = self.selected.clone();
        self.selected = None;
        self.anchor = None;
        self.remesh(rs);
        // By its place in the file: the field index can change (a layer hidden or shown before it).
        if let Some((_, r)) = keep {
            if self.doc.node(&r).is_some() {
                self.select_ref(rs, Some(r));
            }
        }
    }

    /// Moves the selected node by `delta` (file units) and remeshes the chunks it reaches before or after.
    fn apply_move(&mut self, rs: &egui_wgpu::RenderState, delta: [f64; 3]) {
        let Some((field, r)) = self.selected.clone() else { return };
        if self.apply_edit(rs, field, &r, |doc| doc.move_node(&r, delta)) {
            self.anchor = self.anchor.map(|a| [0, 1, 2].map(|k| a[k] + delta[k]));
        }
    }

    /// Changes one node (`edit` returns whether it changed anything) and remeshes only the chunks the node reaches before
    /// or after: at half resolution while a drag or a slider is held (`holding`), the fine pass when it is let go.
    /// `field` is the model field the node is drawn by. Returns whether the edit changed the file.
    pub fn apply_edit(&mut self, rs: &egui_wgpu::RenderState, field: usize, r: &NodeRef, edit: impl FnOnce(&mut Doc) -> bool) -> bool {
        let t = std::time::Instant::now();
        let before = Model::of(&self.doc.file);
        let blend_of = |doc: &Doc| doc.node(r).and_then(|n| n.number("blend")).unwrap_or(0.0).abs();
        let blend_before = blend_of(&self.doc);
        if !edit(&mut self.doc) {
            return false;
        }
        self.doc.dirty = true;
        self.model = Model::of(&self.doc.file);
        self.sampler.set_scene(&self.model);
        self.profile[0] += ms(t);
        let t1 = std::time::Instant::now();
        // A chunk changes where the node's own surface, or its blend with its neighbours, reaches into it, before or after.
        // The node's own distance is a distance (no 2x allowance as for the whole field's emptiness test).
        let blend = blend_before.max(blend_of(&self.doc));
        let scale = self.model.fields.get(field).map_or(1.0, |f| f.layer_scale());
        let reach = self.lattice.radius() + (blend + self.lattice.step) * scale;
        let near = |m: &Model, c| m.node_distance(field, &r.path, c).is_some_and(|d| d.abs() <= reach);
        let dirty: Vec<[usize; 3]> = self.lattice.chunk_list().into_iter().filter(|c| {
            let centre = self.lattice.center(*c);
            near(&before, centre) || near(&self.model, centre)
        }).collect();
        self.profile[1] += ms(t1);
        if self.drag.is_some() || self.holding {
            // Held: the area at half resolution, coarse chunk c over fine chunk c (hidden meanwhile); the fine chunks are
            // remeshed when it is let go (`finish_drag`).
            self.drag_dirty.extend(dirty.iter().copied());
            let n = self.remesh_live(rs, &dirty, true);
            self.drop_gpu(rs, &dirty, false);
            self.last_edit = Some((n, ms(t)));
        } else {
            let n = self.remesh_live(rs, &dirty, false);
            self.last_edit = Some((n, ms(t)));
        }
        true
    }

    /// Remeshes the chunks of `list` the whole field may reach; the others lose their mesh without being sampled. Returns
    /// how many were remeshed.
    fn remesh_live(&mut self, rs: &egui_wgpu::RenderState, list: &[[usize; 3]], coarse: bool) -> usize {
        let lattice = if coarse { self.lattice.coarse() } else { self.lattice };
        let t = std::time::Instant::now();
        let centres = self.sampler.centres(&lattice, list, 0.0);
        self.profile[2] += ms(t);
        let far = lattice.empty_beyond() as f32;
        let (live, empty): (Vec<_>, Vec<_>) = list.iter().zip(&centres).partition(|(_, d)| d.abs() <= far);
        let live: Vec<[usize; 3]> = live.into_iter().map(|(c, _)| *c).collect();
        let empty: Vec<[usize; 3]> = empty.into_iter().map(|(c, _)| *c).collect();
        for c in &empty {
            if coarse { self.coarse.remove(c) } else { self.meshes.remove(c) };
        }
        self.drop_gpu(rs, &empty, coarse);
        self.remesh_chunks(rs, &live, coarse);
        live.len()
    }

    /// The pen lifted: every fine chunk the drag changed is remeshed, the others under the coarse meshes drawn again,
    /// and the coarse meshes dropped.
    fn finish_drag(&mut self, rs: &egui_wgpu::RenderState) {
        if self.drag_dirty.is_empty() {
            return;
        }
        let t = std::time::Instant::now();
        let mut dirty: Vec<[usize; 3]> = self.drag_dirty.drain().collect();
        dirty.sort();
        let n = self.remesh_live(rs, &dirty, false);
        self.drop_gpu(rs, &dirty, true);
        self.coarse.clear();
        self.last_refine = Some((n, ms(t)));
        if self.selected.is_some() {
            self.anchor = self.surface_middle();
        }
    }

    /// The ray from the eye through a point of the viewport.
    fn ray(&self, rect: egui::Rect, at: egui::Pos2) -> ([f64; 3], [f64; 3]) {
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, rect.width() / rect.height().max(1.0));
        let x = (at.x - rect.center().x) / (rect.width() / 2.0);
        let y = -(at.y - rect.center().y) / (rect.height() / 2.0);
        let d = [0, 1, 2].map(|k| c.forward[k] + c.right[k] * x * c.tan * c.aspect + c.up[k] * y * c.tan);
        (c.eye.map(f64::from), normalize(d).map(f64::from))
    }

    /// The surface point under a viewport point, by sphere tracing the CPU field.
    fn hit(&self, rect: egui::Rect, at: egui::Pos2) -> Option<[f64; 3]> {
        let (eye, dir) = self.ray(rect, at);
        let (mut t, far, eps) = (0.0, self.distance as f64 * 10.0, self.lattice.step * 0.2);
        for _ in 0..256 {
            let p = [0, 1, 2].map(|k| eye[k] + dir[k] * t);
            let d = self.model.distance(p);
            if d < eps {
                return Some(p);
            }
            t += d.max(eps * 0.5);
            if t > far {
                break;
            }
        }
        None
    }

    fn pick(&self, rect: egui::Rect, at: egui::Pos2) -> Option<((usize, Vec<usize>), [f64; 3])> {
        let p = self.hit(rect, at)?;
        Some((self.model.owner(p)?, p))
    }

    /// For checking without a person (GEODE_MOBILE_DEMO on desktop): pick the shape at the middle of the view and move it
    /// right by a tenth of the view's width.
    /// With `dragging`, as a pen drag: at half resolution, the fine pass left for `finish_drag`.
    pub fn demo_move(&mut self, rs: &egui_wgpu::RenderState, rect: egui::Rect, dragging: bool) -> Option<String> {
        let (node, _) = self.pick(rect, rect.center())?;
        self.select(rs, Some(node));
        self.doc.checkpoint();
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
        let step = self.distance * c.tan * 0.2;
        if dragging {
            self.drag = Some(Drag { depth: self.distance, axis: None, pending: [0.0; 3] });
        }
        self.apply_move(rs, c.right.map(|x| (x * step) as f64));
        self.selected_name()
    }

    /// Ten half-resolution moves of the shape in the middle of the view (as a pen drag would make them), then the pen-lift
    /// pass, then undone. Returns the average ms of a move and the per-stage profile of the moves.
    pub fn bench_drag(&mut self, rs: &egui_wgpu::RenderState, rect: egui::Rect) -> Option<String> {
        let (node, _) = self.pick(rect, rect.center())?;
        self.select(rs, Some(node));
        self.doc.checkpoint();
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
        let step = (self.distance * c.tan * 0.02) as f64;
        self.drag = Some(Drag { depth: self.distance, axis: None, pending: [0.0; 3] });
        self.profile = [0.0; 6];
        let t = std::time::Instant::now();
        let mut chunks = 0;
        for i in 0..10 {
            let sign = if i % 2 == 0 { 1.0 } else { -0.5 };
            self.apply_move(rs, c.right.map(|x| x as f64 * step * sign));
            chunks += self.last_edit.map_or(0, |e| e.0);
        }
        let total = ms(t) / 10.0;
        let stages: Vec<String> = PROFILE_STAGES.iter().zip(self.profile).map(|(n, v)| format!("{n} {:.1}", v / 10.0)).collect();
        self.drag = None;
        self.finish_drag(rs);
        if self.doc.undo() {
            self.reload(rs);
        }
        Some(format!("bench: a move {total:.1} ms, {:.1} chunks ({}); pen lift {:?}", chunks as f64 / 10.0, stages.join(", "), self.last_refine))
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, rs: &egui_wgpu::RenderState) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        self.rect = rect;
        // GEODE_MOBILE_DEMO=drag: leave the half-resolution state on screen (no pen lift).
        let demo = std::env::var("GEODE_MOBILE_DEMO").ok();
        if demo.as_deref() == Some("drag") && ui.ctx().cumulative_frame_nr() == 2 {
            let name = self.demo_move(rs, rect, true);
            eprintln!("demo drag: moved {name:?}, half resolution: {:?} coarse chunks remeshed in ms", self.last_edit);
        }
        if demo.as_deref() == Some("1") && ui.ctx().cumulative_frame_nr() == 2 {
            let name = self.demo_move(rs, rect, true);
            let coarse = self.last_edit;
            self.drag = None;
            self.finish_drag(rs);
            eprintln!("demo: half resolution {coarse:?}, pen lift {:?}", self.last_refine);
            let partial = self.triangles;
            // Every chunk again on the same lattice (`remesh` would fit a new one to the moved model). Equal counts: the
            // partial remesh missed no chunk the move changed.
            let all = self.lattice.chunk_list();
            self.remesh_chunks(rs, &all, false);
            eprintln!("demo: moved {name:?}, edit {:?}, triangles after partial remesh {partial}, after full remesh {}", self.last_edit, self.triangles);
            // A size change through the same edit path.
            if let Some((field, r)) = self.selected.clone() {
                self.doc.checkpoint();
                let changed = self.apply_edit(rs, field, &r, |doc| doc.node_mut(&r).map(|n| n.scale = n.scale.map(|x| x * 1.25)).is_some());
                let partial = self.triangles;
                self.remesh_chunks(rs, &all, false);
                eprintln!("demo: size x1.25 {changed}, edit {:?}, triangles after partial remesh {partial}, after full remesh {}", self.last_edit, self.triangles);
            }
        }
        let (events, multi, zoom, wheel, hover_pos, any_down) = ui.input(|i| {
            (i.raw.events.clone(), i.multi_touch().is_some(), i.zoom_delta(), i.smooth_scroll_delta.y, i.pointer.hover_pos(), i.pointer.any_down())
        });
        // Two touches at once, now or earlier in this gesture: a pinch. egui still reports the first finger as a drag.
        let touches_down = {
            let mut down = std::collections::HashSet::new();
            for e in &events {
                if let egui::Event::Touch { id, phase, .. } = e {
                    match phase {
                        egui::TouchPhase::Start | egui::TouchPhase::Move => {
                            down.insert(id.0);
                        }
                        _ => {}
                    }
                }
            }
            down.len()
        };
        // Still a pinch on the frame its fingers lift, so that lift is not taken as a one-finger tap or drag end.
        let was_pinching = self.pinching;
        if multi || touches_down > 1 {
            self.pinching = true;
            self.drag = None;
        } else if !any_down {
            self.pinching = false;
        }
        let multi = self.pinching || was_pinching;
        // Two- and three-finger taps: undo and redo.
        let now = ui.input(|i| i.time);
        let mut tapped = None;
        for e in &events {
            if let egui::Event::Touch { id, phase, pos, .. } = e
                && touch_tool(id.0) == Tool::Finger
            {
                tapped = tapped.or(self.taps.touch(id.0, *phase, *pos, now));
            }
        }
        match tapped {
            Some(2) => {
                let undone = self.doc.undo();
                if undone {
                    self.reload(rs);
                }
                self.flash = Some((if undone { "Undo" } else { "Nothing to undo" }, now + 0.8));
            }
            Some(3) => {
                let redone = self.doc.redo();
                if redone {
                    self.reload(rs);
                }
                self.flash = Some((if redone { "Redo" } else { "Nothing to redo" }, now + 0.8));
            }
            _ => {}
        }
        for e in &events {
            if let egui::Event::Touch { id, phase: egui::TouchPhase::Start, .. } = e {
                self.tool = touch_tool(id.0);
            }
            if let egui::Event::PointerButton { pressed: true, .. } = e
                && !events.iter().any(|e| matches!(e, egui::Event::Touch { .. }))
            {
                self.tool = Tool::Mouse;
            }
        }
        let editing_press = match self.tool {
            Tool::Pen => true,
            Tool::Finger => false,
            Tool::Mouse => ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released()),
        };

        // Press on a gizmo handle (any tool): an arrow tip moves along its axis, the centre in the view plane.
        let origin = ui.input(|i| i.pointer.press_origin());
        let grabbed = origin.and_then(|o| self.grab(rect, o));
        if response.drag_started() && !multi && let Some(handle) = grabbed {
            self.doc.checkpoint();
            let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
            let depth = self.anchor.map_or(self.distance, |a| (0..3).map(|k| (a[k] as f32 - c.eye[k]) * c.forward[k]).sum());
            self.drag = Some(Drag { depth, axis: (handle != CENTRE).then_some(handle), pending: [0.0; 3] });
        }
        // Press: pick. A pen press on a shape selects it and starts moving it; elsewhere it orbits.
        if response.drag_started() && editing_press && !multi && grabbed.is_none() {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
            match self.pick(rect, origin) {
                Some((node, p)) => {
                    self.select(rs, Some(node));
                    self.doc.checkpoint();
                    let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
                    let depth = (0..3).map(|k| (p[k] as f32 - c.eye[k]) * c.forward[k]).sum();
                    self.drag = Some(Drag { depth, axis: None, pending: [0.0; 3] });
                }
                None => self.drag = None,
            }
        }
        // A tap selects with any tool (fingers too; only a finger drag orbits). Not the taps of a two-finger gesture.
        if response.clicked() && !multi && grabbed.is_none() {
            let at = response.interact_pointer_pos().unwrap_or(rect.center());
            let pick = self.pick(rect, at).map(|(n, _)| n);
            self.select(rs, pick);
        }
        let d = response.drag_delta();
        let gizmo = self.gizmo(rect);
        match &mut self.drag {
            Some(Drag { axis: Some(axis), pending, .. }) if response.dragged() && !multi => {
                // The pen's movement along the arrow on screen, in file units along the axis.
                if let Some((_, axes)) = gizmo
                    && let Some((_, per)) = axes[*axis]
                {
                    pending[*axis] += (d.dot(per) / per.length_sq().max(1e-9)) as f64;
                }
            }
            Some(drag) if response.dragged() && !multi => {
                let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
                let s = 2.0 * drag.depth * c.tan / rect.height().max(1.0);
                for k in 0..3 {
                    drag.pending[k] += ((c.right[k] * d.x - c.up[k] * d.y) * s) as f64;
                }
            }
            _ if response.dragged() && !multi => {
                self.yaw -= d.x * 0.01;
                self.pitch = (self.pitch + d.y * 0.01).clamp(-1.5, 1.5);
            }
            _ => {}
        }
        // At most one remesh a frame: what the drag moved since the last.
        if let Some(drag) = &mut self.drag {
            let pending = std::mem::take(&mut drag.pending);
            if pending.iter().any(|x| *x != 0.0) {
                self.apply_move(rs, pending);
            }
        }
        if response.drag_stopped() {
            self.drag = None;
        }
        // The drag ended (pen lifted, or a pinch took over): back to full resolution.
        if self.drag.is_none() && !self.holding {
            self.finish_drag(rs);
        }
        if response.hovered() {
            self.distance /= zoom * (wheel * 0.002).exp();
        }
        // The pen (or mouse) hovering: name what is under it.
        self.hover = match hover_pos {
            Some(p) if !any_down && self.tool != Tool::Finger && rect.contains(p) => self.pick(rect, p).and_then(|((f, path), _)| {
                self.doc.node(&NodeRef { layer: self.model.layer_of[f], path }).map(|n| n.name.clone())
            }),
            _ => None,
        };
        let uniform = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, rect.width() / rect.height().max(1.0)).uniform(rs.target_format.is_srgb());
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, Draw { uniform }));
        let painter = ui.painter_at(rect);
        self.draw_gizmo(&painter, rect);
        if let Some((text, until)) = self.flash {
            if now < until {
                let at = rect.center_top() + egui::vec2(0.0, 40.0);
                let galley = painter.layout_no_wrap(text.into(), egui::FontId::proportional(22.0), egui::Color32::WHITE);
                let r = egui::Rect::from_center_size(at, galley.size() + egui::vec2(28.0, 14.0));
                painter.rect_filled(r, 8.0, egui::Color32::from_black_alpha(190));
                painter.galley(r.center() - galley.size() / 2.0, galley, egui::Color32::WHITE);
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(until - now));
            } else {
                self.flash = None;
            }
        }
    }
}

#[cfg(target_os = "android")]
fn touch_tool(id: u64) -> Tool {
    use winit::platform::android::pen::{Tool as T, tool_of};
    match tool_of(id) {
        T::Stylus | T::Eraser => Tool::Pen,
        T::Mouse => Tool::Mouse,
        _ => Tool::Finger,
    }
}

#[cfg(not(target_os = "android"))]
fn touch_tool(_: u64) -> Tool {
    Tool::Finger
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TouchPhase::{End, Move, Start};

    fn run(taps: &mut Taps, events: &[(u64, egui::TouchPhase, f32, f64)]) -> Vec<usize> {
        events.iter().filter_map(|&(id, phase, x, t)| taps.touch(id, phase, egui::pos2(x, 100.0), t)).collect()
    }

    /// Two or three fingers down and up quickly is a tap of that many; one finger, a slow press, a moved finger or a
    /// pinch is not; a tap after a spoiled gesture still counts.
    #[test]
    fn taps_count_fingers() {
        let mut taps = Taps::default();
        assert_eq!(run(&mut taps, &[(1, Start, 0.0, 0.0), (2, Start, 50.0, 0.02), (1, End, 0.0, 0.1), (2, End, 50.0, 0.12)]), [2]);
        assert_eq!(run(&mut taps, &[(3, Start, 0.0, 1.0), (4, Start, 50.0, 1.0), (5, Start, 90.0, 1.03), (3, End, 0.0, 1.1), (4, End, 0.0, 1.1), (5, End, 0.0, 1.15)]), [3]);
        assert!(run(&mut taps, &[(6, Start, 0.0, 2.0), (6, End, 0.0, 2.1)]).is_empty(), "one finger");
        assert!(run(&mut taps, &[(7, Start, 0.0, 3.0), (8, Start, 50.0, 3.0), (7, End, 0.0, 3.6), (8, End, 50.0, 3.6)]).is_empty(), "too slow");
        assert!(run(&mut taps, &[(9, Start, 0.0, 4.0), (10, Start, 50.0, 4.0), (10, Move, 120.0, 4.1), (9, End, 0.0, 4.2), (10, End, 120.0, 4.2)]).is_empty(), "pinch");
        assert_eq!(run(&mut taps, &[(11, Start, 0.0, 5.0), (12, Start, 50.0, 5.0), (11, End, 0.0, 5.1), (12, End, 50.0, 5.1)]), [2]);
    }
}

struct Draw {
    uniform: [f32; 24],
}

impl egui_wgpu::CallbackTrait for Draw {
    fn prepare(&self, _: &wgpu::Device, queue: &wgpu::Queue, _: &egui_wgpu::ScreenDescriptor, _: &mut wgpu::CommandEncoder, res: &mut egui_wgpu::CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if let Some(gpu) = res.get::<Gpu>() {
            queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&self.uniform));
        }
        Vec::new()
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, res: &egui_wgpu::CallbackResources) {
        if let Some(gpu) = res.get::<Gpu>() {
            gpu.draw(pass);
        }
    }
}

/// Frame time of drawing these meshes into a 1000x1000 picture, as `bench_composer_view` times the ray marcher (median of 9
/// after 3, submit to finished).
pub fn draw_ms(device: &wgpu::Device, queue: &wgpu::Queue, meshes: &[ChunkMesh], target: [f32; 3], distance: f32) -> f32 {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut gpu = Gpu::with(device, format);
    for (i, m) in meshes.iter().enumerate().filter(|(_, m)| !m.triangles.is_empty()) {
        let vertices: Vec<[f32; 7]> = m.positions.iter().zip(&m.normals).map(|(p, n)| [p[0], p[1], p[2], n[0], n[1], n[2], 0.0]).collect();
        gpu.meshes.insert(([i, 0, 0], false), upload(device, &vertices, &m.triangles));
    }
    let texture = |format, usage| device.create_texture(&wgpu::TextureDescriptor {
        label: None, size: wgpu::Extent3d { width: 1000, height: 1000, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1,
        dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[],
    }).create_view(&Default::default());
    let color = texture(format, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let depth = texture(DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT);
    queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&Camera::orbit(0.6, 0.3, distance, target, 1.0).uniform(true)));
    let mut samples = Vec::new();
    for _ in 0..12 {
        let t = std::time::Instant::now();
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &color, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &depth, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }), stencil_ops: None }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            gpu.draw(&mut pass);
        }
        queue.submit([enc.finish()]);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        samples.push(t.elapsed().as_secs_f32() * 1e3);
    }
    samples.drain(..3);
    samples.sort_by(f32::total_cmp);
    samples[samples.len() / 2]
}

/// An orbit camera's frame.
struct Camera {
    eye: [f32; 3],
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    tan: f32,
    aspect: f32,
    distance: f32,
}

impl Camera {
    fn orbit(yaw: f32, pitch: f32, distance: f32, target: [f32; 3], aspect: f32) -> Camera {
        let (cy, sy, cp, sp) = (yaw.cos(), yaw.sin(), pitch.cos(), pitch.sin());
        let back = [sy * cp, sp, cy * cp];
        let eye = [0, 1, 2].map(|a| target[a] + back[a] * distance);
        let forward = back.map(|x| -x);
        let right = normalize(cross(forward, [0.0, 1.0, 0.0]));
        let up = cross(right, forward);
        Camera { eye, forward, right, up, tan: 0.4f32.tan(), aspect, distance }
    }

    /// The viewport shader's uniform.
    fn uniform(&self, srgb: bool) -> [f32; 24] {
        let (e, r, u, f) = (self.eye, self.right, self.up, self.forward);
        [
            e[0], e[1], e[2], 0.0, r[0], r[1], r[2], 0.0, u[0], u[1], u[2], 0.0, f[0], f[1], f[2], 0.0,
            1.0 / (self.tan * self.aspect), 1.0 / self.tan, self.distance * 0.02, self.distance * 10.0,
            0.48, 0.75, 0.45, if srgb { 1.0 } else { 0.0 },
        ]
    }
}

impl Gpu {
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        for (vertices, indices, count) in self.meshes.values() {
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..*count, 0, 0..1);
        }
    }

    fn new(rs: &egui_wgpu::RenderState) -> Gpu {
        Gpu::with(&rs.device, rs.target_format)
    }

    fn with(device: &wgpu::Device, format: wgpu::TextureFormat) -> Gpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("viewport"), source: wgpu::ShaderSource::Wgsl(include_str!("viewport.wgsl").into()) });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 28, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32] })],
            },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(format.into())] }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 96, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }] });
        Gpu { pipeline, uniform, bind, meshes: HashMap::new() }
    }
}

fn upload(device: &wgpu::Device, vertices: &[[f32; 7]], triangles: &[[u32; 3]]) -> (wgpu::Buffer, wgpu::Buffer, u32) {
    let v = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(vertices), usage: wgpu::BufferUsages::VERTEX });
    let i = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(triangles), usage: wgpu::BufferUsages::INDEX });
    (v, i, triangles.len() as u32 * 3)
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-12);
    a.map(|x| x / l)
}

fn ms(t: std::time::Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
