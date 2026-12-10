//! The mesh viewport: a `.sdf` meshed in chunks (GPU samples, CPU surface nets) and drawn as triangles, so orbiting costs
//! only the triangles and an idle view nothing.
//!
//! Input: a tap (pen, finger or mouse) selects; the pen (or the left mouse button) drags shapes, and orbits where it
//! misses; fingers (or the right mouse button) drag to orbit; pinch or the wheel zooms; a two-finger tap undoes, a three-finger tap redoes. The selected shape
//! Two fingers dragged pan; buttons over the view frame everything or the selection and look from the front, right or top.
//!
//! The selected shape has a gizmo (pen, finger or mouse), in one of three modes (header buttons). Move: an arrow tip
//! moves along its world axis, a coloured square in the plane across that axis, the centre in the view plane. Rotate: a ring turns the shape about that world axis. Scale: a square tip sizes
//! the shape along its own axis (a group as a whole), the centre sizes all three. An edit remeshes only the chunks the
//! shape reaches.

use crate::chunks::{self, ChunkMesh, Lattice, Model};
use crate::composer_reference::Reference;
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

/// A fixed view direction.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    Front,
    Right,
    Top,
}

/// What the gizmo does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Move,
    Rotate,
    Scale,
}

/// What a drag holds.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Handle {
    /// The move gizmo's centre, or the shape itself: moves in the view plane.
    Free,
    /// A move arrow.
    Axis(usize),
    /// A move square: in the plane across this axis.
    Plane(usize),
    /// A rotate ring.
    Ring(usize),
    /// A scale tip, or the centre (`CENTRE`): all three axes.
    Size(usize),
    /// A shape just placed on a surface, pressed at this screen point: the drag's length is its radius.
    Place(egui::Pos2),
}

/// A shape being dragged: the handle, the depth of the plane a free move is in, and the change not yet applied (a move; or
/// in `pending[0]` an angle, or a growth as `edit::scaled` takes it).
struct Drag {
    depth: f32,
    handle: Handle,
    pending: [f64; 3],
    /// Scaling: the node's scale when the drag began. Scaling and turning: the growth or angle so far.
    start: [f64; 3],
    total: f64,
    /// Moving with snap on: where the node would be without it.
    free: Option<[f64; 3]>,
}

impl Drag {
    fn new(handle: Handle, depth: f32) -> Drag {
        Drag { depth, handle, pending: [0.0; 3], start: [1.0; 3], total: 0.0, free: None }
    }
}

/// The gizmo as it is now: its place and axes in the world, the file length of an arrow, and where the centre and each
/// axis tip are on screen (with the screen points per file unit along the axis; None where the axis points at the eye).
struct GizmoView {
    at: [f64; 3],
    axes: [[f64; 3]; 3],
    length: f64,
    centre: egui::Pos2,
    tips: [Option<(egui::Pos2, egui::Vec2)>; 3],
}

/// The gizmo's arrows: x, y and z in file space (Y up), their colours, and their length on screen in points.
const AXES: [egui::Color32; 3] = [egui::Color32::from_rgb(235, 85, 80), egui::Color32::from_rgb(120, 205, 90), egui::Color32::from_rgb(80, 145, 245)];
const ARROW: f32 = 90.0;
/// How near a press must be to an arrow tip to take it (points; a fingertip is about 40).
const GRAB: f32 = 32.0;
/// `Handle::Size` of the gizmo's centre.
const CENTRE: usize = 3;
/// An added shape's size, as a part of the model's longest side.
const NEW: f64 = 0.15;
/// How strongly the shape under a hovering pen is tinted (the selection: 1).
const HOVER_TINT: f32 = 0.35;
/// How near a press must be to a control point's dot to take it (points).
const DOT_REACH: f32 = 20.0;
/// A tapped-in shape's size, as a part of the view's distance; a dragged one's smallest, in screen points.
const PLACED: f64 = 1.0 / 20.0;
const PLACED_LEAST: f32 = 16.0;
/// The rotate rings' radius (as a part of an arrow's length, as the desktop's) and how near a press must be to one.
const RING: f64 = 0.85;
const RING_GRAB: f32 = 24.0;
/// Where the move squares sit along their two axes, as parts of an arrow's length (the desktop's, a little larger for a
/// fingertip).
const PLANE: [f64; 2] = [0.3, 0.65];

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Snapping, as the desktop Composer's: a gizmo drag moves and sizes in grid steps, and turns in steps of 15 degrees.
fn on_grid(v: f64, step: f64) -> f64 {
    // Divided by the steps per unit, so that 3 steps of 0.05 is 0.15 and not 0.15000000000000002.
    let per = 1.0 / step;
    (v * per).round() / per
}

fn on_turn_grid(angle: f64) -> f64 {
    let step = std::f64::consts::PI / 12.0;
    (angle / step).round() * step
}

/// Taps with two or three fingers: every finger down and up again within `TAP_S`, none moving more than `TAP_SLOP` points.
#[derive(Default)]
pub struct Taps {
    down: HashMap<u64, egui::Pos2>,
    start: f64,
    most: usize,
    spoiled: bool,
}

/// The steepest the camera looks down or up: not quite straight, where its up direction would be undefined.
const STEEPEST: f32 = 1.57;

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
    /// The other nodes selected with it: of the same layer, none inside another. Edits, delete, duplicate and the move
    /// gizmo apply to all.
    pub extra: Vec<NodeRef>,
    /// A tap adds to the selection or takes out of it (as Ctrl or Shift does).
    pub several: bool,
    /// The layer new shapes go to when nothing is selected (the selection's layer follows).
    pub active_layer: usize,
    /// Where the move gizmo sits: the middle of the selected node's visible surface. Rotate and scale sit at the node's
    /// own origin, which they turn and size it about; except for a group whose origin is away from its shapes
    /// (`off_centre`), which they turn and size about this middle.
    anchor: Option<[f64; 3]>,
    off_centre: bool,
    pub gizmo_mode: Mode,
    /// Move and rotate along the shape's own axes, not the world's. Scale is always along its own.
    /// shortcut: snap still steps the position on the parent's grid, which can leave a tilted axis.
    pub local_axes: bool,
    /// Draws the file's colours; off, everything is plain grey.
    pub show_colors: bool,
    /// The lighting preset or matcap (`shading.rs`).
    pub shading: usize,
    /// Screen-space ambient occlusion and curvature (`effects.rs`), and the occlusion baked into the vertices.
    pub effects: [bool; 3],
    /// Gizmo drags go in steps (`on_grid`, `on_turn_grid`).
    pub snap: bool,
    /// The snap grid size for moving and sizing, in file units (0.05 on desktop).
    pub snap_step: f64,
    /// The add tool: the brush a pen tap places on a surface, or "spline": a pen stroke draws one. While on, there is
    /// no gizmo.
    pub place: Option<&'static str>,
    /// The spline stroke being drawn, in screen points.
    stroke: Vec<egui::Pos2>,
    taps: Taps,
    /// Where the long-pressed shape's menu is open (`panels::shape_menu`); it acts on the selection.
    pub menu: Option<egui::Pos2>,
    /// A short note drawn over the view (what a tap did) and until when.
    flash: Option<(&'static str, f64)>,
    /// The name of the node under the hovering pen.
    pub hover: Option<String>,
    /// That node, drawn lightly tinted.
    hovered: Option<(usize, NodeRef)>,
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
    /// GPU samples, surface nets, GPU vertex colours, tint and upload.
    pub profile: [f64; 7],
    /// A panel slider is held: edits mesh at half resolution until it is let go (as a drag does).
    pub holding: bool,
    job: Option<Job>,
    /// The viewport's rectangle last frame (for the Bench button, which is outside it).
    pub rect: egui::Rect,
}

/// Full-resolution chunks still to be meshed, a slice each frame: all at once is seconds at 384, and Android calls an
/// app that does not answer for 5 s "not responding".
struct Job {
    left: Vec<[usize; 3]>,
    started: std::time::Instant,
    remeshed: usize,
    /// The longest slice, ms: how long input waited.
    longest: f64,
    /// The whole model (open, undo, resolution), or after a pen lift: what to report when done.
    full: bool,
    lift: bool,
    /// The chunks meshed so far.
    done: Vec<[usize; 3]>,
}

/// How long a frame meshes before the app gets to answer input again, and the chunks between looks at the clock.
const SLICE_MS: f64 = 100.0;
const SLICE_CHUNKS: usize = 32;

pub const PROFILE_STAGES: [&str; 7] = ["model", "dirty", "empty test", "samples", "nets", "colour", "tint+upload"];

/// What the paint callback draws: one vertex and index buffer per chunk.
struct Gpu {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    /// Keyed by chunk and whether it is a coarse (half-resolution) chunk.
    meshes: HashMap<([usize; 3], bool), (wgpu::Buffer, wgpu::Buffer, u32)>,
    /// The reference model's two passes: its depth alone, then the nearest surface blended over what is there, so a
    /// see-through one does not show its own insides. Each with the bind group of its layout.
    reference_passes: [(wgpu::RenderPipeline, wgpu::BindGroup); 2],
    reference: Option<(ReferenceKey, (wgpu::Buffer, wgpu::Buffer, u32))>,
    /// Draws the meshes' normals and depths for `effects`.
    normals: (wgpu::RenderPipeline, wgpu::BindGroup),
    effects: crate::effects::Effects,
}

/// What the uploaded reference was made from: the mesh, its placing and its opacity.
type ReferenceKey = (u64, [[f64; 4]; 3], f32);

