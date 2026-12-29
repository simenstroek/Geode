//! The Mesh graph tab: its own graph and node editor, a toolbar (new, open, save, run) and a panel with the selected
//! node's settings and the log of the last run. Running happens on a worker thread; see `meshgraph::Runner`.

use crate::graph::{Graph, NodeKind};
use crate::keymap::Action;
use crate::meshgraph::{MeshCache, Runner};
use eframe::egui;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

/// Which graph the window is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Workspace {
    #[default]
    Noise,
    Mesh,
    Composer,
    Landscape,
}

impl Workspace {
    /// In workflow order: shapes and noises, then terrain, then the Mesh graph that puts them together.
    pub const ALL: [Workspace; 4] = [Workspace::Composer, Workspace::Noise, Workspace::Landscape, Workspace::Mesh];

    pub fn label(self) -> &'static str {
        match self {
            Workspace::Noise => "Noise graph",
            Workspace::Mesh => "Mesh graph",
            Workspace::Composer => "SDF Composer",
            Workspace::Landscape => "Landscape",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Workspace::Noise => "noise",
            Workspace::Mesh => "mesh_graph",
            Workspace::Composer => "shape_cube",
            Workspace::Landscape => "landscape",
        }
    }

    /// The colour of the tab and of the outline around the tab's contents.
    pub fn color(self) -> egui::Color32 {
        match self {
            Workspace::Noise => egui::Color32::from_rgb(90, 190, 120),
            Workspace::Mesh => egui::Color32::from_rgb(100, 150, 240),
            Workspace::Composer => egui::Color32::from_rgb(235, 150, 70),
            Workspace::Landscape => egui::Color32::from_rgb(190, 160, 110),
        }
    }
}

/// A picture request for the ray marching worker: the graph (and what it was made from), the view and the size.
struct RayRequest {
    graph: Graph,
    key: u64,
    base: PathBuf,
    seed: u32,
    view: [f32; 3],
    /// Width and height in pixels.
    size: [u32; 2],
    /// Draw with Z up (a terrain) instead of Y up.
    z_up: bool,
    max_steps: u32,
    /// The node the editor previews, if any, and whether it colours the surface (else its own surface is drawn).
    node: Option<crate::graph::NodeId>,
    colour: bool,
}

/// What the worker sends back: the surface seen (`FieldView::surface`, normals turned Y-up as the views draw them) for a
/// request, or why there is none.
struct RayResult {
    size: [u32; 2],
    /// The field the request was made from (0 for an answer that only keeps the count).
    key: u64,
    rgba: Result<RaySurface, String>,
    /// The bounds of the field, which the view is centred on and fitted to.
    bounds: Option<([f32; 3], [f32; 3])>,
}

/// The surface each pixel of the field view shows, and the view's ray direction, both in the views' Y-up space: lit on
/// the UI thread, so a change of lighting needs no new march.
struct RaySurface {
    rd: [f32; 3],
    pixels: Vec<Option<([f32; 3], Option<[f32; 3]>)>>,
}

impl RaySurface {
    fn image(&self, size: [u32; 2], shading: &crate::Shading, colour: [f32; 3]) -> egui::ColorImage {
        let sun = shading.sun();
        // A matcap is read by the normal in the camera's frame: right and up across the view ray.
        let matcap = shading.look[1][2].round() as usize;
        let rd = self.rd;
        let norm = |v: [f32; 3]| {
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
            v.map(|c| c / l)
        };
        let right = norm([-rd[2], 0.0, rd[0]]); // rd × y
        let up = [right[1] * rd[2] - right[2] * rd[1], right[2] * rd[0] - right[0] * rd[2], right[0] * rd[1] - right[1] * rd[0]];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let pixels = self
            .pixels
            .iter()
            .map(|p| match p {
                Some((n, tint)) => {
                    let c = if matcap > 0 {
                        let m = crate::matcap::sample(matcap, dot(*n, right), dot(*n, up));
                        // A tint (the mask being built) colours the matcap.
                        tint.map_or(m, |t| std::array::from_fn(|i| (m[i] * t[i] / 0.6).min(1.0)))
                    } else {
                        shading.shade(*n, self.rd, [0.0, 1.0, 0.0], sun, tint.unwrap_or(colour), tint.is_none())
                    };
                    egui::Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
                }
                None => egui::Color32::TRANSPARENT,
            })
            .collect();
        egui::ColorImage { size: [size[0] as usize, size[1] as usize], source_size: egui::vec2(size[0] as f32, size[1] as f32), pixels }
    }
}

/// Draws the field of the first Remesh by ray marching on its own thread: it keeps the compiled field for as long as
/// the graph does not change and answers only the newest request.
struct RayWorker {
    tx: mpsc::Sender<RayRequest>,
    rx: mpsc::Receiver<RayResult>,
    /// Requests sent and not yet answered.
    outstanding: usize,
}

/// The most triangles the software textured view rasterizes; bigger meshes are shown shaded on the GPU.

/// The most vertex data the GPU view takes (a buffer of 256 MiB is the usual limit).
const MAX_GPU_MESH_BYTES: usize = 250 * 1024 * 1024;

/// A point or direction as the views see it: they are drawn Y-up, so with `z_up` (a terrain) the field's Z becomes
/// the view's Y, `(x, y, z) -> (x, z, -y)` (a rotation, so nothing is mirrored).
fn view_space(p: [f32; 3], z_up: bool) -> [f32; 3] {
    if z_up { [p[0], p[2], -p[1]] } else { p }
}

/// The software views' rotation of a Y-up point: about the vertical axis, then tilted; the camera looks down -z, z points
/// at the viewer.
fn turn(yaw: f32, pitch: f32) -> impl Fn([f32; 3]) -> [f32; 3] {
    let (cy, sy, cp, sp) = (yaw.cos(), yaw.sin(), pitch.cos(), pitch.sin());
    move |p| {
        let x = cy * p[0] + sy * p[2];
        let z = -sy * p[0] + cy * p[2];
        [x, cp * p[1] - sp * z, sp * p[1] + cp * z]
    }
}

/// The axis indicator of a mesh or field view, turned the way the view turns the shape; a terrain's Z points up.
fn draw_view_axes(painter: &egui::Painter, rect: egui::Rect, yaw: f32, pitch: f32, z_up: bool) {
    let turned = turn(yaw, pitch);
    let screen = [0, 1, 2].map(|axis| {
        let mut field = [0.0; 3];
        field[axis] = 1.0;
        let t = turned(view_space(field, z_up));
        [t[0] as f64, t[1] as f64]
    });
    crate::composer::draw_axis_indicator(painter, rect, screen, None, false);
}

/// The inverse of `view_space`: a vector in the view's Y-up space, in the field's.
fn field_space(v: [f32; 3], z_up: bool) -> [f32; 3] {
    if z_up { [v[0], -v[2], v[1]] } else { v }
}

/// The orthographic camera that matches the software view (`Preview::paint`) for a field with these bounds.
pub(crate) fn ray_camera(lo: [f32; 3], hi: [f32; 3], view: [f32; 3], size: [u32; 2], z_up: bool) -> crate::meshexport::MarchCamera {
    let [yaw, pitch, zoom] = view;
    let centre: [f32; 3] = std::array::from_fn(|a| 0.5 * (lo[a] + hi[a]));
    let radius = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max).max(1e-9) * 0.5;
    let (cy, sy, cp, sp) = (yaw.cos(), yaw.sin(), pitch.cos(), pitch.sin());
    // The rows of the software view's rotation: image x, image y and towards the viewer, in the field's space.
    let (x, y, z) = ([cy, 0.0, sy], [sp * sy, cp, -sp * cy], [-cp * sy, sp, cp * cy]);
    // For a Z-up field, the view's Y-up axes are turned into the field's space (see iew_space).
    let (x, y, z) = (field_space(x, z_up), field_space(y, z_up), field_space(z, z_up));
    let half = radius / (0.9 * zoom);
    // The scale of a square picture of the shorter side, drawn on as much of the longer as there is.
    let step = 2.0 * half / size[0].min(size[1]) as f32;
    let (half_x, half_y) = (0.5 * step * size[0] as f32, 0.5 * step * size[1] as f32);
    let at = |a: usize| centre[a] + z[a] * 2.0 * radius + x[a] * (-half_x + 0.5 * step) + y[a] * (half_y - 0.5 * step);
    let light: [f32; 3] = std::array::from_fn(|a| x[a] * 0.35 + y[a] * 0.55 + z[a] * 0.75);
    let l = (light[0] * light[0] + light[1] * light[1] + light[2] * light[2]).sqrt();
    crate::meshexport::MarchCamera {
        origin: [at(0), at(1), at(2)],
        step_x: x.map(|c| c * step),
        step_y: y.map(|c| -c * step),
        direction: z.map(|c| -c),
        light: light.map(|c| c / l),
        t_max: 4.0 * radius,
        hit: 0.0008 * radius,
        gradient_step: 0.002 * radius,
        clip: None,
        max_steps: crate::meshexport::MARCH_STEPS,
    }
}

impl RayWorker {
    fn spawn(device: eframe::wgpu::Device, queue: eframe::wgpu::Queue) -> RayWorker {
        let (tx, requests) = mpsc::channel::<RayRequest>();
        let (answers, rx) = mpsc::channel::<RayResult>();
        std::thread::spawn(move || {
            let mut cache = MeshCache::default();
            let mut current: Option<(u64, crate::meshgraph::FieldView)> = None;
            while let Ok(mut req) = requests.recv() {
                let mut skipped = 0;
                while let Ok(newer) = requests.try_recv() {
                    req = newer;
                    skipped += 1;
                }
                // Answer once per request so the sender can count, newest picture last.
                for _ in 0..skipped {
                    let _ = answers.send(RayResult { size: [0, 0], key: 0, rgba: Err(String::new()), bounds: None });
                }
                if current.as_ref().map(|c| c.0) != Some(req.key) {
                    current = None;
                    let mut quiet = |_: &str| {};
                    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        Runner { device: &device, queue: &queue, cache: &mut cache, base: req.base.clone(), seed: req.seed, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.view(&req.graph, req.node.filter(|_| !req.colour), req.node.filter(|_| req.colour))
                    }));
                    match built {
                        Ok(Ok(view)) => current = Some((req.key, view)),
                        Ok(Err(e)) => {
                            let _ = answers.send(RayResult { size: req.size, key: req.key, rgba: Err(e), bounds: None });
                            continue;
                        }
                        Err(_) => {
                            let _ = answers.send(RayResult { size: req.size, key: req.key, rgba: Err("the field could not be built".into()), bounds: None });
                            continue;
                        }
                    }
                }
                let Some((_, view)) = &current else { continue };
                let (lo, hi) = view.bounds();
                let mut cam = ray_camera(lo, hi, req.view, req.size, req.z_up);
                cam.clip = view.trace_box();
                cam.max_steps = req.max_steps;
                let pixels = view.surface(&cam, req.size[0], req.size[1]).into_iter().map(|p| p.map(|(n, tint)| (view_space(n, req.z_up), tint))).collect();
                let _ = answers.send(RayResult { size: req.size, key: req.key, rgba: Ok(RaySurface { rd: view_space(cam.direction, req.z_up), pixels }), bounds: Some((lo, hi)) });
            }
        });
        RayWorker { tx, rx, outstanding: 0 }
    }
}

/// How long the graph must stay the same before the wires' ranges are sampled again.
const WIRE_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

type WireLabels = std::collections::BTreeMap<(crate::graph::NodeId, usize), String>;

/// Samples the ranges of the graph's float and vector wires on a thread of its own (see `Runner::wire_ranges`), once the
/// graph has stopped changing. It keeps its own mesh cache, so it never waits for a run or the field view.
struct WireWorker {
    tx: mpsc::Sender<(u64, Graph, PathBuf, u32)>,
    rx: mpsc::Receiver<(u64, WireLabels)>,
    seen: Option<(u64, std::time::Instant)>,
    sent: Option<u64>,
    labels: WireLabels,
}

impl WireWorker {
    fn spawn(device: eframe::wgpu::Device, queue: eframe::wgpu::Queue) -> WireWorker {
        let (tx, requests) = mpsc::channel::<(u64, Graph, PathBuf, u32)>();
        let (answers, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut cache = MeshCache::default();
            while let Ok(mut request) = requests.recv() {
                // Only the newest graph matters.
                while let Ok(newer) = requests.try_recv() {
                    request = newer;
                }
                let (key, graph, base, seed) = request;
                let mut quiet = |_: &str| {};
                let labels = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Runner { device: &device, queue: &queue, cache: &mut cache, base, seed, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.wire_ranges(&graph)
                }));
                if answers.send((key, labels.ok().and_then(Result::ok).unwrap_or_default())).is_err() {
                    break;
                }
            }
        });
        WireWorker { tx, rx, seen: None, sent: None, labels: WireLabels::new() }
    }

    /// Call every frame the labels are shown: asks for a new sample once `graph` has been still for a moment, and picks up
    /// the answers.
    fn update(&mut self, ctx: &egui::Context, graph: &Graph, base: PathBuf, seed: u32) {
        while let Ok((key, labels)) = self.rx.try_recv() {
            if Some(key) == self.sent {
                self.labels = labels;
            }
        }
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            crate::wire_values::key(graph).hash(&mut h);
            seed.hash(&mut h);
            shapes_stamp(graph).hash(&mut h);
            h.finish()
        };
        if self.seen.is_none_or(|(k, _)| k != key) {
            self.seen = Some((key, std::time::Instant::now()));
        }
        let since = self.seen.map_or(std::time::Duration::ZERO, |(_, t)| t.elapsed());
        if self.sent != Some(key) {
            if since >= WIRE_SETTLE {
                self.sent = Some(key);
                let _ = self.tx.send((key, graph.clone(), base, seed));
            } else {
                ctx.request_repaint_after(WIRE_SETTLE - since);
            }
        }
        if self.sent.is_some_and(|k| self.seen.is_some_and(|(s, _)| s == k)) && self.labels.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
    }
}

struct RunJob {
    progress: crate::meshexport::Progress,
    /// How many of the `total` files are finished (a batch run has more than one).
    finished: Arc<std::sync::atomic::AtomicUsize>,
    total: usize,
    log: Arc<Mutex<Vec<String>>>,
    done: mpsc::Receiver<Result<Vec<PathBuf>, String>>,
}

