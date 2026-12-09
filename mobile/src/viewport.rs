//! The mesh viewport: a `.sdf` meshed in chunks (GPU samples, CPU surface nets) and drawn as triangles, so orbiting costs
//! only the triangles and an idle view nothing. Drag orbits, pinch or wheel zooms.

use crate::chunks::{self, ChunkMesh, Lattice, Model};
use crate::gpu_sampler::Sampler;
use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use rayon::prelude::*;
use wgpu::util::DeviceExt;

pub const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The examples bundled into the app (no file access needed for the spike).
pub const EXAMPLES: [(&str, &str); 6] = [
    ("ToyRobot", include_str!("../../examples/SDFs/ToyRobot.sdf")),
    ("Snowman", include_str!("../../examples/SDFs/Snowman.sdf")),
    ("Mushroom", include_str!("../../examples/SDFs/Mushroom.sdf")),
    ("Lamp", include_str!("../../examples/SDFs/Lamp.sdf")),
    ("Gear", include_str!("../../examples/SDFs/Gear.sdf")),
    ("Rook", include_str!("../../examples/SDFs/Rook.sdf")),
];

pub struct Viewport {
    pub name: String,
    model: Model,
    sampler: Sampler,
    lattice: Lattice,
    pub resolution: usize,
    yaw: f32,
    pitch: f32,
    distance: f32,
    target: [f32; 3],
    pub triangles: usize,
    pub chunks: usize,
    /// Sampling, nets, upload in ms.
    pub timing: [f64; 3],
}

/// What the paint callback draws: one vertex and index buffer per chunk.
struct Gpu {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    meshes: Vec<(wgpu::Buffer, wgpu::Buffer, u32)>,
}

impl Viewport {
    pub fn new(rs: &egui_wgpu::RenderState, name: &str, json: &str, resolution: usize) -> Result<Viewport, String> {
        let file = crate::sdf_file::SdfFile::from_json(json)?;
        let model = Model::of(&file);
        let (lo, hi) = model.bounds().ok_or("nothing visible")?;
        // A shader or limit a mobile GPU rejects is shown as text instead of wgpu's panic.
        let scope = rs.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let sampler = Sampler::with_device(rs.device.clone(), rs.queue.clone(), &model);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) as f32;
        let target = [0, 1, 2].map(|a| ((lo[a] + hi[a]) / 2.0) as f32);
        let mut v = Viewport {
            name: name.into(), model, sampler, lattice: Lattice::around(lo, hi, resolution), resolution,
            yaw: 0.6, pitch: 0.3, distance: size * 2.0, target, triangles: 0, chunks: 0, timing: [0.0; 3],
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

    /// Meshes every chunk again (after a resolution change).
    pub fn remesh(&mut self, rs: &egui_wgpu::RenderState) {
        let (lo, hi) = self.model.bounds().unwrap();
        self.lattice = Lattice::around(lo, hi, self.resolution);
        let cell = (3f64.sqrt() * self.lattice.step) as f32;
        let t = std::time::Instant::now();
        let all = self.lattice.chunk_list();
        let centres = self.sampler.centres(&self.lattice, &all, 0.0);
        let far = self.lattice.empty_beyond() as f32;
        let live: Vec<[usize; 3]> = all.iter().zip(&centres).filter(|(_, d)| d.abs() <= far).map(|(c, _)| *c).collect();
        let samples = self.sampler.sample(&self.lattice, &live, cell);
        self.timing[0] = ms(t);
        let t = std::time::Instant::now();
        let meshes: Vec<ChunkMesh> = live.par_iter().zip(&samples).map(|(c, s)| chunks::chunk_mesh(s, &self.lattice, *c)).collect();
        self.timing[1] = ms(t);
        let t = std::time::Instant::now();
        self.triangles = meshes.iter().map(|m| m.triangles.len()).sum();
        self.chunks = meshes.iter().filter(|m| !m.triangles.is_empty()).count();
        let mut renderer = rs.renderer.write();
        let gpu = renderer.callback_resources.get_mut::<Gpu>().unwrap();
        gpu.meshes = meshes.iter().filter(|m| !m.triangles.is_empty()).map(|m| upload(&rs.device, m)).collect();
        self.timing[2] = ms(t);
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, srgb: bool) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::drag());
        let d = response.drag_delta();
        self.yaw -= d.x * 0.01;
        self.pitch = (self.pitch + d.y * 0.01).clamp(-1.5, 1.5);
        if response.hovered() {
            let (zoom, wheel) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta.y));
            self.distance /= zoom * (wheel * 0.002).exp();
        }
        let uniform = camera(self.yaw, self.pitch, self.distance, self.target, rect.width() / rect.height().max(1.0), srgb);
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, Draw { uniform }));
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
    gpu.meshes = meshes.iter().filter(|m| !m.triangles.is_empty()).map(|m| upload(device, m)).collect();
    let texture = |format, usage| device.create_texture(&wgpu::TextureDescriptor {
        label: None, size: wgpu::Extent3d { width: 1000, height: 1000, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1,
        dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[],
    }).create_view(&Default::default());
    let color = texture(format, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let depth = texture(DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT);
    queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&camera(0.6, 0.3, distance, target, 1.0, true)));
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

/// The viewport's uniform for an orbit camera.
fn camera(yaw: f32, pitch: f32, distance: f32, target: [f32; 3], aspect: f32, srgb: bool) -> [f32; 24] {
    let (cy, sy, cp, sp) = (yaw.cos(), yaw.sin(), pitch.cos(), pitch.sin());
    let back = [sy * cp, sp, cy * cp];
    let eye = [0, 1, 2].map(|a| target[a] + back[a] * distance);
    let forward = back.map(|x| -x);
    let right = normalize(cross(forward, [0.0, 1.0, 0.0]));
    let up = cross(right, forward);
    let tan = (0.4f32).tan();
    [
        eye[0], eye[1], eye[2], 0.0, right[0], right[1], right[2], 0.0, up[0], up[1], up[2], 0.0,
        forward[0], forward[1], forward[2], 0.0,
        1.0 / (tan * aspect), 1.0 / tan, distance * 0.02, distance * 10.0,
        0.48, 0.75, 0.45, if srgb { 1.0 } else { 0.0 },
    ]
}

impl Gpu {
    fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        for (vertices, indices, count) in &self.meshes {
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
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: 24, step_mode: wgpu::VertexStepMode::Vertex, attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3] })],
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
        Gpu { pipeline, uniform, bind, meshes: Vec::new() }
    }
}

fn upload(device: &wgpu::Device, m: &ChunkMesh) -> (wgpu::Buffer, wgpu::Buffer, u32) {
    let vertices: Vec<[f32; 6]> = m.positions.iter().zip(&m.normals).map(|(p, n)| [p[0], p[1], p[2], n[0], n[1], n[2]]).collect();
    let v = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&vertices), usage: wgpu::BufferUsages::VERTEX });
    let i = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&m.triangles), usage: wgpu::BufferUsages::INDEX });
    (v, i, m.triangles.len() as u32 * 3)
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