impl Viewport {
    pub fn new(rs: &egui_wgpu::RenderState, doc: Doc, resolution: usize) -> Result<Viewport, String> {
        let model = Model::of(&doc.file);
        // A file with nothing visible (everything deleted, then saved) still opens.
        let (lo, hi) = model.bounds().unwrap_or(([-1.0; 3], [1.0; 3]));
        // A shader or limit a mobile GPU rejects is shown as text instead of wgpu's panic.
        let scope = rs.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let sampler = Sampler::with_device(rs.device.clone(), rs.queue.clone(), &model);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) as f32;
        let target = [0, 1, 2].map(|a| ((lo[a] + hi[a]) / 2.0) as f32);
        let mut v = Viewport {
            doc, model, sampler, lattice: Lattice::around(lo, hi, resolution), meshes: HashMap::new(), resolution,
            coarse: HashMap::new(), drag_dirty: HashSet::new(), last_refine: None, profile: [0.0; 7], rect: egui::Rect::NOTHING, holding: false, job: None,
            yaw: 0.6, pitch: 0.3, distance: size * 2.0, target, selected: None, extra: Vec::new(), several: false, active_layer: 0, anchor: None, off_centre: false, gizmo_mode: Mode::Move, local_axes: false, show_colors: true, shading: crate::files::saved_shading(), effects: crate::files::saved_effects(), snap: false, snap_step: 0.05, place: None, stroke: Vec::new(), taps: Taps::default(), menu: None, flash: None, hover: None, hovered: None, tool: Tool::Mouse, drag: None, pinching: false,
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

    /// After a save: the picture the library shows, beside the file as the desktop writes it (`name.sdf.png`). Drawn
    /// off screen with the view's camera, so no panel or gizmo is in it.
    pub fn write_thumbnail(&mut self, rs: &egui_wgpu::RenderState) {
        if self.job.is_some() || !std::mem::take(&mut self.doc.written) {
            return;
        }
        let path = crate::browser::thumbnail_path(&self.doc.path);
        if let Err(e) = self.picture(rs).and_then(|p| p.save(&path).map_err(|e| e.to_string())) {
            #[cfg(target_os = "android")]
            log::error!("picture: {e}");
            #[cfg(not(target_os = "android"))]
            eprintln!("picture {}: {e}", path.display());
        }
    }

    fn picture(&self, rs: &egui_wgpu::RenderState) -> Result<image::RgbaImage, String> {
        // 1280 bytes a row: a multiple of the 256 a texture copy asks for.
        const SIZE: [u32; 2] = [320, 240];
        let (device, queue, format) = (&rs.device, &rs.queue, rs.target_format);
        let extent = wgpu::Extent3d { width: SIZE[0], height: SIZE[1], depth_or_array_layers: 1 };
        let texture = |format, usage| device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"), size: extent, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[],
        });
        let color = texture(format, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let depth = texture(DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
        let view = color.create_view(&Default::default());
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(SIZE[0] * SIZE[1] * 4), usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut renderer = rs.renderer.write();
            let gpu = renderer.callback_resources.get_mut::<Gpu>().ok_or("no renderer")?;
            let camera = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, SIZE[0] as f32 / SIZE[1] as f32);
            let mut uniform = camera.uniform(format.is_srgb(), self.shading);
            // Without the selection colour.
            uniform[3] = 1.0;
            uniform[29] = f32::from(u8::from(self.effects[2]));
            queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&uniform));
            gpu.prepare_effects(device, queue, &mut enc, SIZE, self.effects, &uniform);
            // The view's dark grey.
            let grey = if format.is_srgb() { 0.011 } else { 0.106 };
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("picture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: grey, g: grey, b: grey, a: 1.0 }), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &depth, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }), stencil_ops: None }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            }).forget_lifetime();
            gpu.draw(&mut pass);
            gpu.effects.apply(&mut pass);
        }
        enc.copy_texture_to_buffer(
            color.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SIZE[0] * 4), rows_per_image: None } },
            extent,
        );
        queue.submit([enc.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        let mut pixels = slice.get_mapped_range().map_err(|e| e.to_string())?.to_vec();
        let bgr = matches!(format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        for p in pixels.chunks_exact_mut(4) {
            if bgr {
                p.swap(0, 2);
            }
            p[3] = 255;
        }
        image::RgbaImage::from_raw(SIZE[0], SIZE[1], pixels).ok_or_else(|| "bad picture size".into())
    }

    /// The reference model to draw with the view (not in the library picture, and nothing picks it). Uploaded when it
    /// or its placing changes, and after Android made the renderer again.
    pub fn set_reference(&self, rs: &egui_wgpu::RenderState, reference: Option<&Reference>) {
        let key = reference.map(|r| (r.mesh.id, r.model(), r.settings.opacity.clamp(0.05, 1.0)));
        if rs.renderer.read().callback_resources.get::<Gpu>().is_none_or(|g| g.reference.as_ref().map(|r| r.0) == key) {
            return;
        }
        let uploaded = reference.zip(key).map(|(r, key)| {
            let (m, opacity) = (key.1, key.2);
            let vertices: Vec<[f32; 8]> = r.mesh.vertices.iter().map(|v| {
                let p = r.place([v[0], v[1], v[2]]).map(|x| x as f32);
                // The matrix scales all axes alike; the shader normalises.
                let n = [0, 1, 2].map(|k| (0..3).map(|a| m[k][a] as f32 * v[3 + a]).sum());
                vertex(p, n, opacity, 0)
            }).collect();
            (key, upload(&rs.device, &vertices, bytemuck::cast_slice(&r.mesh.indices)))
        });
        if let Some(gpu) = rs.renderer.write().callback_resources.get_mut::<Gpu>() {
            gpu.reference = uploaded;
        }
    }

    /// Where a reference of this size stands just right of the model, on the same floor. From the meshed surface: the
    /// model's own bounds have room to spare.
    pub fn beside(&self, width: f64, height: f64) -> Option<[f64; 3]> {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in self.meshes.values().flat_map(|m| &m.positions) {
            for a in 0..3 {
                (lo[a], hi[a]) = (lo[a].min(p[a]), hi[a].max(p[a]));
            }
        }
        let at = [hi[0] + width as f32 / 2.0 + 0.05 * height as f32, lo[1], (lo[2] + hi[2]) / 2.0];
        (lo[0] <= hi[0]).then(|| at.map(|x| (f64::from(x) * 100.0).round() / 100.0))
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
            self.job = None;
            self.count();
            return;
        };
        let spare = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * 0.5;
        self.lattice = Lattice::around(lo.map(|x| x - spare), hi.map(|x| x + spare), self.resolution * 2);
        let t = std::time::Instant::now();
        let live = chunks::split_live(&self.model, &self.lattice, &self.lattice.chunk_list()).0;
        self.meshes.clear();
        if let Some(gpu) = rs.renderer.write().callback_resources.get_mut::<Gpu>() {
            gpu.meshes.clear();
        }
        self.coarse.clear();
        self.drag_dirty.clear();
        self.count();
        self.timing = [ms(t), 0.0, 0.0];
        self.job = Some(Job { left: live, started: t, remeshed: 0, longest: 0.0, full: true, lift: false, done: Vec::new() });
        self.work(rs);
    }

    /// Chunks are still waiting to be meshed.
    pub fn meshing(&self) -> Option<usize> {
        self.job.as_ref().map(|j| j.left.len())
    }

    /// Meshes the next slice of what is waiting (nothing while a drag or a slider is held: letting go adds to it).
    /// Returns the chunks remeshed.
    pub fn work(&mut self, rs: &egui_wgpu::RenderState) -> usize {
        if self.drag.is_some() || self.holding {
            return 0;
        }
        let Some(mut job) = self.job.take() else { return 0 };
        let t = std::time::Instant::now();
        let mut n = 0;
        while !job.left.is_empty() && ms(t) < SLICE_MS {
            let batch: Vec<[usize; 3]> = job.left.drain(..job.left.len().min(SLICE_CHUNKS)).collect();
            let before = self.profile;
            n += self.remesh_live(rs, &batch, false);
            job.done.extend_from_slice(&batch);
            // The half-resolution stand-ins of a drag go as their chunks arrive.
            self.drop_gpu(rs, &batch, true);
            for c in &batch {
                self.coarse.remove(c);
            }
            if job.full {
                let d = |i: usize| self.profile[i] - before[i];
                let add = [d(2) + d(3), d(4) + d(5), d(6)];
                self.timing = [0, 1, 2].map(|i| self.timing[i] + add[i]);
            }
        }
        job.remeshed += n;
        job.longest = job.longest.max(ms(t));
        if !job.left.is_empty() {
            self.job = Some(job);
            return n;
        }
        if job.full {
            let [a, b, c] = self.timing;
            crate::timed!("full mesh at {}: {} chunks, {} triangles; samples {a:.0} ms, nets+colour {b:.0} ms, upload {c:.0} ms; done after {:.0} ms, longest slice {:.0} ms", self.resolution, self.chunks, self.triangles, ms(job.started), job.longest);
        }
        // A full mesh has every neighbour in it already.
        if !job.full {
            self.recolour_around(rs, &job.done);
        }
        if job.lift {
            self.last_refine = Some((job.remeshed, ms(job.started)));
            crate::timed!("pen lift: {} chunks, done after {:.0} ms, longest slice {:.0} ms", job.remeshed, ms(job.started), job.longest);
        }
        if self.selected.is_some() {
            self.set_anchor();
        }
        n
    }

    /// Everything that is waiting, at once (tests and scripted checks).
    pub fn finish_meshing(&mut self, rs: &egui_wgpu::RenderState) {
        while self.job.is_some() && self.drag.is_none() && !self.holding {
            self.work(rs);
        }
    }

    /// Adds chunks to what is waiting and meshes the first slice now: a small edit is done at once.
    fn queue(&mut self, rs: &egui_wgpu::RenderState, list: Vec<[usize; 3]>, lift: bool) -> usize {
        let job = self.job.get_or_insert_with(|| Job { left: Vec::new(), started: std::time::Instant::now(), remeshed: 0, longest: 0.0, full: false, lift: false, done: Vec::new() });
        job.lift |= lift;
        job.left.extend(list);
        job.left.sort();
        job.left.dedup();
        self.work(rs)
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
        // Half-resolution stand-ins go without occlusion: they are gone when the pen lifts.
        let reach = if coarse { 0.0 } else { self.reach() };
        let (meshes, [nets, colour]) = self.coloured_meshes(&lattice, list, &samples, reach);
        self.profile[4] += nets;
        self.profile[5] += colour;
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
        self.profile[6] += ms(t);
    }

    /// Surface nets of these chunks' samples, then every vertex's colour in one GPU pass. Also the ms of each.
    fn coloured_meshes(&self, lattice: &Lattice, list: &[[usize; 3]], samples: &[Vec<f32>], reach: f32) -> (Vec<([usize; 3], ChunkMesh)>, [f64; 2]) {
        let t = std::time::Instant::now();
        let mut meshes: Vec<([usize; 3], ChunkMesh)> = list.par_iter().zip(samples).map(|(c, s)| (*c, chunks::chunk_mesh(s, lattice, *c))).collect();
        let nets = ms(t);
        let t = std::time::Instant::now();
        self.colour(meshes.iter_mut().map(|(_, m)| m).collect(), reach);
        (meshes, [nets, ms(t)])
    }

    /// Every vertex's colour and occlusion, in one GPU pass.
    fn colour(&self, meshes: Vec<&mut ChunkMesh>, reach: f32) {
        let vertices: Vec<[[f32; 4]; 2]> = meshes.iter().flat_map(|m| m.positions.iter().zip(&m.normals).map(|(p, n)| [[p[0], p[1], p[2], 0.0], [n[0], n[1], n[2], 0.0]])).collect();
        let mut colors = self.sampler.colors(&vertices, reach).into_iter();
        for m in meshes {
            m.colors = colors.by_ref().take(m.positions.len()).collect();
        }
    }

    /// How far occlusion looks: a share of the model's size (the lattice has about `resolution` cells across it). Less
    /// than a chunk at every resolution, so an edit only changes it in the chunks next to the edited ones.
    fn reach(&self) -> f32 {
        (0.08 * self.resolution as f64 * self.lattice.step) as f32
    }

    /// An edit changed these chunks: what is in the way of their neighbours' vertices changed too.
    fn recolour_around(&mut self, rs: &egui_wgpu::RenderState, changed: &[[usize; 3]]) {
        let changed: HashSet<[usize; 3]> = changed.iter().copied().collect();
        let around: HashSet<[usize; 3]> = changed.iter().flat_map(|c| {
            (0..27).filter_map(move |i| {
                let at = [0, 1, 2].map(|a| (c[a] + i / 3usize.pow(a as u32) % 3).checked_sub(1));
                Some([at[0]?, at[1]?, at[2]?])
            })
        }).filter(|c| !changed.contains(c) && self.meshes.contains_key(c)).collect();
        let mut taken: Vec<([usize; 3], ChunkMesh)> = around.iter().filter_map(|c| self.meshes.remove_entry(c)).collect();
        self.colour(taken.iter_mut().map(|(_, m)| m).collect(), self.reach());
        self.meshes.extend(taken);
        self.upload(rs, &around.into_iter().collect::<Vec<_>>());
    }

    /// The visible layers' surface, as meshed on screen (at the chosen resolution), written as OBJ or PLY. Says where.
    // shortcut: on the UI thread; move it to a thread if a big model's export stalls the app.
    pub fn export(&self, dir: &std::path::Path, ply: bool) -> String {
        if self.job.is_some() {
            return "still meshing: export again in a moment".into();
        }
        if self.meshes.is_empty() {
            return "nothing visible to export".into();
        }
        let t = std::time::Instant::now();
        // In a fixed order, so the same model gives the same file.
        let mut keys: Vec<&[usize; 3]> = self.meshes.keys().collect();
        keys.sort();
        let mesh = chunks::merged(keys.into_iter().map(|k| &self.meshes[k]));
        let merge = ms(t);
        let written = chunks::export(dir, &self.doc.name, ply, &mesh);
        crate::timed!("export: merge {merge:.0} ms, total {:.0} ms, {} triangles", ms(t), mesh.triangles.len());
        match written {
            Ok(path) => format!("exported {}", path.display()),
            Err(e) => e,
        }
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

    /// Sends these chunks' meshes to the GPU, the selected node's surface tinted, the hovered one's lightly.
    fn upload_level(&self, rs: &egui_wgpu::RenderState, keys: &[[usize; 3]], coarse: bool) {
        let (lattice, store) = if coarse { (self.lattice.coarse(), &self.coarse) } else { (self.lattice, &self.meshes) };
        let near = 0.75 * lattice.step;
        let reach = lattice.empty_beyond();
        let hovered = self.hovered.as_ref().map(|(f, r)| (*f, r, HOVER_TINT));
        let marked: Vec<(usize, &NodeRef, f32)> = self.marked().into_iter().map(|(f, r)| (f, r, 1.0)).chain(hovered).collect();
        let built: Vec<([usize; 3], Vec<[f32; 8]>, &ChunkMesh)> = keys.par_iter().filter_map(|c| {
            let m = store.get(c)?;
            // Only chunks the selected node can reach need the per-vertex test.
            let tinted: Vec<(usize, &NodeRef, f32)> = marked.iter().copied().filter(|(f, r, _)| self.model.node_distance(*f, &r.path, lattice.center(*c)).is_some_and(|d| d.abs() <= reach)).collect();
            let vertices = m.positions.iter().zip(&m.normals).zip(&m.colors).map(|((p, n), c)| {
                // The selected come first, so theirs wins.
                let on = tinted.iter().find(|(f, r, _)| self.model.node_distance(*f, &r.path, p.map(f64::from)).is_some_and(|d| d.abs() < near));
                let tint = on.map_or(0.0, |t| t.2);
                vertex(*p, *n, tint, *c)
            }).collect();
            Some((*c, vertices, m))
        }).collect();
        let mut renderer = rs.renderer.write();
        let Some(gpu) = renderer.callback_resources.get_mut::<Gpu>() else { return };
        for (c, vertices, m) in built {
            gpu.meshes.insert((c, coarse), upload(&rs.device, &vertices, &m.triangles));
        }
    }


    /// Moves the hover tint: only the chunks the old and new node reach are sent again (nothing is remeshed).
    fn set_hovered(&mut self, rs: &egui_wgpu::RenderState, next: Option<(usize, NodeRef)>) {
        if next == self.hovered {
            return;
        }
        let old = std::mem::replace(&mut self.hovered, next);
        let reach = self.lattice.empty_beyond();
        let keys: Vec<[usize; 3]> = self.meshes.keys().copied().filter(|c| {
            // A fine chunk a drag has hidden stays hidden.
            !self.drag_dirty.contains(c) && old.iter().chain(&self.hovered).any(|(f, r)| self.model.node_distance(*f, &r.path, self.lattice.center(*c)).is_some_and(|d| d.abs() <= reach))
        }).collect();
        self.upload(rs, &keys);
    }

    /// Selects a node (or nothing) and redraws the tint.
    fn select(&mut self, rs: &egui_wgpu::RenderState, pick: Option<(usize, Vec<usize>)>) {
        let next = pick.map(|(f, path)| (f, NodeRef { layer: self.model.layer_of[f], path }));
        if next == self.selected && self.extra.is_empty() {
            return;
        }
        if let Some((_, r)) = &next {
            self.active_layer = r.layer;
        }
        self.selected = next;
        self.extra.clear();
        self.show_selection(rs);
    }

    fn show_selection(&mut self, rs: &egui_wgpu::RenderState) {
        self.set_anchor();
        let keys: Vec<[usize; 3]> = self.meshes.keys().copied().collect();
        self.upload(rs, &keys);
    }

    /// Every selected node with the field it is drawn by.
    fn marked(&self) -> Vec<(usize, &NodeRef)> {
        self.selected.iter().flat_map(|(f, r)| std::iter::once(r).chain(&self.extra).map(move |r| (*f, r))).collect()
    }

    /// Every selected node, the one the inspector shows first.
    pub fn selection(&self) -> Vec<NodeRef> {
        self.marked().into_iter().map(|(_, r)| r.clone()).collect()
    }

    pub fn is_selected(&self, r: &NodeRef) -> bool {
        self.marked().iter().any(|(_, n)| *n == r)
    }

    /// Adds a node to the selection, or takes it out. One layer at a time, and never a node together with one inside it:
    /// those give way to the one added.
    pub fn toggle_selected(&mut self, rs: &egui_wgpu::RenderState, r: NodeRef) {
        let mut all = self.selection();
        match all.iter().position(|n| *n == r) {
            Some(i) => _ = all.remove(i),
            None => {
                all.retain(|n| n.layer == r.layer && !n.path.starts_with(&r.path) && !r.path.starts_with(&n.path));
                all.push(r);
            }
        }
        self.set_selection(rs, all);
    }

    fn set_selection(&mut self, rs: &egui_wgpu::RenderState, mut all: Vec<NodeRef>) {
        let first = (!all.is_empty()).then(|| all.remove(0));
        self.select_ref(rs, first);
        if self.selected.is_some() && !all.is_empty() {
            self.extra = all;
            self.show_selection(rs);
        }
    }

    /// A tap on a shape in the view (None: beside the model).
    fn tapped(&mut self, rs: &egui_wgpu::RenderState, pick: Option<(usize, Vec<usize>)>, adding: bool) {
        match pick {
            Some((f, path)) if adding => self.toggle_selected(rs, NodeRef { layer: self.model.layer_of[f], path }),
            pick => self.select(rs, pick),
        }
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
        self.extra.clear();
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

    /// Adds a shape of `brush` (or an empty group with "group") next to the selected node (inside it, if it is a group)
    /// or at the end of the active layer: sized to the model (smaller when zoomed in), and sitting on the surface in the
    /// middle of the view, else at the view's centre.
    pub fn add_shape(&mut self, rs: &egui_wgpu::RenderState, kind: &str) -> bool {
        let group = kind == "group";
        let close = f64::from(self.distance) / 10.0;
        let size = self.model.bounds().map_or(close, |(lo, hi)| ((0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * NEW).min(close));
        // A spline is made to size: its own scale stays 1, so the points' radii are in file units.
        let spline = kind == "spline";
        let node = match kind {
            "group" => crate::edit::new_group(),
            "spline" => crate::edit::new_spline(size * 1.5),
            _ => crate::edit::new_shape(kind),
        };
        let hit = if self.rect.is_finite() { self.hit(self.rect, self.rect.center()) } else { None };
        let (world, size) = match hit {
            // A group is empty: it has no size, and stays at the view's centre.
            Some(p) if !group => {
                let (p, normal) = self.model.surface_at(p, self.lattice.step * 0.5);
                ([0, 1, 2].map(|k| p[k] + normal[k] * size * 0.4), size)
            }
            _ => (self.target.map(f64::from), if group { 0.0 } else { size }),
        };
        let size = if spline { 0.0 } else { size };
        let layer = self.active_layer.min(self.doc.file.layers.len().saturating_sub(1));
        self.structural(rs, |doc, sel| doc.add_near(layer, sel, node, world, size).map(Some))
    }

    /// The add tool at a screen point: a shape of `brush` on the surface there, standing along its normal, at the end of
    /// that surface's layer, selected. `held`: the pen is dragging, and the drag sets the size. False off the surface.
    fn place_at(&mut self, rs: &egui_wgpu::RenderState, rect: egui::Rect, at: egui::Pos2, brush: &str, held: bool) -> bool {
        let Some(((field, _), p)) = self.pick(rect, at) else { return false };
        let (p, normal) = self.model.surface_at(p, self.lattice.step * 0.5);
        let layer = self.model.layer_of[field];
        let Some(end) = self.doc.file.layers.get(layer).and_then(|l| self.doc.file.assemblies.get(l.assembly)).map(|a| a.shapes.len()) else { return false };
        let r = NodeRef { layer, path: vec![end] };
        let size = f64::from(self.distance) * PLACED;
        self.select(rs, None);
        (self.selected, self.active_layer) = (Some((field, r.clone())), layer);
        if held {
            let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
            let depth = (0..3).map(|k| (p[k] as f32 - c.eye[k]) * c.forward[k]).sum();
            self.drag = Some(Drag::new(Handle::Place(at), depth));
        }
        let node = crate::edit::new_shape(brush);
        self.apply_edit(rs, field, &r, |doc| doc.add_on_surface(layer, node, p, normal, size).is_some());
        self.anchor = if held { Some(p) } else { self.surface_middle() };
        true
    }

    /// A pen stroke becomes a spline lying on the surface the pen passed over; where it passed over nothing, in the view
    /// plane at the depth of the last surface (else of the first to come, else of the view's centre). It goes on the
    /// first surface's layer (else the active one), selected. False for a stroke too short to be one.
    fn draw_spline(&mut self, rs: &egui_wgpu::RenderState, rect: egui::Rect, stroke: &[egui::Pos2]) -> bool {
        if stroke.iter().all(|p| p.distance(stroke[0]) < PLACED_LEAST) {
            return false;
        }
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, rect.width() / rect.height().max(1.0));
        let depth_of = |p: &[f64; 3]| (0..3).map(|k| (p[k] - f64::from(c.eye[k])) * f64::from(c.forward[k])).sum::<f64>();
        let samples = resampled(stroke, 6.0);
        let hits: Vec<Option<[f64; 3]>> = samples.iter().map(|&at| self.hit(rect, at)).collect();
        let first = hits.iter().flatten().next().copied();
        let mut depth = first.as_ref().map_or(f64::from(self.distance), depth_of);
        let world: Vec<[f64; 3]> = samples
            .iter()
            .zip(&hits)
            .map(|(at, hit)| {
                if let Some(p) = hit {
                    depth = depth_of(p);
                    return *p;
                }
                let x = (at.x - rect.center().x) / (rect.width() / 2.0) * c.tan * c.aspect;
                let y = -(at.y - rect.center().y) / (rect.height() / 2.0) * c.tan;
                [0, 1, 2].map(|k| f64::from(c.eye[k]) + f64::from(c.forward[k] + c.right[k] * x + c.up[k] * y) * depth)
            })
            .collect();
        let layer = first.and_then(|p| self.model.owner(p)).map_or(self.active_layer.min(self.doc.file.layers.len().saturating_sub(1)), |(f, _)| self.model.layer_of[f]);
        let radius = f64::from(self.distance) * PLACED / 4.0;
        // Half a radius: a straight piece between two points then never dips far enough to bury the tube.
        let points = simplified(&world, radius * 0.5);
        self.structural(rs, |doc, _| doc.add_spline(layer, &points, radius).map(Some))
    }

    /// Copies the selected nodes where they are; the copies become the selection.
    pub fn duplicate_selected(&mut self, rs: &egui_wgpu::RenderState) -> bool {
        if self.extra.is_empty() {
            return self.restructure(rs, |doc, r| doc.duplicate_node(r));
        }
        let (all, mut copies) = (self.selection(), Vec::new());
        let done = self.structural(rs, |doc, _| {
            copies = doc.duplicate_nodes(&all)?;
            Some(None)
        });
        if done {
            self.set_selection(rs, copies);
        }
        done
    }

    pub fn delete_selected(&mut self, rs: &egui_wgpu::RenderState) -> bool {
        if self.extra.is_empty() {
            return self.structural(rs, |doc, sel| doc.delete_node(sel?));
        }
        let all = self.selection();
        self.structural(rs, |doc, _| doc.delete_nodes(&all).then_some(None))
    }

    /// Changes the selected node through `apply_edit`; the gizmo moves to its new surface unless a slider is still held
    /// (then on release, in `finish_drag`).
    pub fn edit_selected(&mut self, rs: &egui_wgpu::RenderState, edit: impl FnOnce(&mut crate::sdf_file::Node) -> bool) -> bool {
        self.edit_selection(rs, |doc, r| doc.node_mut(r).is_some_and(edit))
    }

    /// `edit_selected` for an edit that may reach the others selected too; it gets the first one's place.
    pub fn edit_selection(&mut self, rs: &egui_wgpu::RenderState, edit: impl FnOnce(&mut Doc, &NodeRef) -> bool) -> bool {
        let Some((field, r)) = self.selected.clone() else { return false };
        let changed = self.apply_edit(rs, field, &r, |doc| edit(doc, &r));
        if changed && !self.holding {
            self.set_anchor();
        }
        changed
    }

    /// Changes every node selected (for a spline's point: its spline, which holds the operation and mirrors), as one
    /// undo step.
    pub fn change_selected(&mut self, rs: &egui_wgpu::RenderState, change: impl Fn(&mut crate::sdf_file::Node)) -> bool {
        let all = self.selection();
        if all.is_empty() {
            return false;
        }
        self.doc.checkpoint();
        self.edit_selection(rs, |doc, _| {
            for mut r in all {
                if doc.is_point(&r) {
                    r.path.pop();
                }
                if let Some(n) = doc.node_mut(&r) {
                    change(n);
                }
            }
            true
        })
    }

    /// Triangles after a partial remesh and after meshing every chunk again on the same lattice: equal when the partial
    /// remesh missed nothing (scripted checks).
    pub fn partial_and_full(&mut self, rs: &egui_wgpu::RenderState) -> (usize, usize) {
        self.finish_meshing(rs);
        let partial = self.triangles;
        let all = self.lattice.chunk_list();
        self.remesh_chunks(rs, &all, false);
        (partial, self.triangles)
    }

    /// No drag left over, only fine chunks kept and drawn, and each exactly what meshing every chunk again gives.
    #[cfg(test)]
    pub fn assert_same_as_full_remesh(&mut self, rs: &egui_wgpu::RenderState) {
        self.finish_meshing(rs);
        assert!(self.drag.is_none(), "the drag never ended");
        assert!(self.drag_dirty.is_empty() && self.coarse.is_empty(), "{} chunks left at half resolution", self.drag_dirty.len());
        let drawn = |rs: &egui_wgpu::RenderState| rs.renderer.read().callback_resources.get::<Gpu>().unwrap().meshes.keys().copied().collect::<HashSet<_>>();
        let before = (self.meshes.clone(), drawn(rs));
        assert_eq!(before.1, self.meshes.keys().map(|c| (*c, false)).collect(), "drawn chunks");
        let all = self.lattice.chunk_list();
        self.remesh_live(rs, &all, false);
        assert_eq!(before.0.len(), self.meshes.len(), "number of chunks");
        for (c, full) in &self.meshes {
            let partial = before.0.get(c).unwrap_or_else(|| panic!("chunk {c:?} missing"));
            assert!(partial.triangles == full.triangles && partial.positions.len() == full.positions.len(), "chunk {c:?}: shape differs");
            let step = self.lattice.step as f32;
            let off = partial.positions.iter().flatten().zip(full.positions.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(off < 1e-3 * step, "chunk {c:?}: a vertex is {} cells off", off / step);
            let colour = partial.colors.iter().zip(&full.colors).flat_map(|(a, b)| a.to_le_bytes().into_iter().zip(b.to_le_bytes()).map(|(a, b)| a.abs_diff(b))).max().unwrap_or(0);
            assert!(colour == 0, "chunk {c:?}: colours differ by {colour}/255");
        }
    }

    /// Everything in view, from the current direction.
    pub fn frame_all(&mut self) {
        if let Some((lo, hi)) = self.model.bounds() {
            self.frame(lo, hi, 2.0);
        }
    }

    /// The selected node's visible surface in view (a node with none, such as a buried shape: looked at, same distance).
    pub fn frame_selected(&mut self) {
        match self.surface_bounds() {
            // Further than for everything: the shape with a little of what is around it.
            Some((lo, hi)) => self.frame(lo, hi, 3.0),
            None => {
                if let Some((at, _)) = self.selected.as_ref().and_then(|(_, r)| self.doc.node_axes(r)) {
                    self.target = at.map(|x| x as f32);
                }
            }
        }
    }

    /// Looks at the middle of a box from `away` times its longest side (a file is first shown from 2).
    fn frame(&mut self, lo: [f64; 3], hi: [f64; 3], away: f64) {
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(self.lattice.step * 10.0);
        self.target = [0, 1, 2].map(|a| ((lo[a] + hi[a]) / 2.0) as f32);
        self.distance = (size * away) as f32;
    }

    pub fn look(&mut self, side: Side) {
        (self.yaw, self.pitch) = match side {
            Side::Front => (0.0, 0.0),
            Side::Right => (std::f32::consts::FRAC_PI_2, 0.0),
            Side::Top => (0.0, STEEPEST),
        };
    }

    /// Puts the gizmo's anchor in the middle of the selected node's surface, and notes whether it is a group whose
    /// origin is outside that surface's bounds (by more than a tenth of their size): an origin among the shapes may
    /// have been put there to turn about, one far off only gets in the way.
    fn set_anchor(&mut self) {
        // A control point's gizmo is on the point itself, not the middle of its spline's surface.
        if let Some((_, r)) = self.selected.as_ref()
            && self.doc.is_point(r)
        {
            (self.anchor, self.off_centre) = (self.doc.origin(r), false);
            return;
        }
        let bounds = self.surface_bounds();
        self.anchor = bounds.map(|(lo, hi)| [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0));
        self.off_centre = bounds.zip(self.selected.as_ref()).is_some_and(|((lo, hi), (_, r))| {
            let spare = 0.1 * (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
            self.doc.node(r).is_some_and(|n| n.kind == "group")
                && self.doc.node_axes(r).is_some_and(|(o, _)| (0..3).any(|a| o[a] < lo[a] - spare || o[a] > hi[a] + spare))
        });
    }

    /// The point rotate and scale work about, when it is not the node's own origin.
    fn pivot(&self) -> Option<[f64; 3]> {
        self.anchor.filter(|_| self.off_centre)
    }

    /// The middle (bounds centre) of the selected node's surface.
    fn surface_middle(&self) -> Option<[f64; 3]> {
        self.surface_bounds().map(|(lo, hi)| [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0))
    }

    /// The bounds of the selected node's surface in the fine meshes: the vertices the tint marks.
    fn surface_bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        let marked = self.marked();
        let (near, reach) = (0.75 * self.lattice.step, self.lattice.empty_beyond());
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for (c, m) in &self.meshes {
            for &(f, r) in &marked {
                if !self.model.node_distance(f, &r.path, self.lattice.center(*c)).is_some_and(|d| d.abs() <= reach) {
                    continue;
                }
                for p in &m.positions {
                    let p = p.map(f64::from);
                    if self.model.node_distance(f, &r.path, p).is_some_and(|d| d.abs() < near) {
                        for a in 0..3 {
                            (lo[a], hi[a]) = (lo[a].min(p[a]), hi[a].max(p[a]));
                        }
                    }
                }
            }
        }
        (lo[0] <= hi[0]).then_some((lo, hi))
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

    fn gizmo(&self, rect: egui::Rect) -> Option<GizmoView> {
        // Several are only moved: rotate and scale have no handles for them.
        if self.place.is_some() || (!self.extra.is_empty() && self.gizmo_mode != Mode::Move) {
            return None;
        }
        let (_, r) = self.selected.as_ref()?;
        let (at, axes) = match self.gizmo_mode {
            Mode::Move => (self.anchor?, self.axes(r)),
            Mode::Rotate => (self.pivot().unwrap_or(self.doc.node_axes(r)?.0), self.axes(r)),
            Mode::Scale => {
                let (origin, axes) = self.doc.node_axes(r)?;
                (self.pivot().unwrap_or(origin), axes)
            }
        };
        let centre = self.project(rect, at)?;
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
        let depth: f32 = (0..3).map(|k| (at[k] as f32 - c.eye[k]) * c.forward[k]).sum();
        // The file length that is ARROW points on screen at that depth.
        let length = (ARROW * 2.0 * depth * c.tan / rect.height().max(1.0)) as f64;
        let tips = [0, 1, 2].map(|axis| {
            let t = self.project(rect, [0, 1, 2].map(|k| at[k] + axes[axis][k] * length))?;
            ((t - centre).length() > ARROW * 0.2).then(|| (t, (t - centre) / length as f32))
        });
        Some(GizmoView { at, axes, length, centre, tips })
    }

    /// The directions move and rotate go along: the world's, or the one selected node's own (a control point has none).
    fn axes(&self, r: &NodeRef) -> [[f64; 3]; 3] {
        let own = (self.local_axes && self.extra.is_empty()).then(|| self.doc.node_axes(r)).flatten();
        own.map_or([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], |(_, a)| a)
    }

    /// The rotate ring about `axis`, on screen.
    fn ring(&self, rect: egui::Rect, g: &GizmoView, axis: usize) -> Vec<egui::Pos2> {
        let (u, v) = (g.axes[(axis + 1) % 3], g.axes[(axis + 2) % 3]);
        (0..=48).filter_map(|i| {
            let (s, c) = (i as f64 / 48.0 * std::f64::consts::TAU).sin_cos();
            self.project(rect, [0, 1, 2].map(|k| g.at[k] + (u[k] * c + v[k] * s) * g.length * RING))
        }).collect()
    }

    /// Whether the plane across gizmo axis `axis` is seen well enough to drag in (not nearly edge on).
    fn faces(&self, g: &GizmoView, axis: usize) -> bool {
        let eye = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0).eye;
        let view = [0, 1, 2].map(|k| g.at[k] - eye[k] as f64);
        dot(view, g.axes[axis]).abs() >= 0.12 * view.iter().map(|v| v * v).sum::<f64>().sqrt()
    }

    /// The move square across `axis` on screen; None when it is seen nearly edge on.
    fn square(&self, rect: egui::Rect, g: &GizmoView, axis: usize) -> Option<[egui::Pos2; 4]> {
        if !self.faces(g, axis) {
            return None;
        }
        let (u, v) = (g.axes[(axis + 1) % 3], g.axes[(axis + 2) % 3]);
        let [near, far] = PLANE.map(|p| p * g.length);
        let mut corners = [egui::Pos2::ZERO; 4];
        for (corner, (a, b)) in corners.iter_mut().zip([(near, near), (far, near), (far, far), (near, far)]) {
            *corner = self.project(rect, [0, 1, 2].map(|k| g.at[k] + u[k] * a + v[k] * b))?;
        }
        Some(corners)
    }

    /// The gizmo handle under a screen point: a move square it is in, else the nearest other handle within reach.
    fn grab(&self, rect: egui::Rect, at: egui::Pos2) -> Option<Handle> {
        let g = self.gizmo(rect)?;
        if self.gizmo_mode == Mode::Move
            && let Some(k) = (0..3).find(|&k| self.square(rect, &g, k).is_some_and(|c| inside_quad(&c, at)))
        {
            return Some(Handle::Plane(k));
        }
        let handles: Vec<(Handle, f32)> = if self.gizmo_mode == Mode::Rotate {
            (0..3).filter(|&k| self.faces(&g, k)).map(|k| (Handle::Ring(k), self.ring(rect, &g, k).windows(2).map(|w| to_segment(at, w[0], w[1])).fold(f32::MAX, f32::min))).collect()
        } else {
            let scale = self.gizmo_mode == Mode::Scale;
            let tips = (0..3).filter_map(|k| g.tips[k].map(|(t, _)| (if scale { Handle::Size(k) } else { Handle::Axis(k) }, t.distance(at))));
            tips.chain([(if scale { Handle::Size(CENTRE) } else { Handle::Free }, g.centre.distance(at))]).collect()
        };
        let reach = if self.gizmo_mode == Mode::Rotate { RING_GRAB } else { GRAB };
        handles.into_iter().filter(|(_, d)| *d <= reach).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(h, _)| h)
    }

    fn draw_gizmo(&self, painter: &egui::Painter, rect: egui::Rect) {
        let Some(g) = self.gizmo(rect) else { return };
        let active = self.drag.as_ref().map(|d| d.handle);
        let outline = egui::Stroke::new(1.5, egui::Color32::from_gray(20));
        if self.gizmo_mode == Mode::Rotate {
            for k in (0..3).filter(|&k| self.faces(&g, k)) {
                let lit = active == Some(Handle::Ring(k));
                let points = self.ring(rect, &g, k);
                painter.add(egui::Shape::line(points.clone(), egui::Stroke::new(if lit { 8.0 } else { 6.0 }, egui::Color32::from_black_alpha(160))));
                painter.add(egui::Shape::line(points, egui::Stroke::new(if lit { 5.0 } else { 3.0 }, if lit { egui::Color32::WHITE } else { AXES[k] })));
            }
            painter.circle(g.centre, 4.0, egui::Color32::WHITE, outline);
            return;
        }
        let scale = self.gizmo_mode == Mode::Scale;
        if !scale {
            for k in 0..3 {
                let Some(corners) = self.square(rect, &g, k) else { continue };
                let lit = active == Some(Handle::Plane(k));
                let base = AXES[k];
                let fill = egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), if lit { 200 } else { 110 });
                painter.add(egui::Shape::convex_polygon(corners.to_vec(), fill, egui::Stroke::new(1.5, if lit { egui::Color32::WHITE } else { base })));
            }
        }
        for (k, tip) in g.tips.iter().enumerate() {
            let Some((tip, _)) = *tip else { continue };
            let lit = active == Some(if scale { Handle::Size(k) } else { Handle::Axis(k) });
            let (width, r) = if lit { (5.0, 13.0) } else { (3.0, 10.0) };
            let color = if lit { egui::Color32::WHITE } else { AXES[k] };
            painter.line_segment([g.centre, tip], egui::Stroke::new(width, color));
            if scale {
                painter.rect(egui::Rect::from_center_size(tip, egui::Vec2::splat(r * 1.8)), 2.0, color, outline, egui::StrokeKind::Middle);
            } else {
                // An arrow head, so a move handle cannot be mistaken for a scale handle.
                let along = (tip - g.centre).normalized();
                let side = egui::vec2(-along.y, along.x);
                painter.add(egui::Shape::convex_polygon(vec![tip + along * r * 1.4, tip - along * r * 0.7 + side * r, tip - along * r * 0.7 - side * r], color, outline));
            }
        }
        // The centre: moves in the view plane (as a pen drag on the shape does), or scales all three.
        let lit = active == Some(if scale { Handle::Size(CENTRE) } else { Handle::Free });
        let r = if lit { 13.0 } else { 10.0 };
        if scale {
            painter.rect(egui::Rect::from_center_size(g.centre, egui::Vec2::splat(r * 2.0)), 3.0, egui::Color32::from_gray(235), outline, egui::StrokeKind::Middle);
        } else {
            painter.circle(g.centre, r, egui::Color32::from_gray(235), outline);
        }
    }

    /// A press took a gizmo handle: one undo step for the whole drag.
    fn begin_drag(&mut self, handle: Handle) {
        let Some((_, r)) = self.selected.clone() else { return };
        self.doc.checkpoint();
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
        let depth = self.anchor.map_or(self.distance, |a| (0..3).map(|k| (a[k] as f32 - c.eye[k]) * c.forward[k]).sum());
        let mut drag = Drag::new(handle, depth);
        drag.start = self.doc.node(&r).map_or([1.0; 3], |n| n.scale);
        self.drag = Some(drag);
    }

    /// The pointer moved from `from` to `to` while dragging: adds what that means for the held handle to `pending`.
    fn drag_by(&mut self, rect: egui::Rect, from: egui::Pos2, to: egui::Pos2) {
        let gizmo = self.gizmo(rect);
        let Some((_, r)) = self.selected.as_ref() else { return };
        // A group has one scale: any of its handles sizes it whole.
        let group = self.doc.node(r).is_some_and(|n| n.kind == "group");
        // Along a local axis the scale is in the parent's units.
        let parent = self.doc.parent_scale(r);
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
        let d = to - from;
        let Some(drag) = &mut self.drag else { return };
        // The pointer's movement along an axis on screen, in file units along it.
        let along = |k: usize| gizmo.as_ref().and_then(|g| g.tips[k]).map_or(0.0, |(_, per)| (d.dot(per) / per.length_sq().max(1e-9)) as f64);
        // The direction of the ray through a screen point.
        let ray = |p: egui::Pos2| {
            let x = (p.x - rect.center().x) / (rect.width() / 2.0) * c.tan * rect.width() / rect.height().max(1.0);
            let y = -(p.y - rect.center().y) / (rect.height() / 2.0) * c.tan;
            [0, 1, 2].map(|i| (c.forward[i] + c.right[i] * x + c.up[i] * y) as f64)
        };
        let eye = c.eye.map(f64::from);
        match drag.handle {
            // The diameter, in file units: twice the way from the press, at the surface's depth.
            Handle::Place(origin) => {
                let points = (2.0 * (to - origin).length()).max(PLACED_LEAST);
                // No larger than the meshed space has room for.
                let most = self.resolution as f64 * self.lattice.step;
                drag.pending[0] = f64::from(points * 2.0 * drag.depth * c.tan / rect.height().max(1.0)).min(most);
            }
            Handle::Free => {
                let s = 2.0 * drag.depth * c.tan / rect.height().max(1.0);
                for k in 0..3 {
                    drag.pending[k] += ((c.right[k] * d.x - c.up[k] * d.y) * s) as f64;
                }
            }
            Handle::Axis(k) => {
                if let Some(g) = &gizmo {
                    let by = along(k);
                    for i in 0..3 {
                        drag.pending[i] += g.axes[k][i] * by;
                    }
                }
            }
            // The plane goes through the gizmo, which moves with the shape but stays in it.
            Handle::Plane(k) => {
                if let Some(g) = &gizmo {
                    // In the gizmo's own coordinates, and back.
                    let into = |v| g.axes.map(|a| dot(v, a));
                    let e = into([0, 1, 2].map(|i| eye[i] - g.at[i]));
                    if let Some(delta) = crate::edit::plane_delta(e, into(ray(from)), into(ray(to)), [0.0; 3], k) {
                        for i in 0..3 {
                            drag.pending[i] += (0..3).map(|j| g.axes[j][i] * delta[j]).sum::<f64>();
                        }
                    }
                }
            }
            Handle::Ring(k) => {
                if let Some(g) = &gizmo {
                    let into = |v| g.axes.map(|a| dot(v, a));
                    let e = into([0, 1, 2].map(|i| eye[i] - g.at[i]));
                    let [x, y, z] = g.axes;
                    // A mirrored frame turns the other way about its axes.
                    let hand = dot(x, [y[1] * z[2] - y[2] * z[1], y[2] * z[0] - y[0] * z[2], y[0] * z[1] - y[1] * z[0]]).signum();
                    drag.pending[0] += hand * crate::edit::plane_turn(e, into(ray(from)), into(ray(to)), [0.0; 3], k).unwrap_or(0.0);
                }
            }
            // Right grows, left shrinks; 100 points is a factor of e (as on desktop).
            Handle::Size(CENTRE) => drag.pending[0] += d.x as f64 / 100.0,
            Handle::Size(k) if group => drag.pending[0] += along(k) / gizmo.as_ref().map_or(1.0, |g| g.length),
            // The tip moving by x grows the side, which reaches both ways, by 2x.
            Handle::Size(k) => drag.pending[0] += 2.0 * along(k) / parent,
        }
    }

    /// Applies what the drag has gathered since the last remesh.
    fn apply_pending(&mut self, rs: &egui_wgpu::RenderState) {
        let Some(drag) = &mut self.drag else { return };
        let pending = std::mem::take(&mut drag.pending);
        if pending.iter().all(|x| *x == 0.0) {
            return;
        }
        drag.total += pending[0];
        let (handle, start, total) = (drag.handle, drag.start, drag.total);
        let Some((field, r)) = self.selected.clone() else { return };
        match handle {
            Handle::Place(_) => {
                let size = pending[0] / self.doc.parent_scale(&r);
                // A pen held still changes nothing.
                if self.doc.node(&r).is_some_and(|n| (n.scale[0] - size).abs() > 1e-9) {
                    self.apply_edit(rs, field, &r, |doc| doc.node_mut(&r).map(|n| n.scale = [size; 3]).is_some());
                }
            }
            Handle::Free | Handle::Axis(_) | Handle::Plane(_) => self.apply_move(rs, pending),
            Handle::Ring(k) => {
                let axis = self.axes(&r)[k];
                // Snapped: nothing until the whole drag's angle reaches the next step.
                let angle = if self.snap { on_turn_grid(total) - on_turn_grid(total - pending[0]) } else { pending[0] };
                if angle != 0.0 {
                    let pivot = self.pivot();
                    self.apply_edit(rs, field, &r, |doc| match pivot {
                        Some(p) => doc.rotate_about(&r, axis, angle, p),
                        None => doc.rotate_node(&r, axis, angle),
                    });
                }
            }
            Handle::Size(k) => {
                let (snap, step, pivot) = (self.snap, self.snap_step, self.pivot());
                self.apply_edit(rs, field, &r, |doc| {
                    let Some(was) = doc.node(&r).map(|n| n.scale[0]) else { return false };
                    let changed = doc.node_mut(&r).is_some_and(|n| {
                        let mut scale = crate::edit::scaled(start, (k != CENTRE && n.kind != "group").then_some(k), total);
                        if snap {
                            // Only the sides the drag changes; never to nothing.
                            scale = [0, 1, 2].map(|i| if scale[i] == start[i] { start[i] } else { on_grid(scale[i].abs(), step).max(step).copysign(scale[i]) });
                        }
                        std::mem::replace(&mut n.scale, scale) != scale
                    });
                    if changed && let Some(p) = pivot && let Some(now) = doc.node(&r).map(|n| n.scale[0]) {
                        doc.grown_about(&r, now / was, p);
                    }
                    changed
                });
            }
        }
    }

    pub fn selected_name(&self) -> Option<String> {
        let (_, r) = self.selected.as_ref()?;
        if !self.extra.is_empty() {
            return Some(format!("{} selected", self.extra.len() + 1));
        }
        self.doc.node(r).map(|n| match (n.kind.as_str(), n.name.as_str()) {
            ("control_point", "") => "Point".into(),
            (kind, "") => kind.into(),
            (_, name) => name.into(),
        })
    }

    /// After undo/redo or anything else that changed the file wholesale.
    pub fn reload(&mut self, rs: &egui_wgpu::RenderState) {
        self.model = Model::of(&self.doc.file);
        self.sampler.set_scene(&self.model);
        let keep = self.selected.clone();
        self.selected = None;
        // After an undo their paths may be other nodes.
        self.extra.clear();
        self.anchor = None;
        self.menu = None;
        // Its path may be another node's now.
        self.hovered = None;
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
        let Some(old) = self.doc.node(&r).map(|n| n.position) else { return };
        let (snap, step) = (self.snap && self.drag.is_some(), self.snap_step);
        // With snap, the drag adds up from where the node would be without it, or small moves would round away.
        let from = self.drag.as_ref().and_then(|d| d.free).filter(|_| snap).unwrap_or(old);
        let mut free = from;
        let was = self.doc.origin(&r);
        let others = self.extra.clone();
        let moved = self.apply_edit(rs, field, &r, |doc| {
            let Some(n) = doc.node_mut(&r) else { return false };
            n.position = from;
            let ok = doc.move_node(&r, delta);
            let Some(n) = doc.node_mut(&r) else { return false };
            if !ok {
                n.position = old;
                return false;
            }
            free = n.position;
            if snap {
                n.position = free.map(|x| on_grid(x, step));
            }
            let changed = n.position != old;
            // The others go as far as the first did.
            if changed
                && let Some((a, b)) = was.zip(doc.origin(&r))
            {
                for other in &others {
                    doc.move_node(other, [0, 1, 2].map(|k| b[k] - a[k]));
                }
            }
            changed
        });
        if let Some(d) = &mut self.drag {
            d.free = Some(free);
        }
        if moved {
            // As far as the node went (with snap, not as far as the pen).
            let went = match (was, self.doc.origin(&r)) {
                (Some(a), Some(b)) => [0, 1, 2].map(|k| b[k] - a[k]),
                _ => delta,
            };
            self.anchor = self.anchor.map(|a| [0, 1, 2].map(|k| a[k] + went[k]));
        }
    }

    /// Changes one node (`edit` returns whether it changed anything) and remeshes only the chunks the node reaches before
    /// or after: at half resolution while a drag or a slider is held (`holding`), the fine pass when it is let go.
    /// `field` is the model field the node is drawn by. Returns whether the edit changed the file.
    pub fn apply_edit(&mut self, rs: &egui_wgpu::RenderState, field: usize, r: &NodeRef, edit: impl FnOnce(&mut Doc) -> bool) -> bool {
        let t = std::time::Instant::now();
        let before = Model::of(&self.doc.file);
        // The node, and the others selected with it (an edit of the first reaches them too).
        let mut nodes = vec![r.clone()];
        if self.selected.as_ref().is_some_and(|(_, s)| s == r) {
            nodes.extend(self.extra.iter().cloned());
        }
        // A control point's edit is its spline's: the blend and the operation are there.
        for n in &mut nodes {
            if self.doc.is_point(n) {
                n.path.pop();
            }
        }
        let blend_of = |doc: &Doc| nodes.iter().filter_map(|r| doc.node(r)?.number("blend")).fold(0.0, |a: f64, b| a.max(b.abs()));
        let blend_before = blend_of(&self.doc);
        let paints = |doc: &Doc| nodes.iter().any(|r| doc.node(r).is_some_and(|n| n.text("mode") == Some("paint")));
        let painted_before = paints(&self.doc);
        if !edit(&mut self.doc) {
            return false;
        }
        self.doc.touch();
        self.model = Model::of(&self.doc.file);
        self.sampler.set_scene(&self.model);
        self.profile[0] += ms(t);
        let t1 = std::time::Instant::now();
        // A chunk changes where the node's own surface, or its blend with its neighbours, reaches into it, before or after.
        // The node's own distance is a distance (no 2x allowance as for the whole field's emptiness test).
        let blend = blend_before.max(blend_of(&self.doc));
        let scale = self.model.fields.get(field).map_or(1.0, |f| f.layer_scale());
        let reach = self.lattice.radius() + (blend + self.lattice.step) * scale;
        // Paint colours everything inside its brush, so there the chunks deep inside it change too.
        let paint = painted_before || paints(&self.doc);
        let near = |m: &Model, c| nodes.iter().any(|r| m.node_distance(field, &r.path, c).is_some_and(|d| if paint { d <= reach } else { d.abs() <= reach }));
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
            let n = self.queue(rs, dirty, false);
            self.last_edit = Some((n, ms(t)));
        }
        true
    }

    /// Remeshes the chunks of `list` the whole field may reach; the others lose their mesh without being sampled. Returns
    /// how many were remeshed.
    fn remesh_live(&mut self, rs: &egui_wgpu::RenderState, list: &[[usize; 3]], coarse: bool) -> usize {
        let lattice = if coarse { self.lattice.coarse() } else { self.lattice };
        let t = std::time::Instant::now();
        let (live, empty) = chunks::split_live(&self.model, &lattice, list);
        self.profile[2] += ms(t);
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
        let dirty: Vec<[usize; 3]> = self.drag_dirty.drain().collect();
        self.queue(rs, dirty, true);
    }

    /// The ray from the eye through a point of the viewport.
    fn ray(&self, rect: egui::Rect, at: egui::Pos2) -> ([f64; 3], [f64; 3]) {
        let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, rect.width() / rect.height().max(1.0));
        let x = (at.x - rect.center().x) / (rect.width() / 2.0);
        let y = -(at.y - rect.center().y) / (rect.height() / 2.0);
        let d = [0, 1, 2].map(|k| c.forward[k] + c.right[k] * x * c.tan * c.aspect + c.up[k] * y * c.tan);
        (c.eye.map(f64::from), normalize(d).map(f64::from))
    }

    /// The control points of the selected spline (or of the selected point's) where they are on screen.
    fn point_dots(&self, rect: egui::Rect) -> Vec<(NodeRef, egui::Pos2)> {
        let Some((_, r)) = self.selected.as_ref() else { return Vec::new() };
        let mut spline = r.clone();
        if self.doc.is_point(&spline) {
            spline.path.pop();
        }
        let Some(node) = self.doc.node(&spline).filter(|n| n.kind == "spline") else { return Vec::new() };
        (0..node.children().len())
            .filter_map(|i| {
                let r = NodeRef { layer: spline.layer, path: [spline.path.clone(), vec![i]].concat() };
                let at = self.project(rect, self.doc.origin(&r)?)?;
                Some((r, at))
            })
            .collect()
    }

    fn dot_at(&self, rect: egui::Rect, at: egui::Pos2) -> Option<NodeRef> {
        self.point_dots(rect).into_iter().map(|(r, p)| (r, p.distance(at))).filter(|(_, d)| *d < DOT_REACH).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(r, _)| r)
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

    /// Whether a drag pressed on `node` at the surface point `p` moves the selection as it is: the point is also on a
    /// selected node's surface (a duplicate lies exactly on its original, which owns the pick), or the node is one of
    /// several selected.
    fn holds(&self, node: &(usize, Vec<usize>), p: [f64; 3], adding: bool) -> bool {
        let near = 0.75 * self.lattice.step;
        let marked = self.marked();
        let layer = self.model.layer_of[node.0];
        marked.iter().any(|(f, s)| self.model.node_distance(*f, &s.path, p).is_some_and(|d| d.abs() < near))
            || ((adding || !self.extra.is_empty()) && marked.iter().any(|(_, s)| s.layer == layer && node.1.starts_with(&s.path)))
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
            self.drag = Some(Drag::new(Handle::Free, self.distance));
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
        self.drag = Some(Drag::new(Handle::Free, self.distance));
        self.profile = [0.0; 7];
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
        self.finish_meshing(rs);
        if self.doc.undo() {
            self.reload(rs);
            self.finish_meshing(rs);
        }
        Some(format!("bench: a move {total:.1} ms, {:.1} chunks ({}); pen lift {:?}; {} chunks, {} triangles", chunks as f64 / 10.0, stages.join(", "), self.last_refine, self.chunks, self.triangles))
    }

    /// GEODE_MOBILE_DEMO=place: a cylinder tapped onto the shape a little left of the middle, a cube dragged out to its
    /// right; each compared with a full remesh; saved as NightTestPlace.sdf. The tool is left on.
    pub fn demo_place(&mut self, rs: &egui_wgpu::RenderState, path: std::path::PathBuf) {
        let rect = self.rect;
        for (brush, offset, drag) in [("cylinder", egui::vec2(-25.0, -20.0), 0.0), ("cube", egui::vec2(25.0, 40.0), 45.0)] {
            self.place = Some(if brush == "cube" { "cube" } else { "cylinder" });
            let at = rect.center() + offset;
            let placed = self.place_at(rs, rect, at, brush, drag > 0.0);
            if drag > 0.0 {
                self.drag_by(rect, at, at + egui::vec2(drag, 0.0));
                self.apply_pending(rs);
                self.drag = None;
                self.finish_drag(rs);
            }
            let node = self.selected.as_ref().and_then(|(_, r)| self.doc.node(r));
            eprintln!("demo place {brush}: {placed}, {:?}", node.map(|n| (n.position, n.rotation, n.scale)));
            let (partial, full) = self.partial_and_full(rs);
            eprintln!("demo place {brush}: partial {partial}, full {full}");
        }
        eprintln!("demo place: save {:?}", self.doc.save_as(path));
    }

    /// The Head with the rotate gizmo, seen from the front: only the ring facing the eye is shown and grabbed.
    /// GEODE_MOBILE_DEMO=spline: a spline added, a point added, moved (at half resolution, then fine) and deleted, and
    /// one drawn by a stroke; each compared with a full remesh; saved as NightTestSpline.sdf with a point selected.
    pub fn demo_spline(&mut self, rs: &egui_wgpu::RenderState, path: std::path::PathBuf) {
        let check = |v: &mut Viewport, what: &str| {
            let (partial, full) = v.partial_and_full(rs);
            eprintln!("demo spline {what}: partial {partial}, full {full}");
        };
        eprintln!("demo spline: added {}", self.add_shape(rs, "spline"));
        eprintln!("demo spline: point {}", self.restructure(rs, |d, r| d.add_point(r)));
        for delta in [[0.0, 0.15, 0.0], [0.05, 0.0, 0.1]] {
            self.doc.checkpoint();
            self.apply_move(rs, delta);
            check(self, "move");
        }
        self.begin_drag(Handle::Free);
        self.apply_move(rs, [-0.1, 0.05, 0.0]);
        self.drag = None;
        self.finish_drag(rs);
        check(self, "dragged");
        let radius = self.edit_selected(rs, |n| {
            n.scale = n.scale.map(|s| s * 1.8);
            true
        });
        check(self, &format!("radius {radius}"));
        eprintln!("demo spline: deleted {}", self.delete_selected(rs));
        let rect = self.rect;
        let stroke: Vec<egui::Pos2> = (0..=60).map(|i| rect.center() + egui::vec2(i as f32 * 5.0 - 150.0, -200.0 + (i as f32 / 10.0).sin() * 70.0)).collect();
        eprintln!("demo spline: drawn {} {:?}", self.draw_spline(rs, rect, &stroke), self.selected.as_ref().and_then(|(_, r)| self.doc.node(r)).map(|n| n.children().len()));
        if let Some((_, mut r)) = self.selected.clone() {
            r.path.push(1);
            self.select_ref(rs, Some(r));
        }
        self.doc.checkpoint();
        self.apply_move(rs, [0.0, 0.1, 0.0]);
        check(self, "drawn, moved");
        self.place = None;
        eprintln!("demo spline: save {:?}", self.doc.save_as(path));
    }

    pub fn demo_front_rotate(&mut self, rs: &egui_wgpu::RenderState) {
        let head = crate::panels::rows(&self.doc.file).into_iter().find(|r| r.label == "Head").and_then(|r| r.node);
        self.select_ref(rs, head);
        self.gizmo_mode = Mode::Rotate;
        self.look(Side::Front);
        if let Some(g) = self.gizmo(self.rect) {
            eprintln!("demo front rotate: rings shown x y z: {:?}", [0, 1, 2].map(|k| self.faces(&g, k)));
        }
    }

    /// Pans and zooms away, so a framing button has something to do (scripted checks).
    pub fn demo_wander(&mut self) {
        self.target = panned(self.yaw, self.pitch, self.distance, self.target, self.rect.height(), egui::vec2(220.0, 130.0));
        self.distance *= 0.55;
    }

    /// GEODE_MOBILE_DEMO=gizmo:MODE: the Head (else the shape in the middle of the view) with that gizmo, one of its
    /// handles dragged through the same code as a pen's drag, and the partial remesh compared with a full one.
    pub fn demo_gizmo(&mut self, rs: &egui_wgpu::RenderState, mode: &str) {
        let rect = self.rect;
        match crate::panels::rows(&self.doc.file).into_iter().find(|r| r.label == "Head").and_then(|r| r.node) {
            Some(head) => self.select_ref(rs, Some(head)),
            None => self.select_at(rs, rect.center()),
        }
        // "plane" is the move gizmo with its XY square dragged.
        self.gizmo_mode = match mode {
            "rotate" => Mode::Rotate,
            "scale" => Mode::Scale,
            _ => Mode::Move,
        };
        let Some((_, r)) = self.selected.clone() else { return };
        let Some(g) = self.gizmo(rect) else { return };
        let Some(before) = self.doc.node(&r).cloned() else { return };
        // The pointer's path along one handle.
        let (handle, path): (Handle, Vec<egui::Pos2>) = match self.gizmo_mode {
            Mode::Move if mode == "plane" => {
                let Some(q) = self.square(rect, &g, 2) else { return };
                let middle = q[0] + (q[2] - q[0]) / 2.0;
                (Handle::Plane(2), (0..=6).map(|i| middle + egui::vec2(12.0, -7.0) * i as f32).collect())
            }
            Mode::Rotate => (Handle::Ring(1), self.ring(rect, &g, 1)[4..=10].to_vec()),
            Mode::Scale => (Handle::Size(CENTRE), (0..=6).map(|i| g.centre + egui::vec2(i as f32 * 4.0, 0.0)).collect()),
            Mode::Move => {
                let Some((tip, _)) = g.tips[0] else { return };
                (Handle::Axis(0), (0..=6).map(|i| tip + (tip - g.centre) * (i as f32 * 0.07)).collect())
            }
        };
        let grabbed = self.grab(rect, path[0]);
        let axes = self.doc.node_axes(&r);
        self.begin_drag(handle);
        for step in path.windows(2) {
            self.drag_by(rect, step[0], step[1]);
            self.apply_pending(rs);
        }
        self.drag = None;
        self.finish_drag(rs);
        let Some(after) = self.doc.node(&r) else { return };
        eprintln!("demo gizmo {mode}: {:?}, a press on the handle grabs {grabbed:?}", self.selected_name());
        eprintln!("demo gizmo {mode}: position {:?} -> {:?}; rotation {:?} -> {:?}; scale {:?} -> {:?}", before.position, after.position, before.rotation, after.rotation, before.scale, after.scale);
        // Rotate: the point of the ring that was under the pointer, turned with the shape, must end near where it did.
        if let (Handle::Ring(_), Some((c, old)), Some((_, new))) = (handle, axes, self.doc.node_axes(&r)) {
            let (s, co) = (4.0 / 48.0 * std::f64::consts::TAU).sin_cos();
            let off = [0, 1, 2].map(|k| (g.axes[2][k] * co + g.axes[0][k] * s) * g.length * RING);
            // new · oldᵀ · off
            let local = old.map(|a| (0..3).map(|k| a[k] * off[k]).sum::<f64>());
            let turned = [0, 1, 2].map(|k| c[k] + (0..3).map(|i| new[i][k] * local[i]).sum::<f64>());
            if let Some(p) = self.project(rect, turned) {
                eprintln!("demo gizmo rotate: the pointer went {:.0} points, the shape's point ends {:.1} points from it", path[0].distance(path[6]), p.distance(path[6]));
            }
        }
        let (partial, full) = self.partial_and_full(rs);
        eprintln!("demo gizmo {mode}: partial {partial}, full {full}");
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, rs: &egui_wgpu::RenderState) {
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        // A fixed id: an automatic one changes when the inspector opens (a panel before this one), and a drag that
        // selected its shape was then lost, its release too, leaving half-resolution chunks beside fine ones.
        let response = ui.interact(rect, egui::Id::unique("viewport"), egui::Sense::click_and_drag());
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
            self.finish_meshing(rs);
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
            (i.raw.events.clone(), i.multi_touch(), i.zoom_delta(), i.smooth_scroll_delta.y, i.pointer.hover_pos(), i.pointer.any_down())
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
        // Two fingers dragged over the view pan it by their middle's movement (their distance zooms, below; neither orbits).
        if let Some(t) = multi
            && rect.contains(t.start_pos)
        {
            self.target = panned(self.yaw, self.pitch, self.distance, self.target, rect.height(), t.translation_delta);
        }
        if multi.is_some() || touches_down > 1 {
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

        // Press on a gizmo handle (any tool).
        let origin = ui.input(|i| i.pointer.press_origin());
        let grabbed = origin.and_then(|o| self.grab(rect, o));
        if response.drag_started() && !multi && let Some(handle) = grabbed {
            self.begin_drag(handle);
        }
        // Drawing a spline: a pen (or left mouse) drag is a stroke, made into a spline when it ends. A finger orbits.
        if response.drag_started() && editing_press && !multi && self.place == Some("spline") {
            self.drag = None;
            self.stroke = vec![origin.unwrap_or(rect.center())];
        }
        // The add tool: a pen (or left mouse) press on a surface places a shape and the drag sizes it; off it, it orbits.
        if response.drag_started() && editing_press && !multi && let Some(brush) = self.place.filter(|b| *b != "spline") {
            self.drag = None;
            self.place_at(rs, rect, origin.unwrap_or(rect.center()), brush, true);
        }
        // Press: pick. A pen press on a shape selects it and starts moving it; elsewhere it orbits.
        if response.drag_started() && editing_press && !multi && grabbed.is_none() && self.place.is_none() {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
            let dot = self.dot_at(rect, origin);
            if dot.is_some() {
                self.select_ref(rs, dot.clone());
                self.begin_drag(Handle::Free);
            }
            match self.pick(rect, origin).filter(|_| dot.is_none()) {
                Some((node, p)) => {
                    // A press on one of several selected moves them all; while adding, a drag never takes one out.
                    let adding = self.several || ui.input(|i| i.modifiers.command || i.modifiers.shift);
                    if !self.holds(&node, p, adding) {
                        self.tapped(rs, Some(node), adding);
                    }
                    self.doc.checkpoint();
                    let c = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, 1.0);
                    let depth = (0..3).map(|k| (p[k] as f32 - c.eye[k]) * c.forward[k]).sum();
                    self.drag = Some(Drag::new(Handle::Free, depth));
                }
                None if dot.is_none() => self.drag = None,
                None => {}
            }
        }
        // A long press (pen or finger held still; a right click) on a shape selects it and opens its menu. egui gives
        // a held press no drag, so nothing has moved. Not on a gizmo arrow or ring, and not while placing.
        if response.secondary_clicked() && !multi && matches!(grabbed, None | Some(Handle::Free)) && self.place.is_none() {
            let at = response.interact_pointer_pos().unwrap_or(rect.center());
            // The gizmo's centre is the selection's own.
            let found = grabbed.is_some() || match self.dot_at(rect, at) {
                Some(r) => {
                    self.select_ref(rs, Some(r));
                    true
                }
                None => match self.pick(rect, at) {
                    Some((node, p)) => {
                        if !self.holds(&node, p, false) {
                            self.select(rs, Some(node));
                        }
                        true
                    }
                    None => false,
                },
            };
            self.menu = found.then_some(at);
        }
        // A tap selects with any tool (fingers too; only a finger drag orbits). Not the taps of a two-finger gesture.
        if response.clicked() && !multi && grabbed.is_none() {
            let at = response.interact_pointer_pos().unwrap_or(rect.center());
            match self.place.filter(|b| *b != "spline") {
                Some(brush) if editing_press => {
                    self.place_at(rs, rect, at, brush, false);
                }
                _ => match self.dot_at(rect, at) {
                    Some(r) => self.select_ref(rs, Some(r)),
                    None => {
                        let pick = self.pick(rect, at).map(|(n, _)| n);
                        let adding = self.several || ui.input(|i| i.modifiers.command || i.modifiers.shift);
                        self.tapped(rs, pick, adding);
                    }
                },
            }
        }
        if multi {
            self.stroke.clear();
        }
        if response.dragged() && !multi {
            let d = response.drag_delta();
            if !self.stroke.is_empty() {
                self.stroke.extend(response.interact_pointer_pos());
            } else if self.drag.is_some() {
                let to = response.interact_pointer_pos().unwrap_or(rect.center());
                self.drag_by(rect, to - d, to);
            } else {
                self.yaw -= d.x * 0.01;
                self.pitch = (self.pitch + d.y * 0.01).clamp(-STEEPEST, STEEPEST);
            }
        }
        // At most one remesh a frame: what the drag moved since the last.
        self.apply_pending(rs);
        if response.drag_stopped() {
            let stroke = std::mem::take(&mut self.stroke);
            if !stroke.is_empty() {
                self.draw_spline(rs, rect, &stroke);
            }
            self.drag = None;
        }
        // The drag ended (pen lifted, or a pinch took over): back to full resolution.
        if self.drag.is_none() && !self.holding {
            self.finish_drag(rs);
        }
        if response.hovered() {
            self.distance /= zoom * (wheel * 0.002).exp();
        }
        // The pen (or mouse) hovering: name and light up what is under it.
        let under = match hover_pos {
            Some(p) if !any_down && response.contains_pointer() => self.pick(rect, p).map(|((f, path), _)| (f, NodeRef { layer: self.model.layer_of[f], path })),
            _ => None,
        };
        self.hover = under.as_ref().and_then(|(_, r)| self.doc.node(r)).map(|n| n.name.clone());
        self.set_hovered(rs, under);
        let mut uniform = Camera::orbit(self.yaw, self.pitch, self.distance, self.target, rect.width() / rect.height().max(1.0)).uniform(rs.target_format.is_srgb(), self.shading);
        uniform[7] = if self.show_colors { 0.0 } else { 1.0 };
        uniform[29] = f32::from(u8::from(self.effects[2]));
        crate::shading::paint_sky(ui.painter(), rect, self.shading);
        let size = (rect.size() * ui.ctx().pixels_per_point()).round();
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, Draw { uniform, size: [size.x as u32, size.y as u32], effects: self.effects }));
        let painter = ui.painter_at(rect);
        if self.stroke.len() > 1 {
            painter.add(egui::Shape::line(self.stroke.clone(), egui::Stroke::new(3.0, egui::Color32::from_rgb(235, 150, 70))));
        }
        for (r, at) in self.point_dots(rect) {
            let lit = self.is_selected(&r);
            painter.circle(at, if lit { 8.0 } else { 6.0 }, if lit { egui::Color32::from_rgb(235, 150, 70) } else { egui::Color32::WHITE }, egui::Stroke::new(2.0, egui::Color32::BLACK));
        }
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
pub(crate) fn touch_tool(id: u64) -> Tool {
    use winit::platform::android::pen::{Tool as T, tool_of};
    match tool_of(id) {
        T::Stylus | T::Eraser => Tool::Pen,
        T::Mouse => Tool::Mouse,
        _ => Tool::Finger,
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) fn touch_tool(_: u64) -> Tool {
    Tool::Finger
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TouchPhase::{End, Move, Start};

    fn run(taps: &mut Taps, events: &[(u64, egui::TouchPhase, f32, f64)]) -> Vec<usize> {
        events.iter().filter_map(|&(id, phase, x, t)| taps.touch(id, phase, egui::pos2(x, 100.0), t)).collect()
    }

    /// A two-finger drag moves the picture with the fingers: the old target ends up `d` points from the middle, and the
    /// view direction does not change.
    /// Meshing put off (here by a held slider, on a big model by the frame's time running out) ends in the same mesh,
    /// and nothing is exported or pictured half built.
    #[test]
    fn meshing_left_for_later_ends_in_the_whole_model() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        v.finish_meshing(&rs);
        let whole = v.triangles;
        v.holding = true;
        v.remesh(&rs);
        assert!(v.meshing().is_some_and(|left| left > 0) && v.triangles == 0);
        assert!(v.export(std::path::Path::new("unused"), false).starts_with("still meshing"));
        v.holding = false;
        v.finish_meshing(&rs);
        assert_eq!((v.meshing(), v.triangles), (None, whole));
        v.assert_same_as_full_remesh(&rs);
    }

    /// A ball moved over a floor changes the floor's occlusion further out than its mesh: the chunks next to the
    /// remeshed ones are coloured again.
    #[test]
    fn occlusion_follows_a_shape_into_chunks_that_are_not_remeshed() {
        let rs = crate::test_render_state();
        let mut floor = crate::edit::new_shape("cube");
        floor.scale = [4.0, 0.2, 4.0];
        let mut ball = crate::edit::new_shape("sphere");
        (ball.position, ball.scale) = ([-1.2, 0.45, 0.0], [0.6; 3]);
        let mut file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        file.assemblies[0].shapes = vec![floor, ball];
        file.layers.truncate(1);
        let layer = &mut file.layers[0];
        (layer.assembly, layer.position, layer.rotation, layer.scale) = (0, [0.0; 3], [0.0; 3], [1.0; 3]);
        let mut v = Viewport::new(&rs, Doc::new("Floor", file, "unused.sdf".into()), 384).unwrap();
        v.finish_meshing(&rs);
        v.select_ref(&rs, Some(NodeRef { layer: 0, path: vec![1] }));
        for _ in 0..6 {
            v.begin_drag(Handle::Axis(0));
            v.drag.as_mut().unwrap().pending = [0.17, 0.0, 0.0];
            v.apply_pending(&rs);
            v.drag = None;
            v.finish_drag(&rs);
            v.assert_same_as_full_remesh(&rs);
        }
    }

    #[test]
    fn pan_follows_the_fingers() {
        let (yaw, pitch, distance, height, d) = (0.6, 0.3, 5.0, 800.0, egui::vec2(120.0, -45.0));
        let old = [0.5, 1.0, -0.2];
        let c = Camera::orbit(yaw, pitch, distance, panned(yaw, pitch, distance, old, height, d), 1.0);
        let v = [0, 1, 2].map(|k| old[k] - c.eye[k]);
        let dot = |a: [f32; 3]| v[0] * a[0] + v[1] * a[1] + v[2] * a[2];
        let per_point = height / 2.0 / (dot(c.forward) * c.tan);
        let (x, y) = (dot(c.right) * per_point, -dot(c.up) * per_point);
        assert!((x - d.x).abs() < 0.01 && (y - d.y).abs() < 0.01, "{x} {y}");
    }

    /// Two or three fingers down and up quickly is a tap of that many; one finger, a slow press, a moved finger or a
    /// pinch is not; a tap after a spoiled gesture still counts.
    /// With snap on, a gizmo drag moves and sizes in steps of 0.05 and turns in steps of 15 degrees, small movements
    /// adding up to a step; the meshes still match a full remesh.
    #[test]
    fn an_added_shape_is_small_and_sits_on_the_surface() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        v.rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0));
        let before = Model::of(&v.doc.file);
        let (lo, hi) = before.bounds().unwrap();
        let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        assert!(v.add_shape(&rs, "sphere"));
        let (_, r) = v.selected.clone().unwrap();
        let size = v.doc.node(&r).unwrap().scale[0] * v.doc.parent_scale(&r);
        assert!(size <= longest * 0.16, "{size} beside a model of {longest}");
        let at = v.doc.node_axes(&r).unwrap().0;
        let out = before.distance(at);
        assert!(out > 0.0 && out < size, "its centre is {out} from the old surface");
    }

    /// A group with its origin far from its one shape: the rotate gizmo sits on the shape, and a ring drag turns the
    /// group about it, so the shape stays put.
    #[test]
    fn a_far_off_groups_gizmo_is_on_its_shapes() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        v.rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0));
        let first = crate::panels::rows(&v.doc.file)[1].node.clone().unwrap();
        v.select_ref(&rs, Some(first));
        assert!(v.restructure(&rs, |d, r| d.group_node(r)));
        let (_, mut group) = v.selected.clone().unwrap();
        if v.doc.node(&group).unwrap().kind != "group" {
            group.path.pop();
        }
        v.select_ref(&rs, Some(group.clone()));
        // The group's origin three units off, its shape where it was.
        let n = v.doc.node_mut(&group).unwrap();
        n.position[0] += 3.0;
        n.children.as_mut().unwrap()[0].position[0] -= 3.0 / n.scale[0];
        v.reload(&rs);
        v.gizmo_mode = Mode::Rotate;
        let (origin, middle) = (v.doc.node_axes(&group).unwrap().0, v.surface_middle().unwrap());
        let at = v.gizmo(v.rect).unwrap().at;
        let apart = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
        assert!(apart(at, middle) < 1e-6 && apart(at, origin) > 1.0, "gizmo at {at:?}, shape {middle:?}, origin {origin:?}");
        v.begin_drag(Handle::Ring(1));
        v.drag.as_mut().unwrap().pending[0] = 1.0;
        v.apply_pending(&rs);
        v.drag = None;
        v.finish_drag(&rs);
        let after = v.surface_middle().unwrap();
        assert!(apart(after, middle) < 0.1, "the shape swung from {middle:?} to {after:?}");
        assert!(apart(v.doc.node_axes(&group).unwrap().0, origin) > 1.0, "the origin did not go round the shape");
        v.assert_same_as_full_remesh(&rs);
    }

    /// A duplicate lies on its original: a drag pressed there moves the copy, which is the one selected.
    #[test]
    fn a_drag_on_a_duplicate_keeps_the_copy() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        v.rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0));
        let (node, _) = v.pick(v.rect, v.rect.center()).unwrap();
        v.select(&rs, Some(node.clone()));
        assert!(v.duplicate_selected(&rs));
        let copy = v.selected.clone().unwrap().1;
        let (owner, p) = v.pick(v.rect, v.rect.center()).unwrap();
        assert!(copy.path != node.1 && v.holds(&owner, p, false));
        v.select(&rs, None);
        assert!(!v.holds(&owner, p, false));
    }

    /// With own axes, an arrow drag moves a tilted shape along its tilted axis, and a ring turns it about it.
    #[test]
    fn own_axes_move_and_turn_along_the_shape() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        v.rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0));
        let r = NodeRef { layer: 0, path: vec![0] };
        v.doc.node_mut(&r).unwrap().rotation = [0.0, 0.0, 0.6];
        v.reload(&rs);
        v.select_ref(&rs, Some(r.clone()));
        v.local_axes = true;
        let (was, axes) = v.doc.node_axes(&r).unwrap();
        let g = v.gizmo(v.rect).unwrap();
        assert_eq!(g.axes, axes);
        v.begin_drag(Handle::Axis(0));
        let (tip, _) = g.tips[0].unwrap();
        v.drag_by(v.rect, tip, tip + (tip - g.centre));
        v.apply_pending(&rs);
        let now = v.doc.node_axes(&r).unwrap().0;
        let d = [0, 1, 2].map(|k| now[k] - was[k]);
        let along = dot(d, axes[0]);
        assert!(along > 0.0 && (dot(d, d) - along * along).abs() < 1e-9, "{d:?} not along {:?}", axes[0]);
        v.begin_drag(Handle::Ring(0));
        v.drag.as_mut().unwrap().pending[0] = 0.5;
        v.apply_pending(&rs);
        let turned = v.doc.node_axes(&r).unwrap().1;
        assert!((dot(turned[0], axes[0]) - 1.0).abs() < 1e-9 && (dot(turned[1], axes[1]) - 0.5f64.cos()).abs() < 1e-9, "{turned:?}");
    }

    /// Several shapes: dragged together, edited together and deleted together, one undo step each, and the partial
    /// remesh as good as a full one.
    #[test]
    fn several_shapes_move_and_change_together() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        let (a, b) = (NodeRef { layer: 0, path: vec![0] }, NodeRef { layer: 0, path: vec![2] });
        v.select_ref(&rs, Some(a.clone()));
        v.toggle_selected(&rs, b.clone());
        assert_eq!(v.selection(), [a.clone(), b.clone()]);
        let before = v.doc.file.clone();
        let at = |v: &Viewport, r| v.doc.node(r).unwrap().position;
        let was = [at(&v, &a), at(&v, &b)];
        v.begin_drag(Handle::Axis(0));
        for _ in 0..3 {
            v.drag.as_mut().unwrap().pending = [0.3, 0.0, 0.0];
            v.apply_pending(&rs);
        }
        v.drag = None;
        v.finish_drag(&rs);
        for (r, was) in [&a, &b].into_iter().zip(was) {
            assert!((at(&v, r)[0] - was[0] - 0.9).abs() < 1e-9, "{r:?}");
        }
        v.assert_same_as_full_remesh(&rs);
        assert!(v.doc.undo() && v.doc.file == before && !v.doc.can_undo());
        v.reload(&rs);
        v.select_ref(&rs, Some(a.clone()));
        v.toggle_selected(&rs, b.clone());
        // A setting changed in the inspector.
        let mut node = v.doc.node(&a).unwrap().clone();
        node.set("blend", 0.4);
        node.color = [1.0, 0.0, 0.0];
        v.doc.checkpoint();
        crate::panels::set_node(&mut v, &rs, node);
        for r in [&a, &b] {
            assert_eq!((v.doc.node(r).unwrap().number("blend"), v.doc.node(r).unwrap().color), (Some(0.4), [1.0, 0.0, 0.0]));
        }
        assert_eq!(at(&v, &b), was[1], "only what was changed");
        v.assert_same_as_full_remesh(&rs);
        assert!(v.doc.undo() && v.doc.file == before);
        v.reload(&rs);
        v.select_ref(&rs, Some(a.clone()));
        v.toggle_selected(&rs, b.clone());
        let count = |v: &Viewport| v.doc.file.assemblies[0].shapes.len();
        let all = count(&v);
        assert!(v.duplicate_selected(&rs));
        assert_eq!((count(&v), v.selection().len()), (all + 2, 2));
        assert!(v.delete_selected(&rs));
        assert_eq!((count(&v), v.selection().len()), (all, 0));
        assert!(v.doc.undo() && v.doc.undo() && v.doc.file == before && !v.doc.can_undo());
    }

    #[test]
    fn snapped_drags_go_in_steps() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        v.select_ref(&rs, Some(NodeRef { layer: 0, path: vec![0] }));
        v.snap = true;
        let r = NodeRef { layer: 0, path: vec![0] };
        let drag = |v: &mut Viewport, handle, steps: &[[f64; 3]]| {
            v.begin_drag(handle);
            for s in steps {
                v.drag.as_mut().unwrap().pending = *s;
                v.apply_pending(&rs);
            }
            v.drag = None;
            v.finish_drag(&rs);
            v.doc.node(&r).unwrap().clone()
        };
        // Four moves of 0.02 are 0.08: the step at 0.1.
        assert_eq!(drag(&mut v, Handle::Axis(0), &[[0.02, 0.0, 0.0]; 4]).position, [0.1, -1.1, 0.0]);
        // 0.1 rad is under half a step; three of them are 17 degrees: one step.
        assert_eq!(drag(&mut v, Handle::Ring(1), &[[0.1, 0.0, 0.0]]).rotation, [0.0; 3]);
        let turned = drag(&mut v, Handle::Ring(1), &[[0.1, 0.0, 0.0]; 3]).rotation;
        assert!((turned[1].to_degrees() - 15.0).abs() < 1e-9, "{turned:?}");
        // 2.4 grown by e^0.1 is 2.652.
        assert_eq!(drag(&mut v, Handle::Size(CENTRE), &[[0.1, 0.0, 0.0]]).scale, [2.65; 3]);
        // A coarser grid: from 0.1, 0.3 further is 0.4, the step at 0.5.
        v.snap_step = 0.25;
        assert_eq!(drag(&mut v, Handle::Axis(0), &[[0.3, 0.0, 0.0]]).position[0], 0.5);
        v.assert_same_as_full_remesh(&rs);
    }

    #[test]
    fn a_stroke_becomes_a_few_points() {
        let line: Vec<[f64; 3]> = (0..=100).map(|i| [i as f64 * 3.0, (i % 2) as f64, 0.0]).collect();
        assert_eq!(simplified(&line, 6.0).len(), 2);
        let corner: Vec<[f64; 3]> = (0..=50).map(|i| [i as f64 * 4.0, 0.0, 0.0]).chain((1..=50).map(|i| [200.0, 0.0, i as f64 * 4.0])).collect();
        assert_eq!(simplified(&corner, 6.0), vec![[0.0, 0.0, 0.0], [200.0, 0.0, 0.0], [200.0, 0.0, 200.0]]);
        let wiggle: Vec<[f64; 3]> = (0..500).map(|i| [i as f64, (i as f64 / 40.0).sin() * 60.0, 0.0]).collect();
        assert!((4..=16).contains(&simplified(&wiggle, 6.0).len()));
        let sparse = resampled(&[egui::pos2(0.0, 0.0), egui::pos2(60.0, 0.0)], 6.0);
        assert_eq!((sparse.len(), sparse[10]), (11, egui::pos2(60.0, 0.0)));
    }

    #[test]
    fn a_drawn_spline_follows_the_surface() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let middle = v.project(rect, v.doc.origin(&NodeRef { layer: 0, path: vec![0] }).unwrap()).unwrap();
        // Across the bottom ball: a straight stroke on screen, which has to bend round it.
        assert!(v.draw_spline(&rs, rect, &[middle - egui::vec2(50.0, 0.0), middle + egui::vec2(50.0, 0.0)]));
        let (_, spline) = v.selected.clone().unwrap();
        let points: Vec<[f64; 3]> = (0..v.doc.node(&spline).unwrap().children().len())
            .map(|i| v.doc.origin(&NodeRef { layer: spline.layer, path: [spline.path.clone(), vec![i]].concat() }).unwrap())
            .collect();
        assert!(points.len() > 2, "{points:?}");
        assert!(v.doc.undo());
        v.reload(&rs);
        for p in points {
            assert!(v.model.distance(p).abs() < v.lattice.step, "{p:?} is {} off", v.model.distance(p));
        }
    }

    #[test]
    fn every_look_draws_its_own_picture() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 64).unwrap();
        let mut seen = Vec::new();
        v.effects = [false; 3];
        for i in 0..crate::shading::CHOICES {
            v.shading = i;
            let picture = v.picture(&rs).unwrap();
            if let Some(dir) = std::env::var_os("GEODE_LOOKS") {
                picture.save(std::path::Path::new(&dir).join(format!("{i}.png"))).unwrap();
            }
            assert!(!seen.contains(&picture), "{} looks like another", crate::shading::name(i));
            seen.push(picture);
        }
    }

    #[test]
    fn each_effect_changes_the_model_and_not_the_background() {
        let rs = crate::test_render_state();
        let file = crate::sdf_file::SdfFile::from_json(EXAMPLES[1].1).unwrap();
        let mut v = Viewport::new(&rs, Doc::new("Snowman", file, "unused.sdf".into()), 128).unwrap();
        v.shading = 0;
        let pictures = [[false, false, false], [true, false, false], [false, true, false], [false, false, true], [true, true, false]].map(|on| {
            v.effects = on;
            let picture = v.picture(&rs).unwrap();
            if let Some(dir) = std::env::var_os("GEODE_LOOKS") {
                picture.save(std::path::Path::new(&dir).join(format!("effects{}{}{}.png", u8::from(on[0]), u8::from(on[1]), u8::from(on[2])))).unwrap();
            }
            picture
        });
        for with in &pictures[1..] {
            assert!(with != &pictures[0]);
            assert_eq!(with.get_pixel(0, 0), pictures[0].get_pixel(0, 0));
        }
    }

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
    uniform: [f32; 32],
    /// The view in pixels.
    size: [u32; 2],
    effects: [bool; 3],
}