/// A run's overall progress, estimated from the stage its log last named (each stage a fixed share of the run) and the
/// stage's own progress `p` where it reports one; chunked runs split it by chunk. Also what the run is doing.
fn overall(log: &[String], p: f32) -> (f32, String) {
    // (log line start, share of the run done when it starts, when it ends, whether `p` counts in it)
    const STAGES: [(&str, f32, f32, bool); 7] = [
        ("meshing", 0.15, 0.6, true),
        ("shape complexity", 0.12, 0.15, false),
        ("transferring UVs", 0.6, 0.75, false),
        ("planar UVs", 0.6, 0.75, false),
        ("unwrapping", 0.6, 0.75, false),
        ("baking", 0.75, 0.97, true),
        ("wrote", 0.97, 1.0, false),
    ];
    let mut chunk = (0.0, 1.0);
    let mut stage = None;
    for line in log.iter().rev() {
        if stage.is_none() {
            stage = STAGES.iter().find(|s| line.starts_with(s.0));
        }
        if let Some(rest) = line.strip_prefix("chunk ") {
            // "chunk 3 of 16: …"
            let mut it = rest.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse::<f32>().ok());
            if let (Some(k), Some(n)) = (it.next(), it.next()) {
                chunk = (k - 1.0, n.max(1.0));
            }
            break;
        }
    }
    let within = match stage {
        Some(&(_, a, b, uses_p)) => a + (b - a) * if uses_p { p.clamp(0.0, 1.0) } else { 0.0 },
        None => 0.05, // loading and compiling the field
    };
    let what = log.iter().rev().find(|l| !l.starts_with(' ')).cloned().unwrap_or_else(|| "starting".into());
    ((chunk.0 + within) / chunk.1, what)
}

impl MeshWorkspace {
    /// What the tab is busy with, for the middle of the menu bar: a run or preview's estimated progress, or the field
    /// view being rebuilt. Nothing when idle.
    pub fn activity(&self, ui: &mut egui::Ui) {
        // Only a compile of a changed graph is worth a message; a new camera is just a quick redraw.
        let building = self.field_view && self.ray.as_ref().is_some_and(|w| w.outstanding > 0) && self.ray_sent.is_some_and(|(k, _, _)| k != self.ray_answered);
        let busy = self.job.is_some() || building;
        // In the middle of the bar, unless the status before it reaches past there.
        // As wide as the bar allows (a long status line was cut off at 320 points), in the middle of it.
        let width = (ui.max_rect().width() * 0.6).clamp(320.0, 900.0);
        let gap = ui.max_rect().center().x - 0.5 * width - ui.cursor().min.x;
        if busy && gap > 0.0 {
            ui.add_space(gap);
        }
        if let Some(job) = &self.job {
            let p = job.progress.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
            let (mut done, what) = overall(&job.log.lock().unwrap(), p);
            let mut text = what;
            if job.total > 1 {
                let files = job.finished.load(std::sync::atomic::Ordering::Relaxed);
                done = ((files as f32 + done) / job.total as f32).min(1.0);
                text = format!("file {} of {}: {text}", (files + 1).min(job.total), job.total);
            }
            let text: String = text.chars().take(((width - 70.0) / 6.5) as usize).collect();
            ui.add(egui::ProgressBar::new(done).desired_width(width).animate(true).text(format!("{:.0}%  {text}", done * 100.0)));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        } else if building {
            ui.add(egui::Spinner::new());
            ui.weak("building the field view");
        }
    }
}

pub struct MeshWorkspace {
    pub graph: Graph,
    pub editor: crate::editor::Editor,
    pub path: Option<PathBuf>,
    /// The graph as last saved, to tell whether there is anything to save.
    saved: Graph,
    cache: Arc<Mutex<MeshCache>>,
    /// The cache's mesh and image summaries, readable while a run holds the cache (wire labels).
    summaries: Arc<Mutex<std::collections::BTreeMap<(crate::graph::NodeId, usize), String>>>,
    job: Option<RunJob>,
    log: Vec<String>,
    written: Vec<PathBuf>,
    pub seed: u32,
    /// How a batch ('Run on files') picks the seed of each mesh from `seed`.
    pub seed_mode: crate::meshexport::SeedMode,
    /// How many runs "Run several times" makes (a batch with no input meshes: the seed changes from run to run).
    pub batch_runs: u32,
    pub udim: crate::udim::Tool,
    /// Start a run on the first frame (for `--run-mesh-graph`).
    pub autorun: bool,
    /// The first mesh the last run wrote, for the view above the graph.
    preview: Option<Preview>,
    /// Show the preview's UV layout instead of the shaded mesh.
    pub show_uv: bool,
    /// What this tab last did, in the menu bar (the Noise graph tab has its own).
    pub status: String,
    /// The images the last run wrote, as thumbnails under the view.
    thumbnails: Vec<(String, egui::TextureHandle)>,
    /// The map files behind the thumbnails, the one shown full size (and its texture), and that view's zoom and pan.
    map_files: Vec<PathBuf>,
    pub show_map: bool,
    map_index: usize,
    map_tex: Option<(usize, egui::TextureHandle)>,
    map_zoom: f32,
    map_pan: egui::Vec2,
    /// The ray-marched view of the field beside the software view, its worker, last picture, last error, and what was
    /// last requested (graph key, view, size) with when the graph key last changed.
    pub field_view: bool,
    /// The field view's quality: the fraction of its pane's pixels it renders, and the most steps a ray takes.
    pub ray_scale: f32,
    pub ray_steps: u32,
    /// The view last drawn, as one number, to render coarser while it is being turned.
    ray_moving: u64,
    /// What the mesh view draws over and on the surface.
    pub view: ViewOptions,
    checker_tex: Option<egui::TextureHandle>,
    /// The mesh view's surface: 0 baked normal and occlusion lit (default), 1 smooth grey, 2 and up map k - 2 unlit.
    surface: usize,
    /// The maps the GPU view has for `surface`, made again when the surface or the run changes.
    surface_maps: Option<(usize, crate::mesh_gpu::MapLook, Arc<crate::mesh_gpu::GpuMaps>)>,
    ray: Option<RayWorker>,
    wire_worker: Option<WireWorker>,
    /// The field view's last surface and the look its picture was lit with.
    ray_surface: Option<([u32; 2], RaySurface)>,
    /// The field the newest answer was made from.
    ray_answered: u64,
    ray_look: Option<crate::Shading>,
    ray_tex: Option<egui::TextureHandle>,
    ray_error: Option<String>,
    /// The bounds of the field in the picture.
    ray_bounds: Option<([f32; 3], [f32; 3])>,
    /// The handles on the selected Position node.
    handle_tool: crate::position_handle::Tool,
    handle_drag: Option<crate::position_handle::Drag>,
    ray_sent: Option<(u64, [i32; 4], [u32; 2])>,
    ray_key: (u64, Option<std::time::Instant>),
    /// Redo the quick preview a moment after the graph (or the noise graph it uses) changes.
    pub auto_preview: bool,
    /// What the last preview was made from, and since when the graph has differed from it.
    preview_key: u64,
    changed_since: Option<std::time::Instant>,
    /// The step (Remesh, Subdivide or Displace) the last quick preview was asked for, and where the worker leaves the mesh.
    previewed_step: Option<crate::graph::NodeId>,
    preview_slot: Arc<Mutex<Option<Preview>>>,
    history: crate::history::History,
    yaw: f32,
    pitch: f32,
    zoom: f32,
}

/// Changes when an `.sdf` file the graph draws was changed on disk or reloaded: the shapes are files, not graph text.
fn shapes_stamp(g: &Graph) -> u64 {
    crate::sdf_node::stamp(g.nodes.values().filter_map(|n| match &n.kind {
        NodeKind::LoadSdf(p) => Some(p.file.as_str()),
        NodeKind::Scatter(p) => Some(p.file.as_str()),
        NodeKind::ScatterSurface(p) => Some(p.file.as_str()),
        // Its panel reads the file too: left out here, that first read looked like a change and previewed again.
        NodeKind::QuadMesh(p) => Some(p.file.as_str()),
        _ => None,
    }))
}

/// Smooth vertex normals: the faces' normals around each vertex, weighted by area.
fn smooth_normals(positions: &[[f32; 3]], triangles: &[[u32; 3]]) -> Vec<[f32; 3]> {
    let mut normals = vec![[0.0f32; 3]; positions.len()];
    for t in triangles {
        let [a, b, c] = t.map(|i| positions[i as usize]);
        let (e1, e2) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        for &i in t {
            for k in 0..3 {
                normals[i as usize][k] += n[k];
            }
        }
    }
    for n in &mut normals {
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-20);
        *n = [n[0] / l, n[1] / l, n[2] / l];
    }
    normals
}

/// The mesh in the layout the GPU view takes, with a key of its own: the view uploads a mesh once per key. `uvs` (V up) and
/// `stretch` are per vertex, or empty.
fn gpu_mesh(positions: &[[f32; 3]], normals: &[[f32; 3]], triangles: &[[u32; 3]], uvs: &[[f32; 2]], stretch: &[f32]) -> Arc<crate::mesh_gpu::GpuMesh> {
    static NEXT_KEY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let vertices = crate::mesh_gpu::GpuMesh::vertices_of(positions, normals, uvs, stretch);
    Arc::new(crate::mesh_gpu::GpuMesh::new(NEXT_KEY.fetch_add(1, std::sync::atomic::Ordering::Relaxed), vertices, triangles.iter().flatten().copied().collect()))
}

/// What the mesh view draws: the mesh's edges, the borders between patches (blue) and between UV islands (red), the UV
/// stretch as colour, and a checker pattern on the UVs, in cells to a unit of UV.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewOptions {
    pub wireframe: bool,
    pub patch_borders: bool,
    pub uv_borders: bool,
    pub stretch: bool,
    pub checkers: bool,
    pub checker_size: f32,
}

impl Default for ViewOptions {
    fn default() -> Self {
        ViewOptions { wireframe: false, patch_borders: true, uv_borders: false, stretch: false, checkers: false, checker_size: 16.0 }
    }
}

/// A mesh to look at: positions centred and scaled to a unit radius, with triangles.
struct Preview {
    positions: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    name: String,
    /// The texture coordinates of each triangle's corners (V up) and the island each triangle is in; empty without UVs.
    uvs: Vec<[[f32; 2]; 3]>,
    island: Vec<u32>,
    /// Smooth vertex normals (area weighted), for shading.
    normals: Vec<[f32; 3]>,
    /// The baked maps of the run (RGB, at most 2048 px) for the textured views, and whether the normal map has green up.
    maps: Vec<MapImage>,
    green_up: bool,
    /// What the GPU view draws.
    gpu: Arc<crate::mesh_gpu::GpuMesh>,
    /// The wireframe is all there is to see (a patch layout).
    lines_only: bool,
    /// The middle of the mesh as it was and what its positions were divided by.
    centre: [f32; 3],
    radius: f32,
    /// How distorted each triangle's UVs are (1: not at all), for the UV layout; empty without UVs.
    stretch: Vec<f32>,
    /// The mesh marks the borders between patches.
    has_patches: bool,
}

/// Blue where the UVs keep the surface's shape (1), through green and yellow to red where they stretch it (1.6 or more):
/// the shader's `stretch_colour`.
fn stretch_colour(s: f32) -> egui::Color32 {
    let t = ((s - 1.0) / 0.6).clamp(0.0, 1.0);
    let (blue, green, yellow, red) = ([0.1, 0.25, 0.95], [0.1, 0.85, 0.3], [0.95, 0.9, 0.1], [0.95, 0.15, 0.1]);
    let mix = |a: [f32; 3], b: [f32; 3], k: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * k);
    let c = if t < 0.333 { mix(blue, green, t / 0.333) } else if t < 0.666 { mix(green, yellow, (t - 0.333) / 0.333) } else { mix(yellow, red, (t - 0.666) / 0.334) };
    egui::Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}

/// A baked map kept in memory for the textured mesh view.
struct MapImage {
    name: String,
    size: [usize; 2],
    rgb: Vec<u8>,
}

impl MapImage {
    fn load(path: &std::path::Path) -> Option<MapImage> {
        let img = image::open(path).ok()?;
        let img = if img.width().max(img.height()) > 2048 { img.thumbnail(2048, 2048) } else { img }.to_rgb8();
        let stem = path.file_stem()?.to_string_lossy().into_owned();
        Some(MapImage { name: stem, size: [img.width() as usize, img.height() as usize], rgb: img.into_raw() })
    }

    /// As the GPU takes it.
    fn data(&self) -> crate::mesh_gpu::MapData {
        crate::mesh_gpu::MapData { size: [self.size[0] as u32, self.size[1] as u32], rgba: self.rgb.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect() }
    }

    fn is(&self, what: &str) -> bool {
        self.name.to_lowercase().contains(&what.to_lowercase())
    }
}

impl Preview {
    fn load(path: &std::path::Path) -> Result<Preview, String> {
        let mesh = crate::meshformats::load(path)?;
        let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let normals = smooth_normals(&mesh.positions, &mesh.triangles);
        if mesh.uvs.len() == mesh.triangles.len() && !mesh.uvs.is_empty() {
            // A file has a UV per corner; the view wants one per vertex, so a vertex on an island border is split.
            let mut split: std::collections::HashMap<(u32, [u32; 2]), u32> = std::collections::HashMap::new();
            let mut uv = crate::uvgen::UvMesh::default();
            for (t, tri) in mesh.triangles.iter().enumerate() {
                let corners = [0, 1, 2].map(|k| {
                    let (v, q) = (tri[k], mesh.uvs[t][k]);
                    *split.entry((v, q.map(f32::to_bits))).or_insert_with(|| {
                        uv.positions.push(mesh.positions[v as usize]);
                        uv.normals.push(normals[v as usize]);
                        uv.uvs.push([q[0], 1.0 - q[1]]);
                        uv.source.push(v);
                        uv.positions.len() as u32 - 1
                    })
                });
                uv.triangles.push(corners);
            }
            return Ok(Preview::from_uv(&uv, &name));
        }
        let mut shown = Preview::from_raw(&crate::surface::RawMesh { positions: mesh.positions, normals, triangles: mesh.triangles, ..Default::default() }, &name);
        shown.name = name;
        Ok(shown)
    }

    fn from_shown(shown: &crate::meshgraph::Shown, name: &str) -> Preview {
        match shown {
            crate::meshgraph::Shown::Mesh(m) => Preview::from_raw(m, name),
            crate::meshgraph::Shown::Uv(u) => Preview::from_uv(u, name),
        }
    }

    /// The points moved to the middle and scaled to a unit radius, and by what.
    fn fitted(points: &[[f32; 3]]) -> (Vec<[f32; 3]>, [f32; 3], f32) {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in points {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
        if points.is_empty() {
            (lo, hi) = ([0.0; 3], [0.0; 3]);
        }
        let centre = [0, 1, 2].map(|a| 0.5 * (lo[a] + hi[a]));
        let radius = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max).max(1e-9) * 0.5;
        (points.iter().map(|p| [0, 1, 2].map(|a| (p[a] - centre[a]) / radius)).collect(), centre, radius)
    }

    /// A mesh straight from a graph run (no UVs or maps), with the borders between its patches if it marks any.
    fn from_raw(mesh: &crate::surface::RawMesh, name: &str) -> Preview {
        let (positions, centre, radius) = Preview::fitted(&mesh.positions);
        let normals = smooth_normals(&positions, &mesh.triangles);
        let gpu = gpu_mesh(&positions, &normals, &mesh.triangles, &[], &[]);
        gpu.set_borders(&mesh.patch_edges, &[]);
        Preview { normals, positions, triangles: mesh.triangles.clone(), name: name.into(), uvs: Vec::new(), island: Vec::new(), maps: Vec::new(), green_up: false, gpu, lines_only: false, centre, radius, stretch: Vec::new(), has_patches: !mesh.patch_edges.is_empty() }
    }

    /// A mesh with UVs, one per vertex (vertices on an island border are one vertex for each island): its UV layout, the
    /// stretch of every triangle, and the borders between patches and between islands.
    fn from_uv(uv: &crate::uvgen::UvMesh, name: &str) -> Preview {
        let (positions, centre, radius) = Preview::fitted(&uv.positions);
        let normals: Vec<[f32; 3]> = if uv.normals.len() == positions.len() { uv.normals.clone() } else { smooth_normals(&positions, &uv.triangles) };
        // V up, as the layout and the file loader have it.
        let vertex_uv: Vec<[f32; 2]> = uv.uvs.iter().map(|t| [t[0], 1.0 - t[1]]).collect();
        let island = crate::uvpatch::islands_of(&uv.triangles, positions.len());
        let stretch = crate::uvpatch::triangle_stretch(&positions, &vertex_uv, &uv.triangles, &island);
        let (mut sum, mut count) = (vec![0.0f32; positions.len()], vec![0u32; positions.len()]);
        for (t, tri) in uv.triangles.iter().enumerate() {
            for &i in tri {
                sum[i as usize] += stretch[t];
                count[i as usize] += 1;
            }
        }
        let vertex_stretch: Vec<f32> = sum.iter().zip(&count).map(|(s, &c)| if c > 0 { s / c as f32 } else { 1.0 }).collect();
        let gpu = gpu_mesh(&positions, &normals, &uv.triangles, &vertex_uv, &vertex_stretch);
        // One vertex stands for each point of the input mesh when borders are drawn.
        let mut first: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        for (v, &source) in uv.source.iter().enumerate() {
            first.entry(source).or_insert(v as u32);
        }
        let patches: Vec<(u32, u32)> = uv.patch_edges.iter().filter_map(|(a, b)| Some((*first.get(a)?, *first.get(b)?))).collect();
        let mut owners: std::collections::HashMap<(u32, u32), (u32, bool)> = std::collections::HashMap::new();
        for (t, tri) in uv.triangles.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (uv.source[tri[k] as usize], uv.source[tri[(k + 1) % 3] as usize]);
                let entry = owners.entry((a.min(b), a.max(b))).or_insert((island[t], false));
                entry.1 |= entry.0 != island[t];
            }
        }
        let mut seams: Vec<(u32, u32)> = owners.into_iter().filter(|(_, (_, different))| *different).map(|((a, b), _)| (first[&a], first[&b])).collect();
        seams.sort_unstable();
        gpu.set_borders(&patches, &seams);
        let corner_uvs = uv.triangles.iter().map(|t| t.map(|i| vertex_uv[i as usize])).collect();
        Preview { normals, positions, triangles: uv.triangles.clone(), name: name.into(), uvs: corner_uvs, island, maps: Vec::new(), green_up: false, gpu, lines_only: false, centre, radius, stretch, has_patches: !patches.is_empty() }
    }

    /// The UV layout: the 0 to 1 square with every triangle, filled by island.
    fn paint_uv(&self, painter: &egui::Painter, rect: egui::Rect, stretch: bool, checkers: Option<(f32, &egui::TextureHandle)>) {
        let side = (rect.width().min(rect.height()) - 24.0).max(50.0);
        let square = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
        painter.rect_filled(square, 0.0, egui::Color32::from_gray(40));
        let at = |uv: [f32; 2]| egui::pos2(square.left() + uv[0] * side, square.bottom() - uv[1] * side);
        let mut mesh = checkers.map_or_else(egui::epaint::Mesh::default, |(_, tex)| egui::epaint::Mesh::with_texture(tex.id()));
        let mut lines = Vec::new();
        for (t, uv) in self.uvs.iter().enumerate() {
            let h = self.island[t].wrapping_mul(2_654_435_761);
            let colour = if stretch && let Some(&s) = self.stretch.get(t) {
                stretch_colour(s)
            } else {
                egui::Color32::from_rgb(90 + (h & 0x7f) as u8, 90 + ((h >> 8) & 0x7f) as u8, 90 + ((h >> 16) & 0x7f) as u8)
            };
            let p = uv.map(at);
            let base = mesh.vertices.len() as u32;
            for (k, q) in p.into_iter().enumerate() {
                // The 2 by 2 checker texture covers two cells and repeats.
                let texel = checkers.map_or(egui::epaint::WHITE_UV, |(cells, _)| egui::pos2(uv[k][0] * cells * 0.5, (1.0 - uv[k][1]) * cells * 0.5));
                mesh.vertices.push(egui::epaint::Vertex { pos: q, uv: texel, color: colour });
            }
            mesh.indices.extend([base, base + 1, base + 2]);
            // A sliver's outline turns nearly 180 degrees at a corner, and egui's miter join there spikes across the view.
            let (a, b) = (p[1] - p[0], p[2] - p[0]);
            if (a.x * b.y - a.y * b.x).abs() > 1e-2 * a.length_sq().max(b.length_sq()) {
                lines.push(egui::Shape::closed_line(p.to_vec(), egui::Stroke::new(0.5, egui::Color32::from_black_alpha(140))));
            }
        }
        painter.add(egui::Shape::mesh(mesh));
        if self.uvs.len() <= 60_000 {
            painter.extend(lines);
        }
        painter.rect_stroke(square, 0.0, egui::Stroke::new(1.0, egui::Color32::from_gray(140)), egui::StrokeKind::Outside);
    }

    /// The maps the GPU view draws `surface` with: 0 lights the normal map and multiplies the occlusion map, 2 and up show
    /// map `surface - 2` as it is, without light (1 is the smooth grey view). None without UVs or maps.
    fn gpu_maps(&self, surface: usize, key: u64) -> Option<(crate::mesh_gpu::MapLook, crate::mesh_gpu::GpuMaps)> {
        use crate::mesh_gpu::{GpuMaps, MapLook};
        if self.uvs.is_empty() || self.maps.is_empty() || surface == 1 {
            return None;
        }
        if let Some(k) = surface.checked_sub(2) {
            return Some((MapLook::Unlit, GpuMaps { key, first: Some(self.maps.get(k)?.data()), second: None }));
        }
        // No normal map: a flat one.
        let flat = crate::mesh_gpu::MapData { size: [1, 1], rgba: vec![128, 128, 255, 255] };
        let normal = self.maps.iter().find(|m| m.is("normal")).map_or(flat, MapImage::data);
        Some((MapLook::Lit { green_up: self.green_up }, GpuMaps { key, first: Some(normal), second: self.maps.iter().find(|m| m.is("occlusion")).map(MapImage::data) }))
    }
}

impl Default for MeshWorkspace {
    fn default() -> Self {
        let graph = Self::example();
        let mut editor = crate::editor::Editor::default();
        editor.mesh_mode = true;
        editor.frame_next = true;
        let cache = MeshCache::default();
        let summaries = cache.summaries.clone();
        MeshWorkspace { saved: graph.clone(), graph, editor, path: None, cache: Arc::new(Mutex::new(cache)), summaries, job: None, log: Vec::new(), written: Vec::new(), seed: 0, seed_mode: Default::default(), batch_runs: 10, udim: Default::default(), autorun: false, preview: None, show_uv: false, view: ViewOptions::default(), checker_tex: None, status: String::new(), thumbnails: Vec::new(), map_files: Vec::new(), show_map: false, map_index: 0, map_tex: None, map_zoom: 1.0, map_pan: egui::Vec2::ZERO, field_view: true, ray_scale: 1.0, ray_steps: crate::meshexport::MARCH_STEPS, ray_moving: 0, surface: 0, surface_maps: None, ray: None, wire_worker: None, ray_surface: None, ray_answered: 0, ray_look: None, ray_tex: None, ray_error: None, ray_bounds: None, handle_tool: Default::default(), handle_drag: None, ray_sent: None, ray_key: (0, None), auto_preview: false, preview_key: 0, changed_since: None, previewed_step: None, preview_slot: Default::default(), history: crate::history::History::new(&Graph::default()), yaw: 0.6, pitch: 0.35, zoom: 1.0 }
    }
}

impl MeshWorkspace {
    /// A starting graph: a mesh, a noise graph added to it, remeshed, unwrapped and baked, with its three outputs.
    pub fn example() -> Graph {
        use crate::graph::MathOp;
        let mut g = Graph::default();
        let mesh = g.add(NodeKind::LoadMesh(Default::default()), [0.0, 0.0]);
        let noise = g.add(NodeKind::NoiseGraph(Default::default()), [0.0, 140.0]);
        let add = g.add(NodeKind::Math { op: MathOp::Add, a: 0.0, b: 0.0, c: 0.5 }, [200.0, 60.0]);
        let remesh = g.add(NodeKind::Remesh { triangles: 5000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() }, [400.0, 60.0]);
        let uv = g.add(NodeKind::AutoUv(Default::default()), [600.0, 60.0]);
        let bake = g.add(NodeKind::Bake(Default::default()), [800.0, 100.0]);
        let out_mesh = g.add(NodeKind::OutMesh(Default::default()), [1000.0, 0.0]);
        let out_image = g.add(NodeKind::OutImage(Default::default()), [1000.0, 100.0]);
        g.connect(mesh, add, 0);
        g.connect(noise, add, 1);
        g.connect(add, remesh, 0);
        g.connect(remesh, uv, 0);
        g.connect(uv, bake, 0);
        g.connect(add, bake, 1);
        g.connect(uv, out_mesh, 0);
        g.connect_from(bake, 0, out_image, 0);
        g
    }

    /// The graph left at the last exit; it counts as unsaved unless it was read from a file unchanged.
    pub fn restore(&mut self, graph: Graph, path: Option<PathBuf>) {
        let saved = path.as_ref().and_then(|p| crate::portable::read_graph(p).ok());
        self.graph = graph;
        self.saved = saved.unwrap_or_else(|| self.graph.clone());
        self.path = path;
        self.history = crate::history::History::new(&self.graph);
        self.editor.frame_next = true;
    }

    /// A file dropped on the window: a mesh becomes a Load Mesh node, a noise graph a Noise Graph node, a mesh graph is
    /// opened (after asking when there are unsaved changes).
    pub fn drop_file(&mut self, path: PathBuf) {
        self.drop_file_at(path, None);
    }

    /// Like `drop_file`, with the node placed under a screen position when there is one.
    /// A Quad Mesh node for the SDF file at `path`, below the lowest node.
    pub fn add_quad_mesh(&mut self, path: PathBuf) {
        let y = self.graph.nodes.values().map(|n| n.pos[1]).fold(0.0, f32::max);
        let params = crate::sdf_quads::QuadMeshParams { file: path.to_string_lossy().into_owned(), ..Default::default() };
        self.graph.add(NodeKind::QuadMesh(params), [0.0, y + 120.0]);
    }

    pub fn drop_file_at(&mut self, path: PathBuf, screen: Option<egui::Pos2>) {
        let ext = path.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
        let at = match screen {
            Some(p) => self.editor.screen_to_graph(p),
            None => {
                // Below the lowest node, at the left, so it does not land on top of anything.
                let y = self.graph.nodes.values().map(|n| n.pos[1]).fold(0.0, f32::max);
                [0.0, y + 120.0]
            }
        };
        let text = path.to_string_lossy().into_owned();
        match ext.as_str() {
            "meshgraph" => {
                if self.may_discard()
                    && let Ok(g) = crate::portable::read_graph(&path) {
                        self.set(g, Some(path));
                    }
            }
            "noisegraph" => {
                let embedded = std::fs::read_to_string(&path).unwrap_or_default();
                self.graph.add(NodeKind::NoiseGraph(crate::meshgraph::NoiseGraphParams { file: text, embedded, ..Default::default() }), at);
            }
            "sdf" => {
                // A live Load SDF node. Beside a terrain it starts at the terrain's middle, a twentieth of its side wide.
                let mut p = crate::sdf_node::LoadSdfParams { file: text, ..Default::default() };
                let base = self.base();
                let terrain = self.graph.nodes.values().find_map(|n| match &n.kind {
                    NodeKind::LoadMesh(m) if crate::landscape_field::is_heightmap(&m.path) => crate::landscape_field::extent(&crate::meshgraph::resolve_in(&base, &m.path), m.unit_cm),
                    _ => None,
                });
                if let Some((side, z)) = terrain {
                    p.z_up = true;
                    p.snap = true;
                    p.size = side / 20.0;
                    p.offset = [side / 2.0, side / 2.0, z];
                }
                self.graph.add(NodeKind::LoadSdf(p), at);
            }
            "landscape" => {
                self.graph.add(NodeKind::LoadMesh(crate::meshgraph::LoadMeshParams { path: text, landscape: true, unit_cm: 1.0, ..Default::default() }), at);
            }
            "png" => {
                self.graph.add(NodeKind::LoadMesh(crate::meshgraph::LoadMeshParams { path: text, unit_cm: 1.0, ..Default::default() }), at);
            }
            _ if crate::meshformats::is_mesh_file(&path) => {
                self.graph.add(NodeKind::LoadMesh(crate::meshgraph::LoadMeshParams { path: text, ..Default::default() }), at);
            }
            _ => {}
        }
    }