impl egui_wgpu::CallbackTrait for Draw {
    fn prepare(&self, device: &wgpu::Device, queue: &wgpu::Queue, _: &egui_wgpu::ScreenDescriptor, encoder: &mut wgpu::CommandEncoder, res: &mut egui_wgpu::CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if let Some(gpu) = res.get_mut::<Gpu>() {
            queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&self.uniform));
            gpu.prepare_effects(device, queue, encoder, self.size, self.effects, &self.uniform);
        }
        Vec::new()
    }

    fn paint(&self, _: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, res: &egui_wgpu::CallbackResources) {
        if let Some(gpu) = res.get::<Gpu>() {
            gpu.draw(pass);
            gpu.effects.apply(pass);
            gpu.draw_reference(pass);
        }
    }
}

/// Frame time of drawing these meshes into a 1000x1000 picture, as `bench_composer_view` times the ray marcher (median of 9
/// after 3, submit to finished).
pub fn draw_ms(device: &wgpu::Device, queue: &wgpu::Queue, meshes: &[ChunkMesh], target: [f32; 3], distance: f32) -> f32 {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut gpu = Gpu::with(device, queue, format);
    for (i, m) in meshes.iter().enumerate().filter(|(_, m)| !m.triangles.is_empty()) {
        // The bench meshes without colours: grey.
        let vertices: Vec<[f32; 8]> = m.positions.iter().zip(&m.normals).enumerate().map(|(k, (p, n))| vertex(*p, *n, 0.0, m.colors.get(k).copied().unwrap_or(0xffb8c2c7))).collect();
        gpu.meshes.insert(([i, 0, 0], false), upload(device, &vertices, &m.triangles));
    }
    let texture = |format, usage| device.create_texture(&wgpu::TextureDescriptor {
        label: None, size: wgpu::Extent3d { width: 1000, height: 1000, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1,
        dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[],
    }).create_view(&Default::default());
    let color = texture(format, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let depth = texture(DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT);
    queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&Camera::orbit(0.6, 0.3, distance, target, 1.0).uniform(true, 0)));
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
    fn uniform(&self, srgb: bool, shading: usize) -> [f32; 32] {
        let (e, r, u, f) = (self.eye, self.right, self.up, self.forward);
        let camera = [
            e[0], e[1], e[2], 0.0, r[0], r[1], r[2], 0.0, u[0], u[1], u[2], 0.0, f[0], f[1], f[2], 0.0,
            1.0 / (self.tan * self.aspect), 1.0 / self.tan, self.distance * 0.02, self.distance * 10.0,
        ];
        let mut out = [0.0; 32];
        out[..20].copy_from_slice(&camera);
        out[20..].copy_from_slice(&crate::shading::uniform(shading, srgb));
        out
    }
}