    pub fn has_preview(&self) -> bool {
        self.preview.is_some()
    }

    /// True when the graph makes a terrain (a Load Mesh node with a heightmap): terrains are Z-up, so the views turn
    /// Z up instead of Y.
    fn terrain_up(&self) -> bool {
        self.graph.nodes.values().any(|n| !n.muted && matches!(&n.kind, NodeKind::LoadMesh(m) if crate::landscape_field::is_heightmap(&m.path)))
    }

    pub fn dirty(&self) -> bool {
        self.graph != self.saved
    }

    /// Whether no file holds the graph as it is. Unlike `dirty`, this counts a graph the last session left without a file.
    pub fn unsaved(&self) -> bool {
        self.dirty() || (!self.path.as_ref().is_some_and(|p| p.exists()) && self.graph != Self::example())
    }

    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    fn set(&mut self, graph: Graph, path: Option<PathBuf>) {
        self.editor.mesh_preview = None;
        self.previewed_step = None;
        self.saved = graph.clone();
        self.history = crate::history::History::new(&graph);
        self.graph = graph;
        self.path = path;
        self.editor.selected.clear();
        self.editor.frame_next = true;
    }

    /// A new, unsaved graph made elsewhere (the Noise graph tab's "Open as mesh graph"), unless the user keeps the one open.
    pub fn adopt(&mut self, graph: Graph) -> bool {
        if !self.may_discard() {
            return false;
        }
        self.set(graph, None);
        self.saved = Graph::default(); // nothing written yet: closing asks
        true
    }

    /// Whether replacing the graph may go ahead: nothing unsaved, or the user agrees to discard it.
    fn may_discard(&self) -> bool {
        !self.dirty()
            || rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title("Discard changes?")
                .set_description("The mesh graph has unsaved changes. Discard them?")
                .set_buttons(rfd::MessageButtons::YesNo)
                .show()
                == rfd::MessageDialogResult::Yes
    }

    /// The Position node the views show handles for: the one node selected.
    fn selected_position(&self) -> Option<crate::graph::NodeId> {
        let id = *self.editor.selected.first().filter(|_| self.editor.selected.len() == 1)?;
        matches!(self.graph.nodes.get(&id)?.kind, NodeKind::Position { .. }).then_some(id)
    }

    fn selected_place(&self) -> Option<crate::position_handle::Place> {
        crate::position_handle::Place::of(&self.graph, self.selected_position()?)
    }

    fn map_shown(&self) -> bool {
        self.show_map && !self.map_files.is_empty()
    }

    /// Whether the ray-marched field has the left half of the view.
    fn field_shown(&self) -> bool {
        let has_field = crate::meshgraph::view_source(&self.graph).is_some() || self.editor.preview.is_some();
        self.field_view && has_field && !self.map_shown() && !self.show_uv
    }

    /// The views in `rect` that show something in the field's space, for the handles. With nothing to see yet, a box of 2
    /// units round 0 stands in for the shape.
    fn handle_panes(&self, rect: egui::Rect) -> Vec<crate::position_handle::Pane> {
        if self.map_shown() || self.show_uv {
            return Vec::new();
        }
        let z_up = self.terrain_up();
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        // The rows of `turn`.
        let basis = [[cy, 0.0, sy], [sp * sy, cp, -sp * cy], [-cp * sy, sp, cp * cy]].map(|v| field_space(v, z_up));
        let pane = |rect: egui::Rect, centre: [f32; 3], radius: f32| crate::position_handle::Pane { rect, centre, radius, basis, zoom: self.zoom, z_up };
        let mut panes = Vec::new();
        let mut mesh_rect = rect;
        if self.field_shown() {
            let half = rect.width() / 2.0;
            mesh_rect.min.x += half;
            if let Some((lo, hi)) = self.ray_bounds.filter(|_| self.ray_error.is_none()) {
                let radius = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f32::max).max(1e-9) * 0.5;
                panes.push(pane(egui::Rect::from_min_size(rect.min, egui::vec2(half, rect.height())), [0, 1, 2].map(|a| 0.5 * (lo[a] + hi[a])), radius));
            }
        }
        if let Some(p) = &self.preview {
            panes.push(pane(mesh_rect, p.centre, p.radius));
        } else if !self.field_shown() {
            panes.push(pane(mesh_rect, [0.0; 3], 1.0));
        }
        panes
    }

    /// How many centimetres one unit of the field is: the first Load Mesh node's unit (100 without one), so the node
    /// settings can show lengths in metres.
    fn unit_cm(&self) -> f32 {
        self.graph.nodes.values().filter(|n| !n.muted).find_map(|n| if let NodeKind::LoadMesh(p) = &n.kind { Some(p.unit_cm) } else { None }).filter(|u| u.is_finite() && *u > 0.0).unwrap_or(100.0)
    }

    /// The folder relative paths in the graph belong to: the graph file's, or the working folder.
    pub fn base(&self) -> PathBuf {
        if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
            return dir.to_path_buf();
        }
        // An unsaved graph: next to its first mesh file, so results do not land in whatever folder the app started in.
        self.graph
            .nodes
            .values()
            .find_map(|n| match &n.kind {
                NodeKind::LoadMesh(p) if !p.path.is_empty() && p.path != "{batch}" => std::path::Path::new(&p.path).parent().map(|d| d.to_path_buf()),
                _ => None,
            })
            .filter(|d| d.is_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn undo(&mut self, redo: bool) {
        let g = if redo { self.history.redo(&self.graph) } else { self.history.undo(&self.graph) };
        if let Some(g) = g {
            self.graph = g;
            self.editor.selected.retain(|id| self.graph.nodes.contains_key(id));
        }
    }

    pub fn open_graph(&mut self, graph: Graph, path: PathBuf) {
        self.set(graph, Some(path));
    }

    /// Writes the graph, first refreshing every noise graph node's embedded copy from its file, so the mesh graph
    /// carries what it was saved with (the file stays the source of truth).
    pub fn save(&mut self, ask: bool) -> Result<(), String> {
        let path = match (&self.path, ask) {
            (Some(p), false) => p.clone(),
            _ => match crate::library::dialog(crate::library::Kind::MeshGraph, rfd::FileDialog::new().add_filter("Mesh graph", &["meshgraph"]).set_file_name("mesh.meshgraph")).save_file() {
                Some(p) => p,
                None => return Ok(()),
            },
        };
        let base = path.parent().map_or(PathBuf::from("."), |p| p.to_path_buf());
        for n in self.graph.nodes.values_mut() {
            if let NodeKind::NoiseGraph(p) = &mut n.kind
                && let Ok(text) = std::fs::read_to_string(crate::meshgraph::resolve_in(&base, &p.file)) {
                    p.embedded = text;
                }
        }
        let text = crate::portable::save_text(&self.graph.to_json(), &path);
        crate::keep_previous_version(&path, &text);
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        self.saved = self.graph.clone();
        crate::library::request_thumbnail(&path);
        self.path = Some(path);
        Ok(())
    }

    pub fn open(&mut self) -> Result<(), String> {
        let Some(path) = crate::library::dialog(crate::library::Kind::MeshGraph, rfd::FileDialog::new().add_filter("Mesh graph", &["meshgraph"])).pick_file() else { return Ok(()) };
        let g = crate::portable::read_graph(&path)?;
        self.set(g, Some(path));
        Ok(())
    }

    /// A quick look: the mesh the `step` node (the first Remesh when there is none) makes, at the triangle count it is set
    /// to, without UVs or maps. The mesh view takes it from the worker, not from a file.
    fn start_preview(&mut self, graph: Graph, step: Option<crate::graph::NodeId>, device: eframe::wgpu::Device, queue: eframe::wgpu::Queue) {
        let progress = crate::meshexport::Progress::default();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let (cache, seed, p, l, base, slot) = (self.cache.clone(), self.seed, progress.clone(), log.clone(), self.base(), self.preview_slot.clone());
        self.previewed_step = step;
        std::thread::spawn(move || {
            let mut cache = cache.lock().unwrap();
            let mut note = |s: &str| l.lock().unwrap().push(s.to_string());
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // `Some` keeps a terrain whole instead of cutting it into chunks; the largest count is no limit.
                let mesh = Runner { device: &device, queue: &queue, cache: &mut cache, base, seed, progress: p, log: &mut note, batch_file: None, max_triangles: Some(u32::MAX), tags: Default::default() }.preview_shown(&graph, step)?;
                let mut shown = Preview::from_shown(&mesh, "preview");
                if let Some(faces) = &cache.preview_faces {
                    shown.lines_only = faces.first().is_some_and(|f| f.len() == 2);
                    shown.gpu.set_faces(faces);
                }
                *slot.lock().unwrap() = Some(shown);
                Ok(vec![std::env::temp_dir().join("geode-mesh-preview.obj")])
            }));
            let _ = tx.send(result.unwrap_or_else(|_| Err("the preview crashed".into())));
        });
        crate::meshgraph::CANCEL.store(false, std::sync::atomic::Ordering::Relaxed);
        self.log.clear();
        self.written.clear();
        self.thumbnails.clear();
        self.map_files.clear();
        self.map_tex = None;
        self.job = Some(RunJob { progress, finished: Default::default(), total: 1, log, done: rx });
    }

    /// Output names a batch of `runs` runs would write to the same file: no tag that tells the runs apart.
    fn colliding_outputs(graph: &Graph, runs: usize, has_files: bool) -> Vec<String> {
        if runs < 2 {
            return Vec::new();
        }
        graph.nodes.values().filter(|n| !n.muted).filter_map(|n| match &n.kind {
            NodeKind::OutMesh(o) | NodeKind::OutImage(o) => Some(o),
            _ => None,
        }).filter(|o| !["{seed}", "{index}", "{timestamp}", "{time}"].iter().any(|t| o.name.contains(t)) && !(has_files && o.name.contains("{name}")))
            .map(|o| o.name.clone()).collect()
    }

    fn start(&mut self, graph: Graph, device: eframe::wgpu::Device, queue: eframe::wgpu::Queue, files: Vec<Option<PathBuf>>) {
        let clash = Self::colliding_outputs(&graph, files.len(), files.iter().any(|f| f.is_some()));
        if !clash.is_empty() {
            self.log.push(format!("warning: {} runs would write the same file(s) for output name(s) {}: each run overwrites the last. Put {{index}}, {{seed}} or {{timestamp}} in the name.", files.len(), clash.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")));
        }
        let progress = crate::meshexport::Progress::default();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let (cache, seed, mode, p, l) = (self.cache.clone(), self.seed, self.seed_mode, progress.clone(), log.clone());
        let base = self.base();
        let total = files.len();
        let tags = crate::meshgraph::RunTags::new(self.path.as_deref(), total);
        let finished = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fin = finished.clone();
        std::thread::spawn(move || {
            let mut cache = cache.lock().unwrap();
            let (mut written, mut failures) = (Vec::new(), Vec::new());
            let t0 = std::time::Instant::now();
            for (i, file) in files.into_iter().enumerate() {
                let label = file.as_ref().map_or(String::new(), |f| format!("[{}/{total}] {}: ", i + 1, f.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned())));
                let mut note = |s: &str| l.lock().unwrap().push(format!("{:>6.1} s  {label}{s}", t0.elapsed().as_secs_f32()));
                if mode != crate::meshexport::SeedMode::Same {
                    note(&format!("seed {}", mode.seed_for(seed, i)));
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Runner { device: &device, queue: &queue, cache: &mut cache, base: base.clone(), seed: mode.seed_for(seed, i), progress: p.clone(), log: &mut note, batch_file: file, max_triangles: None, tags: tags.run(i) }.run(&graph)));
                match result.unwrap_or_else(|_| Err("the run crashed".into())) {
                    Ok(f) => written.extend(f),
                    Err(e) => {
                        l.lock().unwrap().push(format!("{label}FAILED: {e}"));
                        failures.push(e);
                    }
                }
                fin.store(i + 1, std::sync::atomic::Ordering::Relaxed);
            }
            let _ = tx.send(if failures.is_empty() { Ok(written) } else { Err(format!("{} of {total} run(s) failed: {}", failures.len(), failures[0])) });
        });
        crate::meshgraph::CANCEL.store(false, std::sync::atomic::Ordering::Relaxed);
        self.log.clear();
        self.written.clear();
        self.job = Some(RunJob { progress, finished, total, log, done: rx });
    }
}

impl crate::App {
    /// The mesh graph as a run should see it: a Noise Graph node that names the noise graph open in the Noise graph tab
    /// uses that graph as it is on screen, saved or not, so the noise can be tuned and the result previewed straight away.
    fn graph_for_run(&self) -> Graph {
        let mut g = self.mesh_ws.graph.clone();
        if let Some(open) = &self.path {
            let base = self.mesh_ws.base();
            let same = |a: &std::path::Path, b: &std::path::Path| a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y);
            let text = self.graph.to_json();
            for n in g.nodes.values_mut() {
                if let NodeKind::NoiseGraph(p) = &mut n.kind
                    && !p.detached && !p.file.is_empty() && same(&crate::meshgraph::resolve_in(&base, &p.file), open) {
                        p.embedded = text.clone();
                        p.detached = true;
                    }
            }
        }
        g
    }

    /// Saves the mesh graph, and nothing else. A noise graph it uses that has unsaved changes in the Noise graph tab
    /// is left alone (the embedded copy is the file on disk); the status says so.
    pub(crate) fn save_mesh_graph(&mut self, ask: bool) {
        let unsaved_open = self.path.as_ref().filter(|open| {
            let base = self.mesh_ws.base();
            let same = |a: &std::path::Path, b: &std::path::Path| a == b || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y);
            self.graph != self.saved && self.mesh_ws.graph.nodes.values().any(|n| matches!(&n.kind, NodeKind::NoiseGraph(p) if !p.file.is_empty() && same(&crate::meshgraph::resolve_in(&base, &p.file), open)))
        }).cloned();
        match self.mesh_ws.save(ask) {
            Ok(()) => {
                if let Some(p) = &self.mesh_ws.path.clone().filter(|_| !self.mesh_ws.dirty()) {
                    self.mesh_ws.status = match unsaved_open {
                        Some(n) => format!("Saved the mesh graph {}. It uses {}, which has unsaved changes in the Noise graph tab", p.display(), n.display()),
                        None => format!("Saved the mesh graph {}", p.display()),
                    };
                }
            }
            Err(e) => self.mesh_ws.status = e,
        }
    }

    /// The tab strip with the menus on its left and the app-wide buttons on its right, and an outline in the selected tab's colour around everything below it.
    pub(crate) fn workspace_tabs(&mut self, ui: &mut egui::Ui) {
        const TAB_CORNER: u8 = 7;
        let mut selected_span = None;
        let frame = egui::Frame::NONE.fill(ui.visuals().panel_fill).inner_margin(egui::Margin { left: 8, right: 8, top: 4, bottom: 0 });
        egui::Panel::top("workspace tabs").frame(frame).show_separator_line(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.horizontal(|ui| {
                self.menus(ui);
                ui.add_space(8.0);
                for workspace in Workspace::ALL {
                    let is_selected = self.workspace == workspace;
                    let color = workspace.color();
                    let text_color = if is_selected { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
                    let galley = ui.painter().layout_no_wrap(workspace.label().to_string(), egui::FontId::proportional(14.0), text_color);
                    let (rect, response) = ui.allocate_exact_size(galley.size() + egui::vec2(28.0 + 22.0, 10.0), egui::Sense::click());
                    let (fill, stroke) = if is_selected {
                        (ui.visuals().panel_fill, egui::Stroke::new(2.0, color))
                    } else if response.hovered() {
                        (color.gamma_multiply(0.18), egui::Stroke::new(1.0, color.gamma_multiply(0.8)))
                    } else {
                        (ui.visuals().faint_bg_color, egui::Stroke::new(1.0, color.gamma_multiply(0.45)))
                    };
                    let corners = egui::CornerRadius { nw: TAB_CORNER, ne: TAB_CORNER, sw: 0, se: 0 };
                    if is_selected {
                        // No bottom edge: the tab opens into the outlined contents below it.
                        ui.painter().rect_filled(rect, corners, fill);
                        let edge = rect.shrink(stroke.width * 0.5);
                        let r = TAB_CORNER as f32;
                        let mut points = vec![edge.left_bottom()];
                        points.extend((0..=8).map(|i| {
                            let a = std::f32::consts::PI * (1.0 + i as f32 / 16.0);
                            egui::pos2(edge.left() + r + r * a.cos(), edge.top() + r + r * a.sin())
                        }));
                        points.extend((0..=8).map(|i| {
                            let a = std::f32::consts::PI * (1.5 + i as f32 / 16.0);
                            egui::pos2(edge.right() - r + r * a.cos(), edge.top() + r + r * a.sin())
                        }));
                        points.push(edge.right_bottom());
                        ui.painter().add(egui::Shape::line(points, stroke));
                    } else {
                        ui.painter().rect(rect, corners, fill, stroke, egui::StrokeKind::Inside);
                    }
                    egui_extras::install_image_loaders(ui.ctx());
                    crate::icons::image(workspace.icon(), 16.0, if is_selected { color } else { color.gamma_multiply(0.8) }).paint_at(ui, egui::Rect::from_center_size(egui::pos2(rect.left() + 18.0, rect.center().y), egui::vec2(16.0, 16.0)));
                    ui.painter().galley(egui::pos2(rect.left() + 32.0, rect.center().y - galley.size().y * 0.5), galley, text_color);
                    if is_selected {
                        selected_span = Some((rect.left() + 1.0, rect.right() - 1.0));
                    } else if response.clicked() {
                        self.workspace = workspace;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.global_buttons(ui));
            });
        });
        // Drawn on its own layer so it covers whatever the workspace shows, and open under the selected tab so the tab
        // and its contents read as one piece.
        let content = ui.available_rect_before_wrap().shrink(1.0);
        let layer = egui::LayerId::new(egui::Order::Background, egui::Id::unique("workspace outline"));
        let stroke = egui::Stroke::new(2.0, self.workspace.color());
        let (gap_left, gap_right) = selected_span.unwrap_or((content.left(), content.left()));
        ui.ctx().layer_painter(layer).add(egui::Shape::line(
            vec![
                egui::pos2(gap_right, content.top()),
                content.right_top(),
                content.right_bottom(),
                content.left_bottom(),
                content.left_top(),
                egui::pos2(gap_left, content.top()),
            ],
            stroke,
        ));
    }

    /// A new mesh graph (the example), once unsaved changes may go.
    pub(crate) fn new_mesh_graph(&mut self) {
        if self.mesh_ws.may_discard() {
            self.mesh_ws.set(MeshWorkspace::example(), None);
        }
    }

    /// Opens a mesh graph the user picks, once unsaved changes may go.
    pub(crate) fn open_mesh_graph(&mut self) {
        if self.mesh_ws.may_discard()
            && let Err(e) = self.mesh_ws.open() {
                self.mesh_ws.status = e;
            }
    }

    /// The File and Edit menus while the Mesh graph tab is shown: they act on the mesh graph.
    pub(crate) fn mesh_menus(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("File", |ui| {
            if crate::icons::menu_item(ui, "new", "New mesh graph", "Ctrl+N").clicked() {
                self.new_mesh_graph();
            }
            if crate::icons::menu_item(ui, "open", "Open…", "Ctrl+O").clicked() {
                self.open_mesh_graph();
            }
            if crate::icons::menu_item(ui, "save", "Save", "Ctrl+S").clicked() {
                self.save_mesh_graph(false);
            }
            if crate::icons::menu_item(ui, "save_as", "Save As…", "Ctrl+Shift+S").clicked() {
                self.save_mesh_graph(true);
            }
        });
        ui.menu_button("Edit", |ui| {
            if crate::icons::menu_item_enabled(ui, "undo", "Undo", "Ctrl+Z", self.mesh_ws.history.can_undo()).clicked() {
                self.mesh_ws.undo(false);
            }
            if crate::icons::menu_item_enabled(ui, "redo", "Redo", "Ctrl+Y", self.mesh_ws.history.can_redo()).clicked() {
                self.mesh_ws.undo(true);
            }
            ui.separator();
            if crate::icons::menu_item(ui, "arrange", "Arrange nodes", "").on_hover_text("Lay the graph out in columns, inputs on the left").clicked() {
                crate::editor::arrange(&mut self.mesh_ws.graph);
                self.mesh_ws.editor.frame_next = true;
            }
            if crate::icons::menu_item(ui, "settings", "Preferences…", "").clicked() {
                self.prefs_open = true;
                ui.close();
            }
        });
    }

    /// The Mesh graph tab's button bar.
    pub(crate) fn mesh_toolbar(&mut self, ui: &mut egui::Ui) {
        let (can_undo, can_redo) = (self.mesh_ws.history.can_undo(), self.mesh_ws.history.can_redo());
        let mut file = None;
        let mut undo = None;
        let mut view = self.mesh_ws.view;
        let (has_uv, has_patches) = self.mesh_ws.preview.as_ref().map_or((false, false), |p| (!p.uvs.is_empty(), p.has_patches));
        let mut colour = self.mesh_ws.editor.colour_preview;
        let (mut scale, mut steps) = (self.mesh_ws.ray_scale, self.mesh_ws.ray_steps);
        let (pv, mesh_ws) = (&mut self.pv, &mut self.mesh_ws);
        crate::toolbar::bar(ui, "mesh toolbar", |ui| {
            file = crate::toolbar::file_buttons(ui, "mesh graph");
            ui.separator();
            undo = crate::toolbar::undo_buttons(ui, can_undo, can_redo);
            ui.separator();
            crate::tone::label(ui, &mesh_ws.status);
            mesh_ws.activity(ui);
        }, |ui| {
            crate::props::look_button(ui, pv, true, None);
            crate::toolbar::quality_button(ui, &mut scale, &mut steps, None);
            crate::toolbar::view_button(ui, &mut view, has_uv, has_patches);
            if crate::icons::button(ui, "wireframe", "Wireframe", Some(view.wireframe), true)
                .on_hover_text("Wireframe: the mesh's edges over it, in grey shading. A graph with a Quad Mesh node or quad output shows quads without their diagonals. More view options (borders, stretch, checkers) are in the button beside it.")
                .clicked()
            {
                view.wireframe = !view.wireframe;
            }
            if crate::icons::button(ui, "paint", "Colour preview", Some(colour), true)
                .on_hover_text("What a field node's eye does. Off: the field view draws that node's own shape. On: it colours the final surface by that node's value (blue 0, green 0.5, red 1).")
                .clicked()
            {
                colour = !colour;
            }
        });
        (self.mesh_ws.ray_scale, self.mesh_ws.ray_steps) = (scale, steps);
        self.mesh_ws.view = view;
        self.mesh_ws.editor.colour_preview = colour;
        match file {
            Some(crate::toolbar::FileAction::New) => self.new_mesh_graph(),
            Some(crate::toolbar::FileAction::Open) => self.open_mesh_graph(),
            Some(crate::toolbar::FileAction::Save) => self.save_mesh_graph(false),
            Some(crate::toolbar::FileAction::SaveAs) => self.save_mesh_graph(true),
            None => {}
        }
        if let Some(redo) = undo {
            self.mesh_ws.undo(redo);
        }
    }

    /// Lets the pointer drag the handles of the selected Position node; true while it does, so the view stays still.
    fn position_handles(&mut self, ui: &egui::Ui, rect: egui::Rect, resp: &egui::Response) -> bool {
        use crate::position_handle::{Drag, Tool, hit};
        let ws = &mut self.mesh_ws;
        let (Some(id), Some(place)) = (ws.selected_position(), ws.selected_place()) else {
            ws.handle_drag = None;
            return false;
        };
        if resp.hovered() && !ui.ctx().egui_wants_keyboard_input() {
            for (action, tool) in [(Action::ToolMove, Tool::Move), (Action::ToolRotate, Tool::Rotate), (Action::ToolScale, Tool::Scale)] {
                if ui.input(|i| crate::keymap::pressed(i, action)) {
                    ws.handle_tool = tool;
                }
            }
        }
        if resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(from) = ui.input(|i| i.pointer.press_origin())
        {
            let tool = ws.handle_tool;
            ws.handle_drag = ws.handle_panes(rect).iter().find_map(|pane| Drag::start(&ws.graph, id, pane, tool, hit(pane, &place, tool, from)?, from));
        }
        let Some(drag) = ws.handle_drag else { return false };
        if let (Some(p), Some(node)) = (resp.interact_pointer_pos(), ws.graph.nodes.get_mut(&id)) {
            drag.apply(&mut node.kind, p);
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            ws.handle_drag = None;
        }
        true
    }

    /// Move, Rotate and Scale for the handles, under the view's first line of text.
    fn handle_buttons(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        use crate::position_handle::Tool;
        let at = egui::Rect::from_min_size(rect.left_top() + egui::vec2(8.0, 40.0), egui::vec2(200.0, 26.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
            ui.horizontal(|ui| {
                for (tool, name, icon, action) in [(Tool::Move, "Move", "move", Action::ToolMove), (Tool::Rotate, "Rotate", "rotate", Action::ToolRotate), (Tool::Scale, "Scale", "scale", Action::ToolScale)] {
                    let key = crate::keymap::text(action);
                    let shown = key.split(" / ").next().unwrap_or_default();
                    if crate::icons::key_button(ui, icon, name, shown, self.mesh_ws.handle_tool == tool).on_hover_text(format!("{name} the selected Position node ({key}, with the pointer over the view)")).clicked() {
                        self.mesh_ws.handle_tool = tool;
                    }
                }
            });
        });
    }

    pub(crate) fn mesh_workspace_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // The worker's progress and result.
        let mut finished = None;
        if let Some(job) = &self.mesh_ws.job {
            let lines = job.log.lock().unwrap().clone();
            self.mesh_ws.log = lines;
            match job.done.try_recv() {
                Ok(r) => finished = Some(r),
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
                Err(mpsc::TryRecvError::Disconnected) => finished = Some(Err("the run stopped unexpectedly".into())),
            }
        }
        if let Some(r) = finished {
            self.mesh_ws.job = None;
            match r {
                Ok(files) if files.len() == 1 && files[0].file_name().is_some_and(|n| n == "geode-mesh-preview.obj") => {
                    self.mesh_ws.status = "Mesh graph preview ready (nothing written to your folders)".into();
                    self.mesh_ws.preview = self.mesh_ws.preview_slot.lock().unwrap().take();
                    // A patch layout is only lines, so they are switched on.
                    self.mesh_ws.view.wireframe |= self.mesh_ws.preview.as_ref().is_some_and(|p| p.lines_only);
                }
                Ok(files) => {
                    self.mesh_ws.status = format!("Mesh graph: {} file(s) written", files.len());
                    // What the run made, as it is in memory (with the borders between patches and between islands), else the file.
                    let mesh_file = files.iter().find(|f| f.extension().is_some_and(|e| e == "obj" || e == "ply" || e == "glb"));
                    let (shown, faces) = {
                        let mut cache = self.mesh_ws.cache.lock().unwrap();
                        (cache.last_shown.take(), cache.preview_faces.take())
                    };
                    let name = mesh_file.and_then(|f| f.file_name()).map_or("mesh".to_string(), |n| n.to_string_lossy().into_owned());
                    self.mesh_ws.preview = match shown {
                        Some(shown) => {
                            let preview = Preview::from_shown(&shown, &name);
                            // In the shown mesh's own vertices (a UV mesh's are cut at island borders).
                            if let Some(faces) = faces {
                                preview.gpu.set_faces(&faces);
                            }
                            Some(preview)
                        }
                        None => mesh_file.and_then(|f| Preview::load(f).ok()),
                    };
                    self.mesh_ws.map_files = files.iter().filter(|f| f.extension().is_some_and(|e| e == "png")).take(8).cloned().collect();
                    self.mesh_ws.surface = 0;
                    self.mesh_ws.surface_maps = None;
                    self.mesh_ws.map_tex = None;
                    self.mesh_ws.map_index = 0;
                    if let Some(p) = &mut self.mesh_ws.preview {
                        p.maps = self.mesh_ws.map_files.iter().filter_map(|f| MapImage::load(f)).collect();
                        p.green_up = self.mesh_ws.graph.nodes.values().any(|n| matches!(&n.kind, NodeKind::Bake(b) if b.green_up));
                    }
                    self.mesh_ws.thumbnails = files
                        .iter()
                        .filter(|f| f.extension().is_some_and(|e| e == "png"))
                        .take(8)
                        .filter_map(|f| {
                            let img = image::open(f).ok()?.thumbnail(256, 256).to_rgba8();
                            let size = [img.width() as usize, img.height() as usize];
                            let tex = ctx.load_texture(f.to_string_lossy(), egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), egui::TextureOptions::LINEAR);
                            Some((f.file_stem().map_or(String::new(), |s| s.to_string_lossy().into_owned()), tex))
                        })
                        .collect();
                    self.mesh_ws.written = files;
                }
                Err(e) => {
                    self.mesh_ws.log.push(format!("FAILED: {e}"));
                    self.mesh_ws.status = format!("Mesh graph failed: {e}");
                }
            }
        }
        if self.mesh_ws.autorun && !self.mesh_ws.running() {
            self.mesh_ws.autorun = false;
            let (d, q, g) = (self.rs.device.clone(), self.rs.queue.clone(), self.graph_for_run());
            self.mesh_ws.start(g, d, q, vec![None]);
        }
        let base = self.mesh_ws.base();
        crate::meshgraph_ui::set_base(base.clone());
        // A noise graph file that was just chosen gets its embedded copy right away.
        for (id, n) in self.mesh_ws.graph.nodes.iter_mut() {
            if let NodeKind::NoiseGraph(p) = &mut n.kind
                && p.embedded.is_empty() && !p.file.is_empty()
                    && let Ok(text) = std::fs::read_to_string(crate::meshgraph::resolve_in(&base, &p.file)) {
                        // Not a change the user made: the saved copy gets it too, so the graph does not look edited.
                        if let Some(NodeKind::NoiseGraph(saved)) = self.mesh_ws.saved.nodes.get_mut(id).map(|n| &mut n.kind)
                            && saved.file == p.file && saved.embedded.is_empty() {
                                saved.embedded = text.clone();
                            }
                        p.embedded = text;
                    }
        }
        // Auto preview: when what the preview is made from has been still for a moment, make it again.
        if self.mesh_ws.auto_preview && !self.mesh_ws.running() {
            use std::hash::{Hash, Hasher};
            let g = self.graph_for_run();
            let mut h = std::collections::hash_map::DefaultHasher::new();
            g.to_json().hash(&mut h);
            self.mesh_ws.seed.hash(&mut h);
            shapes_stamp(&g).hash(&mut h);
            self.mesh_ws.editor.mesh_preview.hash(&mut h);
            let key = h.finish();
            if key != self.mesh_ws.preview_key {
                let since = *self.mesh_ws.changed_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() > std::time::Duration::from_millis(1000) && !ui.input(|i| i.pointer.any_down()) {
                    self.mesh_ws.preview_key = key;
                    self.mesh_ws.changed_since = None;
                    let (d, q) = (self.rs.device.clone(), self.rs.queue.clone());
                    let step = self.mesh_ws.editor.mesh_preview;
                    self.mesh_ws.start_preview(g, step, d, q);
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(300));
                }
            } else {
                self.mesh_ws.changed_since = None;
            }
        }
        // The eye on a Remesh, Subdivide or Displace node was clicked: make that step's mesh and show it.
        if self.mesh_ws.editor.mesh_preview != self.mesh_ws.previewed_step && !self.mesh_ws.running() {
            let step = self.mesh_ws.editor.mesh_preview;
            if step.is_some() {
                let (d, q, g) = (self.rs.device.clone(), self.rs.queue.clone(), self.graph_for_run());
                self.mesh_ws.start_preview(g, step, d, q);
            } else {
                self.mesh_ws.previewed_step = None;
            }
        }
        // Ctrl+Z and Ctrl+Y (or Ctrl+Shift+Z) act on this graph here, unless a text field has the keyboard.
        if !ctx.egui_wants_keyboard_input() {
            let (undo, redo) = ui.input(|i| (crate::keymap::pressed(i, Action::Undo), crate::keymap::pressed(i, Action::Redo)));
            if redo {
                self.mesh_ws.undo(true);
            } else if undo {
                self.mesh_ws.undo(false);
            }
        }
        // New, open and save act on this graph here.
        let (save_as, save, open, new) = ui.input(|i| (crate::keymap::pressed(i, Action::SaveAs), crate::keymap::pressed(i, Action::Save), crate::keymap::pressed(i, Action::Open), crate::keymap::pressed(i, Action::New)));
        if save_as {
            self.save_mesh_graph(true);
        } else if save {
            self.save_mesh_graph(false);
        } else if open {
            self.open_mesh_graph();
        } else if new {
            self.new_mesh_graph();
        }
        egui::Panel::right("mesh props").default_size(340.0).show(ui, |ui| {
            ui.weak(match (&self.mesh_ws.path, self.mesh_ws.dirty()) {
                (Some(p), true) => format!("{} (unsaved changes)", p.display()),
                (Some(p), false) => p.display().to_string(),
                (None, _) => "unsaved mesh graph".into(),
            });
            ui.separator();
            ui.horizontal(|ui| {
                let running = self.mesh_ws.running();
                if crate::icons::tinted_button(ui, "play", "Run", None, !running, Some(egui::Color32::from_rgb(110, 200, 120))).on_hover_text("Runs every Remesh, Auto UVs and Bake that feeds an output node and writes the files.").clicked() {
                    let (d, q, g) = (self.rs.device.clone(), self.rs.queue.clone(), self.graph_for_run());
                    self.mesh_ws.start(g, d, q, vec![None]);
                }
                if crate::icons::tinted_button(ui, "run_files", "Run on files…", None, !running, Some(egui::Color32::from_rgb(110, 200, 120))).on_hover_text("Runs the graph once for each mesh file you pick: a Load Mesh node whose path is {batch} reads that file, and {name} in an output name becomes its name. Other smart tags: {seed}, {index}, {timestamp}, {date}, {time}, {graph}, {count}.").clicked()
                    && let Some(files) = rfd::FileDialog::new().add_filter("Mesh", &["obj", "ply", "stl", "gltf", "glb", "fbx", "sdf"]).pick_files() {
                        let (d, q, g) = (self.rs.device.clone(), self.rs.queue.clone(), self.graph_for_run());
                        self.mesh_ws.start(g, d, q, files.into_iter().map(Some).collect());
                    }
                if crate::icons::tinted_button(ui, "batch", &format!("Run × {}", self.mesh_ws.batch_runs), None, !running, Some(egui::Color32::from_rgb(110, 200, 120))).on_hover_text("Runs the graph this many times with no input meshes: the seed changes from run to run (see the seed mode), so one procedural graph makes many different shapes. Put {seed} or {index} in the output names, or each run overwrites the last.").clicked() {
                    let (d, q, g) = (self.rs.device.clone(), self.rs.queue.clone(), self.graph_for_run());
                    let n = self.mesh_ws.batch_runs.max(1) as usize;
                    self.mesh_ws.start(g, d, q, vec![None; n]);
                }
                if crate::icons::button(ui, "udim", "UDIM pack…", None, true).on_hover_text("After a batch: packs many meshes and their maps into one UDIM tileset with one combined mesh.").clicked() {
                    self.mesh_ws.udim.open = true;
                }
                if crate::icons::tinted_button(ui, "stop", "Cancel", None, running, Some(egui::Color32::from_rgb(230, 110, 100))).on_hover_text("Stops the run before its next node (a node that is already working finishes first).").clicked() {
                    crate::meshgraph::CANCEL.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            });
            ui.horizontal(|ui| {
                ui.add(crate::numexpr::drag(&mut self.mesh_ws.seed).prefix("seed "));
                ui.add(crate::numexpr::drag(&mut self.mesh_ws.batch_runs).range(1..=10_000).prefix("runs ")).on_hover_text("How many times Run × makes the graph");
                egui::ComboBox::from_id_salt("batch seed mode").selected_text(match self.mesh_ws.seed_mode {
                    crate::meshexport::SeedMode::Same => "same seed",
                    crate::meshexport::SeedMode::Increment => "seed + 1 each",
                    crate::meshexport::SeedMode::Random => "random each",
                }).show_ui(ui, |ui| {
                    use crate::meshexport::SeedMode::*;
                    ui.selectable_value(&mut self.mesh_ws.seed_mode, Same, "Same seed");
                    ui.selectable_value(&mut self.mesh_ws.seed_mode, Increment, "Seed + 1 each").on_hover_text("Run on files: the first mesh uses the seed, the next one seed + 1, and so on.");
                    ui.selectable_value(&mut self.mesh_ws.seed_mode, Random, "Random each").on_hover_text("Run on files: a different seed per mesh, repeatable from the seed.");
                });
            });
            self.mesh_ws.udim.window(ui.ctx());
            ui.checkbox(&mut self.mesh_ws.field_view, "Field view (ray marched, beside the mesh)").on_hover_text("Draws a field directly on the GPU, without making a mesh: the previewed node, else what a Remesh, Bake or Displace node reads: it follows the graph as you edit it and turns with the mesh view.");
            ui.checkbox(&mut self.mesh_ws.auto_preview, "Preview again after changes").on_hover_text("A second after the graph, or the noise graph open in the Noise tab, stops changing, the mesh of the step with its eye switched on (the first Remesh without one) is made again.");
            if let Some(job) = &self.mesh_ws.job {
                let p = job.progress.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
                ui.add(egui::ProgressBar::new(p).show_percentage());
                // A batch: the files done plus the share of the current one, as a fraction of all of them (an estimate: files differ in size).
                if job.total > 1 {
                    let done = job.finished.load(std::sync::atomic::Ordering::Relaxed);
                    let all = ((done as f32 + p) / job.total as f32).min(1.0);
                    ui.add(egui::ProgressBar::new(all).fill(egui::Color32::from_rgb(220, 175, 40)).text(format!("batch: file {} of {}  ({:.0}%)", (done + 1).min(job.total), job.total, all * 100.0)));
                }
            }
            egui::CollapsingHeader::new("Log").default_open(true).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(140.0).stick_to_bottom(true).show(ui, |ui| {
                    for l in &self.mesh_ws.log {
                        crate::tone::label(ui, l);
                    }
                });
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let sel: Vec<_> = self.mesh_ws.editor.selected.iter().copied().collect();
                match sel.as_slice() {
                    [id] if self.mesh_ws.graph.nodes.contains_key(id) => {
                        let names = self.mesh_ws.graph.declared_names();
                        let node = self.mesh_ws.graph.nodes.get_mut(id).unwrap();
                        ui.heading(crate::editor::title(&node.kind));
                        let mut label = node.label.clone().unwrap_or_default();
                        if ui.add(egui::TextEdit::singleline(&mut label).hint_text("Label (shown on the node)").desired_width(f32::INFINITY)).changed() {
                            node.label = Some(label).filter(|l| !l.is_empty());
                        }
                        crate::meshgraph_ui::set_unit_cm(Some(self.mesh_ws.unit_cm()));
                        let node = self.mesh_ws.graph.nodes.get_mut(id).unwrap();
                        crate::node_props(ui, &mut node.kind, &mut node.pins, &names);
                        crate::meshgraph_ui::set_unit_cm(None);
                        crate::props::mesh_cache_props(ui, &mut self.mesh_ws.graph, *id);
                    }
                    [] => _ = ui.weak("Select a node to edit it. Double-click a Noise Graph node to open that graph in the Noise graph tab."),
                    _ => {
                        let names = self.mesh_ws.graph.declared_names();
                        crate::meshgraph_ui::set_unit_cm(Some(self.mesh_ws.unit_cm()));
                        crate::props::multi_node_props(ui, &mut self.mesh_ws.graph, &sel, &names, true);
                        crate::meshgraph_ui::set_unit_cm(None);
                    }
                }
            });
        });
        self.mesh_ws.graph.prune_edges();
        let settled = !ui.input(|i| i.pointer.any_down());
        self.mesh_ws.history.commit(&self.mesh_ws.graph, settled);
        // The ranges of the float and vector wires are sampled by a worker thread.
        if self.prefs.wire_labels {
            let graph = self.graph_for_run();
            let base = self.mesh_ws.path.as_ref().and_then(|p| p.parent()).map_or(PathBuf::from("."), |p| p.to_path_buf());
            let worker = self.mesh_ws.wire_worker.get_or_insert_with(|| WireWorker::spawn(self.rs.device.clone(), self.rs.queue.clone()));
            worker.update(&ctx, &graph, base, self.mesh_ws.seed);
        }
        egui::Panel::bottom("mesh graph editor").resizable(true).default_size(330.0).show(ui, |ui| {
            let before = self.mesh_ws.editor.preview;
            // Wire labels: what the last run made on mesh and image wires.
            if !self.prefs.wire_labels {
                self.mesh_ws.editor.wire_labels.clear();
            } else if let Ok(summaries) = self.mesh_ws.summaries.lock() {
                let g = &self.mesh_ws.graph;
                self.mesh_ws.editor.wire_labels = g
                    .edges
                    .iter()
                    .filter(|e| matches!(g.output_type_at(e.from, e.from_port), crate::graph::PortType::Mesh | crate::graph::PortType::Image))
                    .map(|e| ((e.from, e.from_port), summaries.get(&(e.from, e.from_port)).cloned().unwrap_or_else(|| "n/a".into())))
                    .collect();
                if let Some(worker) = &self.mesh_ws.wire_worker {
                    self.mesh_ws.editor.wire_labels.extend(worker.labels.iter().map(|(wire, text)| (*wire, text.clone())));
                }
            }
            let _p = crate::profile::scope("mesh: node editor");
            self.mesh_ws.editor.show(ui, &mut self.mesh_ws.graph, &Default::default());
            // The eye shows in the field view, so switching one on shows that.
            if self.mesh_ws.editor.preview.is_some() && self.mesh_ws.editor.preview != before {
                self.mesh_ws.field_view = true;
            }
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            crate::library::set_view_rect(rect);
            let resp = ui.interact(rect, ui.scope_id().with("mesh preview"), egui::Sense::click_and_drag());
            let d = resp.drag_delta();
            let map_view = self.mesh_ws.show_map && !self.mesh_ws.map_files.is_empty();
            if map_view {
                self.mesh_ws.map_pan += d;
                if resp.hovered() {
                    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                    self.mesh_ws.map_zoom = (self.mesh_ws.map_zoom * (1.0 + scroll * 0.002)).clamp(0.1, 32.0);
                }
                if resp.double_clicked() {
                    (self.mesh_ws.map_zoom, self.mesh_ws.map_pan) = (1.0, egui::Vec2::ZERO);
                }
            } else {
                let d = if self.position_handles(ui, rect, &resp) { egui::Vec2::ZERO } else { d };
                // The mesh view's yaw turns the shape where the other tabs' turns the eye: the opposite sign drags the same way.
                self.mesh_ws.yaw += d.x * 0.01;
                self.mesh_ws.pitch = (self.mesh_ws.pitch + d.y * 0.01).clamp(-1.5, 1.5);
                if resp.hovered() {
                    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                    self.mesh_ws.zoom = (self.mesh_ws.zoom * (1.0 + scroll * 0.002)).clamp(0.2, 8.0);
                }
                if resp.double_clicked() {
                    (self.mesh_ws.yaw, self.mesh_ws.pitch, self.mesh_ws.zoom) = (0.6, 0.35, 1.0);
                }
            }
            let painter = ui.painter_at(rect);
            let shading = self.pv.shading();
            if map_view || self.mesh_ws.show_uv {
                painter.rect_filled(rect, 0.0, egui::Color32::from_gray(28));
            } else {
                shading.paint_sky(&painter, rect);
            }
            let view_rect = rect;
            // The selected map at full size, loaded on first use.
            if map_view {
                let i = self.mesh_ws.map_index.min(self.mesh_ws.map_files.len() - 1);
                if self.mesh_ws.map_tex.as_ref().map(|(k, _)| *k) != Some(i) {
                    let path = self.mesh_ws.map_files[i].clone();
                    self.mesh_ws.map_tex = image::open(&path).ok().map(|img| {
                        let img = if img.width().max(img.height()) > 4096 { img.thumbnail(4096, 4096) } else { img }.to_rgba8();
                        let size = [img.width() as usize, img.height() as usize];
                        (i, ctx.load_texture(path.to_string_lossy(), egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), egui::TextureOptions::NEAREST))
                    });
                }
                if let Some((_, tex)) = &self.mesh_ws.map_tex {
                    let side = (view_rect.width().min(view_rect.height()) - 16.0).max(50.0) * self.mesh_ws.map_zoom;
                    let img = egui::Rect::from_center_size(view_rect.center() + self.mesh_ws.map_pan, egui::vec2(side, side));
                    let clipped = ui.painter_at(view_rect);
                    clipped.image(tex.id(), img, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                    let name = self.mesh_ws.map_files[i].file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
                    painter.text(rect.left_top() + egui::vec2(8.0, 6.0), egui::Align2::LEFT_TOP, format!("{name} ({}x{}). Zoom {:.0}%. Drag to pan, scroll to zoom, double-click to fit.", tex.size()[0], tex.size()[1], self.mesh_ws.map_zoom * 100.0), egui::FontId::proportional(12.0), egui::Color32::from_gray(160));
                } else {
                    painter.text(view_rect.center(), egui::Align2::CENTER_CENTER, "Could not read this map", egui::FontId::proportional(14.0), egui::Color32::from_gray(150));
                }
            }
            // The ray-marched field, to the left of the software view.
            // The field view draws the field a Remesh, Bake or Displace node reads, or the node previewed (`view_source`).
            let show_field = self.mesh_ws.field_shown();
            // Made here and not where the pointer is read, so that the handles are drawn where this frame's view is.
            let handles = self.mesh_ws.selected_place().map(|place| (place, self.mesh_ws.handle_panes(rect)));
            let grid = |over: egui::Rect, strength: f32| {
                if let Some((place, panes)) = &handles {
                    for pane in panes.iter().filter(|p| p.rect == over) {
                        crate::position_handle::draw_grid(&painter, pane, place, strength);
                    }
                }
            };
            let mut view_rect = view_rect;
            if show_field {
                let halves = view_rect.width() / 2.0;
                let field_rect = egui::Rect::from_min_size(view_rect.min, egui::vec2(halves, view_rect.height()));
                view_rect.min.x += halves;
                // The pane's pixels at the chosen resolution (coarser while it turns), the longer side at most 1280: the whole
                // picture is one compute pass, which a heavy field must finish before the driver gives up on it.
                let ws = &mut self.mesh_ws;
                let moved = (u64::from((ws.yaw * 100.0) as i32 as u32) << 40) ^ (u64::from((ws.pitch * 100.0) as i32 as u32) << 20) ^ u64::from((ws.zoom * 100.0) as i32 as u32);
                let scale = crate::view::drag_scale(&ctx, ws.ray_scale, self.prefs.fast_drag, moved, &mut ws.ray_moving);
                let ppp = ctx.pixels_per_point();
                let fit = (1280.0 / (ppp * halves.max(view_rect.height()))).min(1.0) * ppp * scale;
                let side = [halves, view_rect.height()].map(|d| ((d * fit) as u32 / 8 * 8).max(64));
                if self.mesh_ws.ray.is_none() {
                    self.mesh_ws.ray = Some(RayWorker::spawn(self.rs.device.clone(), self.rs.queue.clone()));
                }
                // What the picture is made from: the graph as a run would see it, and the seed.
                let graph = self.graph_for_run();
                let key = {
                    use std::hash::{Hash, Hasher};
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    graph.to_json().hash(&mut h);
                    self.mesh_ws.seed.hash(&mut h);
                    shapes_stamp(&graph).hash(&mut h);
                    self.mesh_ws.editor.preview.hash(&mut h);
                    self.mesh_ws.editor.colour_preview.hash(&mut h);
                    h.finish()
                };
                let ws = &mut self.mesh_ws;
                if key != ws.ray_key.0 {
                    ws.ray_key = (key, Some(std::time::Instant::now()));
                }
                // A changed graph is drawn again once it has been still for a moment (compiling takes a while); a new
                // view or size is drawn at once.
                let settled = ws.ray_key.1.is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(400));
                let z_up = ws.terrain_up();
                let quant = [(ws.yaw * 100.0) as i32, (ws.pitch * 100.0) as i32, (ws.zoom * 100.0) as i32, ws.ray_steps as i32];
                let first = ws.ray_sent.is_none();
                let changed = ws.ray_sent.is_none_or(|(k, v, s)| k != ws.ray_key.0 || v != quant || s != side);
                if changed && (settled || first) && !ui.input(|i| i.pointer.any_down() && ws.ray_sent.is_some_and(|(k, _, _)| k != ws.ray_key.0)) {
                    if let Some(w) = &mut ws.ray {
                        let req = RayRequest { graph, key, base: ws.path.as_ref().and_then(|p| p.parent()).map_or(PathBuf::from("."), |p| p.to_path_buf()), seed: ws.seed, view: [ws.yaw, ws.pitch, ws.zoom], size: side, z_up, max_steps: ws.ray_steps, node: ws.editor.preview, colour: ws.editor.colour_preview };
                        if w.tx.send(req).is_ok() {
                            w.outstanding += 1;
                        }
                    }
                    ws.ray_sent = Some((key, quant, side));
                    ws.ray_key.1 = None;
                } else if changed {
                    ctx.request_repaint_after(std::time::Duration::from_millis(150));
                }
                if let Some(w) = &mut ws.ray {
                    while let Ok(r) = w.rx.try_recv() {
                        w.outstanding = w.outstanding.saturating_sub(1);
                        if r.key != 0 {
                            ws.ray_answered = r.key;
                        }
                        match r.rgba {
                            Ok(surface) => {
                                ws.ray_surface = Some((r.size, surface));
                                ws.ray_bounds = r.bounds;
                                ws.ray_look = None;
                                ws.ray_error = None;
                            }
                            Err(e) if e.is_empty() => {}
                            Err(e) => ws.ray_error = Some(e),
                        }
                    }
                    if w.outstanding > 0 {
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    }
                }
                // Lit here, again whenever the material or lighting changes.
                if ws.ray_look != Some(shading)
                    && let Some((size, surface)) = &ws.ray_surface
                {
                    ws.ray_tex = Some(ctx.load_texture("field view", surface.image(*size, &shading, self.pv.color), egui::TextureOptions::LINEAR));
                    ws.ray_look = Some(shading);
                }
                let fr = field_rect;
                match (&ws.ray_tex, &ws.ray_error) {
                    (_, Some(e)) => _ = painter.text(fr.center(), egui::Align2::CENTER_CENTER, format!("Field view: {e}"), egui::FontId::proportional(12.0), crate::tone::FAILURE),
                    (Some(tex), None) => {
                        grid(fr, 1.0);
                        painter.image(tex.id(), fr, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                        grid(fr, 0.3);
                    }
                    _ => _ = painter.text(fr.center(), egui::Align2::CENTER_CENTER, "Field view: working...", egui::FontId::proportional(12.0), egui::Color32::from_gray(130)),
                }
                painter.line_segment([egui::pos2(view_rect.min.x, view_rect.min.y), egui::pos2(view_rect.min.x, view_rect.max.y)], egui::Stroke::new(1.0, egui::Color32::from_gray(60)));
                painter.text(fr.left_top() + egui::vec2(8.0, 22.0), egui::Align2::LEFT_TOP, "Field (ray marched)", egui::FontId::proportional(11.0), egui::Color32::from_gray(120));
                draw_view_axes(&painter, fr, ws.yaw, ws.pitch, z_up);
            }
            let z_up = self.mesh_ws.terrain_up();
            let preview = self.mesh_ws.preview.take();
            grid(view_rect, 1.0);
            match &preview {
                _ if map_view => {}
                Some(p) => {
                    let uv = self.mesh_ws.show_uv && !p.uvs.is_empty();
                    if uv {
                        if self.mesh_ws.view.checkers && self.mesh_ws.checker_tex.is_none() {
                            let (light, dark) = (egui::Color32::WHITE, egui::Color32::from_gray(150));
                            let options = egui::TextureOptions { magnification: egui::TextureFilter::Nearest, minification: egui::TextureFilter::Nearest, wrap_mode: egui::TextureWrapMode::Repeat, mipmap_mode: None };
                            self.mesh_ws.checker_tex = Some(ctx.load_texture("uv checker", egui::ColorImage { size: [2, 2], source_size: egui::vec2(2.0, 2.0), pixels: vec![light, dark, dark, light] }, options));
                        }
                        let checkers = self.mesh_ws.view.checkers.then(|| self.mesh_ws.checker_tex.as_ref().map(|t| (self.mesh_ws.view.checker_size, t))).flatten();
                        p.paint_uv(&painter, view_rect, self.mesh_ws.view.stretch, checkers);
                    } else {
                        let ws = &mut self.mesh_ws;
                        // The baked maps on the surface, unless the checkers or the stretch colours are asked for.
                        if ws.surface_maps.as_ref().is_none_or(|m| m.0 != ws.surface) {
                            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                            let key = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            ws.surface_maps = p.gpu_maps(ws.surface, key).map(|(look, maps)| (ws.surface, look, Arc::new(maps)));
                        }
                        let maps = ws.surface_maps.as_ref().filter(|_| !ws.view.checkers && !ws.view.stretch).map(|m| (m.1, m.2.clone()));
                        if p.gpu.vertices.len() * 4 > MAX_GPU_MESH_BYTES {
                            painter.text(view_rect.center(), egui::Align2::CENTER_CENTER, format!("{} triangles: too many to show here", p.triangles.len()), egui::FontId::proportional(14.0), egui::Color32::GRAY);
                        } else {
                            let turned = turn(ws.yaw, ws.pitch);
                            let rotate = |q: [f32; 3]| turned(view_space(q, z_up));
                            let uniforms = crate::mesh_gpu::MeshUniforms::new(&rotate, turned(shading.sun()), turned([0.0, 1.0, 0.0]), ws.zoom, (view_rect.width(), view_rect.height()), &shading, self.pv.color, self.rs.target_format.is_srgb());
                            // A graph that makes quads shows them as quads; any other shows its triangles.
                            let quads = ws.graph.nodes.values().any(|n| matches!(&n.kind, NodeKind::QuadMesh(_)) || matches!(&n.kind, NodeKind::OutMesh(o) if o.quads));
                            let wire = ws.view.wireframe.then_some(quads);
                            let has_uv = !p.uvs.is_empty();
                            let mut uniforms = uniforms.with_surface((ws.view.checkers && has_uv).then_some(ws.view.checker_size), ws.view.stretch && has_uv);
                            if let Some((look, _)) = &maps {
                                uniforms = uniforms.with_maps(*look);
                            }
                            painter.add(eframe::egui_wgpu::Callback::new_paint_callback(view_rect, crate::mesh_gpu::MeshCallback { wire, patches: ws.view.patch_borders && p.has_patches, islands: ws.view.uv_borders && has_uv, uniforms, mesh: p.gpu.clone(), format: self.rs.target_format, size: view_rect.size(), maps: maps.map(|m| m.1) }));
                            grid(view_rect, 0.3);
                        }
                    }
                    let hint = if uv { "UV layout" } else { "Drag to turn, scroll to zoom, double-click to reset." };
                    painter.text(rect.left_top() + egui::vec2(8.0, 6.0), egui::Align2::LEFT_TOP, format!("{}: {} triangles. {hint}", p.name, p.triangles.len()), egui::FontId::proportional(12.0), egui::Color32::from_gray(160));
                }
                None => _ = painter.text(view_rect.center(), egui::Align2::CENTER_CENTER, "Run the graph to see its mesh here", egui::FontId::proportional(14.0), egui::Color32::from_gray(120)),
            }
            self.mesh_ws.preview = preview;
            if !map_view && !self.mesh_ws.show_uv {
                draw_view_axes(&painter, view_rect, self.mesh_ws.yaw, self.mesh_ws.pitch, z_up);
            }
            if let Some((place, panes)) = &handles {
                let ws = &self.mesh_ws;
                for pane in panes {
                    let pointer = ui.input(|i| i.pointer.hover_pos());
                    let lit = match &ws.handle_drag {
                        Some(drag) => Some(drag.handle()),
                        None => pointer.filter(|_| resp.hovered()).and_then(|p| crate::position_handle::hit(pane, place, ws.handle_tool, p)),
                    };
                    crate::position_handle::draw(&painter, pane, place, ws.handle_tool, lit, ws.unit_cm());
                }
                self.handle_buttons(ui, rect);
            }
            // The maps the run wrote, stacked down the right side over the view (below the surface menu), each name under its
            // picture and right-aligned to it; a column that runs out of height continues to its left.
            if !self.mesh_ws.thumbnails.is_empty() {
                let (size, label, gap) = (96.0, 14.0, 8.0);
                let (top, bottom) = (rect.top() + 64.0, rect.bottom() - 8.0);
                let per_column = (((bottom - top) / (size + label + gap)).floor() as usize).max(1);
                for (k, (name, tex)) in self.mesh_ws.thumbnails.iter().enumerate() {
                    let (column, row) = ((k / per_column) as f32, (k % per_column) as f32);
                    let min = egui::pos2(rect.right() - 8.0 - size - column * (size + 3.0 * gap), top + row * (size + label + gap));
                    let img = egui::Rect::from_min_size(min, egui::vec2(size, size));
                    painter.image(tex.id(), img, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                    let hit = ui.interact(img, ui.scope_id().with(("map thumbnail", k)), egui::Sense::click()).on_hover_text(format!("{name}\nClick to look at this map full size"));
                    if hit.clicked() {
                        self.mesh_ws.map_index = k.min(self.mesh_ws.map_files.len().saturating_sub(1));
                        self.mesh_ws.show_map = true;
                        self.mesh_ws.show_uv = false;
                    }
                    if map_view && k == self.mesh_ws.map_index {
                        painter.rect_stroke(img.expand(2.0), 0.0, egui::Stroke::new(1.5, egui::Color32::from_rgb(120, 190, 255)), egui::StrokeKind::Outside);
                    }
                    painter.text(img.right_bottom() + egui::vec2(0.0, 2.0), egui::Align2::RIGHT_TOP, name, egui::FontId::proportional(10.0), egui::Color32::from_gray(170));
                }
            }
            let has_maps = !self.mesh_ws.map_files.is_empty();
            let has_uv = self.mesh_ws.preview.as_ref().is_some_and(|p| !p.uvs.is_empty());
            let surface_names: Vec<String> = self.mesh_ws.preview.as_ref().map(|p| p.maps.iter().map(|m| m.name.clone()).collect()).unwrap_or_default();
            if !surface_names.is_empty() && !map_view && !self.mesh_ws.show_uv {
                let at = egui::Rect::from_min_size(egui::pos2(rect.right() - 260.0, rect.top() + 30.0), egui::vec2(256.0, 22.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
                    let current = match self.mesh_ws.surface {
                        0 => "Baked normal and occlusion".to_string(),
                        1 => "Smooth grey".to_string(),
                        k => format!("{} (unlit)", surface_names.get(k - 2).cloned().unwrap_or_default()),
                    };
                    egui::ComboBox::from_id_salt("mesh surface").selected_text(current).width(240.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.mesh_ws.surface, 0, "Baked normal and occlusion");
                        ui.selectable_value(&mut self.mesh_ws.surface, 1, "Smooth grey");
                        for (k, n) in surface_names.iter().enumerate() {
                            ui.selectable_value(&mut self.mesh_ws.surface, k + 2, format!("{n} (unlit)"));
                        }
                    }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Mesh surface"));
                });
            }
            if has_maps || has_uv {
                let corner = egui::Rect::from_min_size(egui::pos2(rect.right() - 260.0, rect.top() + 4.0), egui::vec2(256.0, 22.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(corner), |ui| {
                    ui.horizontal(|ui| {
                        let mut mode = if map_view { 2 } else if self.mesh_ws.show_uv { 1 } else { 0 };
                        ui.selectable_value(&mut mode, 0, "Shaded");
                        if has_uv {
                            ui.selectable_value(&mut mode, 1, "UV layout");
                        }
                        if has_maps {
                            ui.selectable_value(&mut mode, 2, "Maps");
                        }
                        (self.mesh_ws.show_uv, self.mesh_ws.show_map) = (mode == 1, mode == 2);
                    });
                });
            }
        });
        // Double-clicking a Noise Graph node goes to that graph.
        if let Some(id) = self.mesh_ws.editor.opened.take()
            && let Some(NodeKind::NoiseGraph(p)) = self.mesh_ws.graph.nodes.get(&id).map(|n| n.kind.clone()) {
                if p.file.is_empty() {
                    self.mesh_ws.status = "This Noise Graph node has no file chosen yet".into();
                } else {
                    self.workspace = Workspace::Noise;
                    self.request(crate::Pending::Path(crate::meshgraph::resolve_in(&self.mesh_ws.base(), &p.file)));
                }
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square of two triangles, each its own island (the corner vertices are cut apart), the diagonal a patch border.
    fn two_islands() -> crate::uvgen::UvMesh {
        crate::uvgen::UvMesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 6],
            uvs: vec![[0.0, 0.0], [0.4, 0.0], [0.4, 0.4], [0.5, 0.5], [0.9, 0.9], [0.5, 0.9]],
            triangles: vec![[0, 1, 2], [3, 4, 5]],
            source: vec![0, 1, 2, 0, 2, 3],
            patch_edges: vec![(0, 2)],
            quad_id: Vec::new(),
        }
    }

    /// Pictures of a real unwrapped mesh with the view options on, written to the folder in GEODE_PICTURES.
    #[test]
    #[ignore = "writes pictures to the folder named by GEODE_PICTURES"]
    fn pictures_of_the_view_options() {
        let Ok(folder) = std::env::var("GEODE_PICTURES") else { return };
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let dir = std::env::temp_dir().join("geode-view-pictures");
        let _ = std::fs::remove_dir_all(&dir);
        let mut g = Graph::default();
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shape_quads/boxcyl.sdf").to_string();
        let quads = g.add(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, edge: 0.1, ..Default::default() }), [0.0; 2]);
        let uv = g.add(NodeKind::AutoUv(crate::uvgen::UvParams { patches: true, resolution: 1024, ..Default::default() }), [0.0; 2]);
        let out = g.add(NodeKind::OutMesh(crate::meshgraph::OutParams { folder: dir.to_string_lossy().into_owned(), name: "pictures".into(), ..Default::default() }), [0.0; 2]);
        g.connect(quads, uv, 0);
        g.connect(uv, out, 0);
        let mut cache = crate::meshgraph::MeshCache::default();
        let mut quiet = |_: &str| {};
        Runner { device: &gpu.device, queue: &gpu.queue, cache: &mut cache, base: dir.clone(), seed: 0, progress: Default::default(), log: &mut quiet, batch_file: None, max_triangles: None, tags: Default::default() }.run(&g).unwrap();
        let Some(crate::meshgraph::Shown::Uv(mesh)) = cache.last_shown.take() else { panic!("no UV mesh") };
        let shown = Preview::from_uv(&mesh, "pictures");
        let turned = turn(0.6, 0.35);
        let rotate = |q: [f32; 3]| turned(view_space(q, false));
        let size = 640u32;
        let base = crate::mesh_gpu::MeshUniforms::new(&rotate, turned(crate::Shading::default().sun()), turned([0.0, 1.0, 0.0]), 1.0, (size as f32, size as f32), &crate::Shading::default(), [0.8; 3], false);
        for (name, uniforms, patches, islands) in [
            ("borders", base, true, true),
            ("checkers", base.with_surface(Some(16.0), false), true, true),
            ("stretch", base.with_surface(None, true), false, true),
        ] {
            let pixels = crate::mesh_gpu::render_image_with(&gpu.device, &gpu.queue, &shown.gpu, &uniforms, (size, size), false, patches, islands, None);
            let flat: Vec<u8> = pixels.iter().flat_map(|p| *p).collect();
            image::save_buffer(std::path::Path::new(&folder).join(format!("{name}.png")), &flat, size, size, image::ColorType::Rgba8).unwrap();
        }
    }

    #[test]
    fn a_mesh_with_uvs_knows_its_island_borders_its_patch_borders_and_its_stretch() {
        let shown = Preview::from_uv(&two_islands(), "two");
        assert!(shown.has_patches);
        let (patches, islands) = shown.gpu.borders();
        // The diagonal is both: one pair of vertices each.
        assert_eq!((patches.len(), islands.len()), (2, 2));
        assert_eq!(shown.uvs.len(), 2);
        assert!(shown.stretch.iter().all(|&s| (1.0..1.01).contains(&s)), "{:?}", shown.stretch);
        // The layout reads V up.
        assert!((shown.uvs[0][2][1] - 0.6).abs() < 1e-6);
    }

    #[test]
    fn a_dropped_sdf_lands_in_the_middle_of_the_terrain() {
        let dir = std::env::temp_dir().join("geode-drop-sdf-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let metres: Vec<f32> = (0..33 * 33).map(|k| (k % 33) as f32).collect();
        let png = dir.join("heightmap.png");
        crate::landscape::write_unreal(&png, 33, 2000.0, &crate::landscape::encode_unreal(&metres)).unwrap();
        let mut ws = MeshWorkspace::default();
        ws.graph.add(NodeKind::LoadMesh(crate::meshgraph::LoadMeshParams { path: png.to_string_lossy().into_owned(), unit_cm: 1.0, ..Default::default() }), [0.0; 2]);
        ws.drop_file(dir.join("rock.sdf"));
        let NodeKind::LoadSdf(p) = ws.graph.nodes.values().last().unwrap().kind.clone() else { panic!("a Load SDF node") };
        // Centimetres: 2 km is 200,000 units; a twentieth of it wide, in the middle, at the middle of the heights (16 m).
        assert!((p.size - 10_000.0).abs() < 1.0 && (p.offset[0] - 100_000.0).abs() < 1.0 && (p.offset[2] - 1_600.0).abs() < 2.0, "{p:?}");
    }

    #[test]
    fn dropped_files_become_nodes() {
        let dir = std::env::temp_dir().join("geode-drop-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("rock.noisegraph"), Graph::default_graph().to_json()).unwrap();
        let mut ws = MeshWorkspace::default();
        let before = ws.graph.nodes.len();
        ws.drop_file(dir.join("rock.noisegraph"));
        ws.drop_file(dir.join("ball.obj"));
        ws.drop_file(dir.join("notes.txt")); // ignored
        assert_eq!(ws.graph.nodes.len(), before + 2);
        let kinds: Vec<_> = ws.graph.nodes.values().rev().take(2).map(|n| n.kind.clone()).collect();
        assert!(matches!(&kinds[0], NodeKind::LoadMesh(p) if p.path.ends_with("ball.obj")));
        assert!(matches!(&kinds[1], NodeKind::NoiseGraph(p) if p.file.ends_with("rock.noisegraph") && !p.embedded.is_empty()));
    }

    #[test]
    fn saving_over_a_graph_file_keeps_the_old_version_in_a_history_folder() {
        let dir = std::env::temp_dir().join("geode-history-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rock.noisegraph");
        crate::keep_previous_version(&file, "first"); // nothing to keep yet
        assert!(!dir.join("rock.noisegraph.history").exists());
        std::fs::write(&file, "first").unwrap();
        crate::keep_previous_version(&file, "first"); // unchanged: nothing to keep
        assert!(!dir.join("rock.noisegraph.history").exists());
        crate::keep_previous_version(&file, "second");
        let kept: Vec<_> = std::fs::read_dir(dir.join("rock.noisegraph.history")).unwrap().filter_map(|e| e.ok()).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), "first");
    }
}