fn draw_meshes(meshes: &HashMap<([usize; 3], bool), (wgpu::Buffer, wgpu::Buffer, u32)>, pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline, bind: &wgpu::BindGroup) {
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind, &[]);
    for (vertices, indices, count) in meshes.values() {
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..*count, 0, 0..1);
    }
}

impl Gpu {
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        draw_meshes(&self.meshes, pass, &self.pipeline, &self.bind);
    }

    /// The surface the screen-space effects read, in a pass of its own before the one they are applied in.
    fn prepare_effects(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, size: [u32; 2], on: [bool; 3], uniform: &[f32]) {
        let (meshes, (pipeline, bind)) = (&self.meshes, &self.normals);
        self.effects.prepare(device, queue, encoder, size, [on[0], on[1]], uniform, |pass| draw_meshes(meshes, pass, pipeline, bind));
    }

    fn draw_reference(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some((_, (vertices, indices, count))) = &self.reference else { return };
        for (pipeline, bind) in &self.reference_passes {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..*count, 0, 0..1);
        }
    }

    fn new(rs: &egui_wgpu::RenderState) -> Gpu {
        Gpu::with(&rs.device, &rs.queue, rs.target_format)
    }

    fn with(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Gpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("viewport"), source: wgpu::ShaderSource::Wgsl(include_str!("viewport.wgsl").into()) });
        let make = |entry: &str, format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>, write_mask, depth_write, compare| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewport"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 32, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32, 3 => Unorm8x4] })],
            },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask })] }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(depth_write), depth_compare: Some(compare), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 128, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let matcaps = matcap_textures(device, queue);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        // `textured`: the shader reads the matcaps too (the reference model's does not).
        let bound = |pipeline: wgpu::RenderPipeline, textured: bool| {
            let entries = [
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&matcaps) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ];
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries: &entries[..if textured { 3 } else { 1 }] });
            (pipeline, bind)
        };
        use wgpu::{ColorWrites, CompareFunction};
        let (pipeline, bind) = bound(make("fs", format, None, ColorWrites::ALL, true, CompareFunction::Less), true);
        let reference_passes = [
            bound(make("fs_reference", format, None, ColorWrites::empty(), true, CompareFunction::Less), false),
            bound(make("fs_reference", format, Some(wgpu::BlendState::ALPHA_BLENDING), ColorWrites::ALL, false, CompareFunction::LessEqual), false),
        ];
        let normals = bound(make("fs_normals", crate::effects::SURFACE, None, ColorWrites::ALL, true, CompareFunction::Less), false);
        let effects = crate::effects::Effects::new(device, format);
        Gpu { pipeline, uniform, bind, meshes: HashMap::new(), reference_passes, reference: None, normals, effects }
    }
}

/// The matcap pictures as the layers of one texture.
fn matcap_textures(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    const SIDE: u32 = 256;
    let mut pixels = Vec::new();
    for (name, png) in crate::shading::MATCAPS {
        let picture = image::load_from_memory(png).expect(name).to_rgba8();
        assert_eq!(picture.dimensions(), (SIDE, SIDE), "{name}");
        pixels.extend(picture.into_raw());
    }
    let size = wgpu::Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: crate::shading::MATCAPS.len() as u32 };
    let texture = device.create_texture_with_data(queue, &wgpu::TextureDescriptor {
        label: Some("matcaps"), size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8UnormSrgb, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[],
    }, wgpu::util::TextureDataOrder::LayerMajor, &pixels);
    texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() })
}

/// Position, normal, selection tint and the colour's four bytes.
fn vertex(p: [f32; 3], n: [f32; 3], tint: f32, color: u32) -> [f32; 8] {
    [p[0], p[1], p[2], n[0], n[1], n[2], tint, f32::from_bits(color)]
}

fn upload(device: &wgpu::Device, vertices: &[[f32; 8]], triangles: &[[u32; 3]]) -> (wgpu::Buffer, wgpu::Buffer, u32) {
    let v = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(vertices), usage: wgpu::BufferUsages::VERTEX });
    let i = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(triangles), usage: wgpu::BufferUsages::INDEX });
    (v, i, triangles.len() as u32 * 3)
}