#[cfg(test)]
mod progress_tests {
    use super::overall;

    #[test]
    fn the_estimate_follows_the_stages_and_chunks() {
        let log = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(overall(&log(&["compiled the field in 2.0 s"]), 0.7).0, 0.05);
        let (m, what) = overall(&log(&["meshing to about 5000 triangles (Adaptive)", "  42 rounds"]), 0.5);
        assert!((m - 0.375).abs() < 1e-6, "{m}");
        assert!(what.starts_with("meshing"));
        assert!((overall(&log(&["baking"]), 1.0).0 - 0.97).abs() < 1e-6);
        // The second of four chunks, half way through meshing it.
        let c = overall(&log(&["chunk 1 of 4: row 0, column 0", "wrote a.obj", "chunk 2 of 4: row 0, column 1", "meshing to about 10 triangles"]), 0.5).0;
        assert!((c - (1.0 + 0.375) / 4.0).abs() < 1e-6, "{c}");
    }
}

#[cfg(test)]
mod unlit_tests {
    use super::*;

    #[test]
    fn each_surface_gets_its_own_maps() {
        let positions = vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
        let mut p = Preview::from_raw(&crate::surface::RawMesh { positions, normals: vec![[0.0, 0.0, 1.0]; 3], triangles: vec![[0, 1, 2]], ..Default::default() }, "triangle");
        p.uvs = vec![[[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]]];
        let map = |name: &str, rgb: [u8; 3]| MapImage { name: name.into(), size: [1, 1], rgb: rgb.to_vec() };
        p.maps = vec![map("out_ambient_occlusion", [200, 40, 10]), map("out_normal_base", [10, 40, 200])];
        let first = |p: &Preview, surface| p.gpu_maps(surface, 0).map(|(look, m)| (look, m.first.unwrap().rgba, m.second.map(|s| s.rgba)));
        use crate::mesh_gpu::MapLook;
        assert_eq!(first(&p, 2), Some((MapLook::Unlit, vec![200, 40, 10, 255], None)));
        assert_eq!(first(&p, 3), Some((MapLook::Unlit, vec![10, 40, 200, 255], None)));
        assert_eq!(first(&p, 0), Some((MapLook::Lit { green_up: false }, vec![10, 40, 200, 255], Some(vec![200, 40, 10, 255]))));
        assert!(first(&p, 1).is_none());
        // Without a normal map the lit view gets a flat one.
        p.maps.remove(1);
        assert_eq!(first(&p, 0).unwrap().1, vec![128, 128, 255, 255]);
    }
}