/// The stroke with a point at least every `spacing`, so the surface under all of it gets looked at.
fn resampled(stroke: &[egui::Pos2], spacing: f32) -> Vec<egui::Pos2> {
    let mut out: Vec<egui::Pos2> = stroke.first().copied().into_iter().collect();
    for w in stroke.windows(2) {
        let n = (w[0].distance(w[1]) / spacing).ceil().max(1.0) as usize;
        out.extend((1..=n).map(|i| w[0].lerp(w[1], i as f32 / n as f32)));
    }
    out
}

/// A line cut down to a few control points: Ramer-Douglas-Peucker to `within`, coarser until no more than
/// `MOST_POINTS` are left.
fn simplified(line: &[[f64; 3]], mut within: f64) -> Vec<[f64; 3]> {
    const MOST_POINTS: usize = 16;
    fn off(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
        let (ap, ab) = ([0, 1, 2].map(|k| p[k] - a[k]), [0, 1, 2].map(|k| b[k] - a[k]));
        let t = ((0..3).map(|k| ap[k] * ab[k]).sum::<f64>() / (0..3).map(|k| ab[k] * ab[k]).sum::<f64>().max(1e-12)).clamp(0.0, 1.0);
        (0..3).map(|k| (ap[k] - ab[k] * t).powi(2)).sum::<f64>().sqrt()
    }
    fn keep(s: &[[f64; 3]], within: f64, out: &mut Vec<[f64; 3]>) {
        let (a, b) = (s[0], s[s.len() - 1]);
        let far = (1..s.len() - 1).map(|i| (i, off(s[i], a, b))).max_by(|a, b| a.1.total_cmp(&b.1));
        match far {
            Some((i, d)) if d > within => {
                keep(&s[..=i], within, out);
                keep(&s[i..], within, out);
            }
            _ => out.push(b),
        }
    }
    if line.len() < 2 {
        return line.to_vec();
    }
    loop {
        let mut out = vec![line[0]];
        keep(line, within, &mut out);
        if out.len() <= MOST_POINTS {
            return out;
        }
        within *= 1.4;
    }
}

/// The camera target after dragging the view by `d` points: what was at the target's depth follows the fingers.
fn panned(yaw: f32, pitch: f32, distance: f32, target: [f32; 3], height: f32, d: egui::Vec2) -> [f32; 3] {
    let c = Camera::orbit(yaw, pitch, distance, target, 1.0);
    let s = 2.0 * distance * c.tan / height.max(1.0);
    [0, 1, 2].map(|k| target[k] + (c.up[k] * d.y - c.right[k] * d.x) * s)
}

fn inside_quad(corners: &[egui::Pos2; 4], p: egui::Pos2) -> bool {
    let sides = [0, 1, 2, 3].map(|k| {
        let (a, b) = (corners[k], corners[(k + 1) % 4]);
        (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
    });
    sides.iter().all(|s| *s >= 0.0) || sides.iter().all(|s| *s <= 0.0)
}

/// The distance from `p` to the segment `a`-`b`.
fn to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-9)).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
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
