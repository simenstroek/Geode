//! The Mesh graph tab's mesh view on the GPU. The triangles go up once when the mesh changes and are drawn with a depth
//! buffer into an offscreen picture (twice the view's pixels, so edges are smooth); egui's own pass has no depth buffer,
//! so that picture is then drawn into it for the view's rectangle. Orbiting costs a few uniforms, so millions of
//! triangles stay smooth. `mesh_view.wgsl` is the shader; the lighting is the other tabs' (`Shading::shade`).

use eframe::{egui, egui_wgpu, wgpu};
use std::sync::Arc;
use wgpu::util::DeviceExt;

const PICTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// The biggest side of the offscreen picture, in pixels.
const MAX_SIDE: u32 = 4096;
/// Floats per vertex: position and normal.
pub const FLOATS_PER_VERTEX: usize = 6;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshUniforms {
    axis_x: [f32; 4],
    axis_y: [f32; 4],
    axis_z: [f32; 4],
    scale: [f32; 4],
    sun: [f32; 4],
    up: [f32; 4],
    light: [[f32; 4]; 4],
    look: [[f32; 4]; 2],
    albedo: [f32; 4],
}

impl MeshUniforms {
    /// The view of a `width` x `height` rectangle: `rotate` takes a point of the mesh to view space (a rotation; the
    /// camera looks down -z), `zoom` 1 fits the mesh's unit radius in 90% of the shorter side.
    #[allow(clippy::too_many_arguments)]
    pub fn new(rotate: &dyn Fn([f32; 3]) -> [f32; 3], sun: [f32; 3], up: [f32; 3], zoom: f32, (width, height): (f32, f32), shading: &crate::Shading, albedo: [f32; 3], srgb: bool) -> MeshUniforms {
        let column = |axis: usize| {
            let mut unit = [0.0f32; 3];
            unit[axis] = 1.0;
            let v = rotate(unit);
            [v[0], v[1], v[2], 0.0]
        };
        let fit = 0.9 * width.min(height) * zoom;
        MeshUniforms {
            axis_x: column(0),
            axis_y: column(1),
            axis_z: column(2),
            scale: [fit / width.max(1.0), fit / height.max(1.0), if srgb { 1.0 } else { 0.0 }, 2.0 / height.max(1.0)],
            sun: [sun[0], sun[1], sun[2], 0.0],
            up: [up[0], up[1], up[2], 0.0],
            light: shading.light,
            look: shading.look,
            albedo: [albedo[0], albedo[1], albedo[2], 0.0],
        }
    }
}

/// The mesh as the GPU takes it: interleaved position and normal floats, and the triangles' corner indices.
pub struct GpuMesh {
    pub key: u64,
    pub vertices: Vec<f32>,
    pub indices: Vec<u32>,
    /// The edges to draw as a wireframe, made when first asked for.
    lines: std::sync::OnceLock<Vec<u32>>,
    /// How many of the last indices of `lines` are marked edges, drawn blue and thicker.
    marked: std::sync::atomic::AtomicU32,
}

impl GpuMesh {
    pub fn new(key: u64, vertices: Vec<f32>, indices: Vec<u32>) -> GpuMesh {
        GpuMesh { key, vertices, indices, lines: Default::default(), marked: Default::default() }
    }

    /// The wireframe of these faces instead of one found from the triangles. A "face" `[a, b, u32::MAX]` is a marked
    /// edge from a to b.
    pub fn set_faces(&self, faces: &[Vec<u32>]) {
        let is_marked = |f: &Vec<u32>| f.len() == 3 && f[2] == u32::MAX;
        let plain: Vec<Vec<u32>> = faces.iter().filter(|f| !is_marked(f)).cloned().collect();
        let mut lines = edge_pairs(&plain);
        let before = lines.len();
        lines.extend(faces.iter().filter(|f| is_marked(f)).flat_map(|f| [f[0], f[1]]));
        self.marked.store((lines.len() - before) as u32, std::sync::atomic::Ordering::Relaxed);
        let _ = self.lines.set(lines);
    }

    /// Pairs of vertex indices, each edge once. `quads`: of the faces the triangles pair back into (as OutMesh writes
    /// quads), so a quad's diagonal is not drawn.
    fn lines(&self, quads: bool) -> &[u32] {
        self.lines.get_or_init(|| {
            let faces: Vec<Vec<u32>> = if quads {
                let positions: Vec<[f32; 3]> = self.vertices.chunks_exact(FLOATS_PER_VERTEX).map(|v| [v[0], v[1], v[2]]).collect();
                let raw = crate::surface::RawMesh { normals: vec![[0.0, 0.0, 1.0]; positions.len()], positions, triangles: self.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect() };
                crate::polymesh::PolyMesh::from_triangles(&raw).faces
            } else {
                self.indices.chunks_exact(3).map(<[u32]>::to_vec).collect()
            };
            edge_pairs(&faces)
        })
    }
}

fn edge_pairs(faces: &[Vec<u32>]) -> Vec<u32> {
    let mut edges: Vec<(u32, u32)> = faces.iter().flat_map(|f| (0..f.len()).map(move |k| (f[k].min(f[(k + 1) % f.len()]), f[k].max(f[(k + 1) % f.len()])))).collect();
    edges.sort_unstable();
    edges.dedup();
    edges.into_iter().flat_map(|(a, b)| [a, b]).collect()
}

struct Targets {
    size: [u32; 2],
    #[allow(dead_code)] // Only the tests read the picture back; the views keep it alive.
    picture: wgpu::Texture,
    picture_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    blit_group: wgpu::BindGroup,
}

struct Uploaded {
    key: u64,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    /// The wireframe's index buffer, its length, and how many of the last indices are marked edges.
    lines: Option<(wgpu::Buffer, u32, u32)>,
}

/// The pipelines, the uniforms, the uploaded mesh and the offscreen picture, kept in egui's callback resources.
pub struct MeshGpu {
    mesh_pipeline: wgpu::RenderPipeline,
    wire_pipeline: wgpu::RenderPipeline,
    marked_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    mesh_group: wgpu::BindGroup,
    blit_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    format: wgpu::TextureFormat,
    uploaded: Option<Uploaded>,
    targets: Option<Targets>,
}

impl MeshGpu {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> MeshGpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("mesh view"), source: wgpu::ShaderSource::Wgsl(include_str!("mesh_view.wgsl").into()) });
        let uniform_entry = wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let mesh_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("mesh view"), entries: &[uniform_entry] });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh view picture"),
            entries: &[
                uniform_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pipeline_layout = |label: &str, layout: &wgpu::BindGroupLayout| device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
        let vertex_attributes = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 }, wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 }];
        let mesh_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh view"),
            layout: Some(&pipeline_layout("mesh view", &mesh_layout)),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("mesh_vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: (FLOATS_PER_VERTEX * 4) as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vertex_attributes })],
            },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("mesh_fs"), compilation_options: Default::default(), targets: &[Some(PICTURE_FORMAT.into())] }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(true), depth_compare: Some(wgpu::CompareFunction::Less), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let wire_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh view wireframe"),
            layout: Some(&pipeline_layout("mesh view wireframe", &mesh_layout)),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("wire_vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: (FLOATS_PER_VERTEX * 4) as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vertex_attributes[..1] })],
            },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("wire_fs"), compilation_options: Default::default(), targets: &[Some(PICTURE_FORMAT.into())] }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::LessEqual), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let marked_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh view marked edges"),
            layout: Some(&pipeline_layout("mesh view marked edges", &mesh_layout)),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("marked_vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: (FLOATS_PER_VERTEX * 4) as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vertex_attributes[..1] })],
            },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("marked_fs"), compilation_options: Default::default(), targets: &[Some(PICTURE_FORMAT.into())] }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::LineList, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::LessEqual), stencil: Default::default(), bias: Default::default() }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh view picture"),
            layout: Some(&pipeline_layout("mesh view picture", &blit_layout)),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("blit_vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("blit_fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor { label: Some("mesh view"), size: std::mem::size_of::<MeshUniforms>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mesh_group = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("mesh view"), layout: &mesh_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }] });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        MeshGpu { mesh_pipeline, wire_pipeline, marked_pipeline, blit_pipeline, mesh_group, blit_layout, sampler, uniforms, format, uploaded: None, targets: None }
    }

    fn upload(&mut self, device: &wgpu::Device, mesh: &GpuMesh) {
        if self.uploaded.as_ref().is_some_and(|u| u.key == mesh.key) {
            return;
        }
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh view vertices"), contents: bytemuck::cast_slice(&mesh.vertices), usage: wgpu::BufferUsages::VERTEX });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh view indices"), contents: bytemuck::cast_slice(&mesh.indices), usage: wgpu::BufferUsages::INDEX });
        self.uploaded = Some(Uploaded { key: mesh.key, vertices, indices, count: mesh.indices.len() as u32, lines: None });
    }

    fn upload_lines(&mut self, device: &wgpu::Device, mesh: &GpuMesh, quads: bool) {
        if let Some(u) = &mut self.uploaded
            && u.lines.is_none()
        {
            let lines = mesh.lines(quads);
            if !lines.is_empty() {
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh view edges"), contents: bytemuck::cast_slice(lines), usage: wgpu::BufferUsages::INDEX });
                u.lines = Some((buffer, lines.len() as u32, mesh.marked.load(std::sync::atomic::Ordering::Relaxed)));
            }
        }
    }

    fn resize(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let extent = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
        let target = |format, usage| device.create_texture(&wgpu::TextureDescriptor { label: Some("mesh view"), size: extent, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] });
        let picture = target(PICTURE_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC);
        let picture_view = picture.create_view(&Default::default());
        let depth_view = target(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
        let blit_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh view picture"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&picture_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.targets = Some(Targets { size, picture, picture_view, depth_view, blit_group });
    }

    /// Draws the uploaded mesh into the offscreen picture.
    fn draw_mesh(&self, encoder: &mut wgpu::CommandEncoder, wire: bool) {
        let (Some(targets), Some(uploaded)) = (&self.targets, &self.uploaded) else { return };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh view"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &targets.picture_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &targets.depth_view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }), stencil_ops: None }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.mesh_pipeline);
        pass.set_bind_group(0, &self.mesh_group, &[]);
        pass.set_vertex_buffer(0, uploaded.vertices.slice(..));
        pass.set_index_buffer(uploaded.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..uploaded.count, 0, 0..1);
        if wire && let Some((lines, count, marked)) = &uploaded.lines {
            pass.set_pipeline(&self.wire_pipeline);
            pass.set_index_buffer(lines.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..count - marked, 0, 0..1);
            if *marked > 0 {
                // Nine copies a point apart make a line three wide.
                pass.set_pipeline(&self.marked_pipeline);
                pass.draw_indexed(count - marked..*count, 0, 0..9);
            }
        }
    }

    fn draw_picture(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(targets) = &self.targets else { return };
        pass.set_pipeline(&self.blit_pipeline);
        pass.set_bind_group(0, &targets.blit_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// The view's paint callback: the camera, and the mesh (uploaded only when its key changes).
pub struct MeshCallback {
    pub uniforms: MeshUniforms,
    pub mesh: Arc<GpuMesh>,
    pub format: wgpu::TextureFormat,
    /// The view's size in points.
    pub size: egui::Vec2,
    /// Draw the edges over the surface: `Some(true)` as quads (no diagonals), `Some(false)` every triangle.
    pub wire: Option<bool>,
}

impl egui_wgpu::CallbackTrait for MeshCallback {
    fn prepare(&self, device: &wgpu::Device, queue: &wgpu::Queue, screen: &egui_wgpu::ScreenDescriptor, encoder: &mut wgpu::CommandEncoder, resources: &mut egui_wgpu::CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if resources.get::<MeshGpu>().is_none_or(|g| g.format != self.format) {
            resources.insert(MeshGpu::new(device, self.format));
        }
        let gpu: &mut MeshGpu = resources.get_mut().expect("just inserted");
        gpu.upload(device, &self.mesh);
        if let Some(quads) = self.wire {
            gpu.upload_lines(device, &self.mesh, quads);
        }
        let side = |points: f32| ((points * screen.pixels_per_point * 2.0).round() as u32).clamp(1, MAX_SIDE);
        gpu.resize(device, [side(self.size.x), side(self.size.y)]);
        queue.write_buffer(&gpu.uniforms, 0, bytemuck::bytes_of(&self.uniforms));
        gpu.draw_mesh(encoder, self.wire.is_some());
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &egui_wgpu::CallbackResources) {
        if let Some(gpu) = resources.get::<MeshGpu>() {
            gpu.draw_picture(pass);
        }
    }
}

/// Renders the mesh into a `width` x `height` RGBA picture over a transparent background (for tests).
#[cfg(test)]
pub fn render_image(device: &wgpu::Device, queue: &wgpu::Queue, mesh: &GpuMesh, uniforms: &MeshUniforms, (width, height): (u32, u32), wire: bool) -> Vec<[u8; 4]> {
    let mut gpu = MeshGpu::new(device, PICTURE_FORMAT);
    gpu.upload(device, mesh);
    gpu.resize(device, [width, height]);
    queue.write_buffer(&gpu.uniforms, 0, bytemuck::bytes_of(uniforms));
    let row = (4 * width).div_ceil(256) * 256;
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * height) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    gpu.upload_lines(device, mesh, true);
    gpu.draw_mesh(&mut encoder, wire);
    let targets = gpu.targets.as_ref().expect("just resized");
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &targets.picture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) } },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    let slice = read.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range().expect("mapped");
    (0..height as usize).flat_map(|y| (0..width as usize).map(move |x| (y, x))).map(|(y, x)| {
        let at = y * row as usize + x * 4;
        [data[at], data[at + 1], data[at + 2], data[at + 3]]
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball(flip: bool, detail: u32) -> GpuMesh {
        let ball = crate::mesh::shapes::icosphere(1.0, detail);
        let vertices = ball.positions.iter().flat_map(|p| [p[0], p[1], p[2], p[0], p[1], p[2]]).collect();
        let indices = ball.triangles.iter().flat_map(|t| if flip { [t[0], t[2], t[1]] } else { *t }).collect();
        GpuMesh::new(1, vertices, indices)
    }

    fn uniforms(size: u32) -> MeshUniforms {
        let identity = |p: [f32; 3]| p;
        MeshUniforms::new(&identity, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], 1.0, (size as f32, size as f32), &crate::Shading::default(), [0.8; 3], false)
    }

    #[test]
    fn a_ball_is_lit_in_the_middle_and_empty_outside() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 96u32;
        let pixels = render_image(&gpu.device, &gpu.queue, &ball(false, 3), &uniforms(size), (size, size), false);
        let at = |x: u32, y: u32| pixels[(y * size + x) as usize];
        let middle = at(size / 2, size / 2);
        assert_eq!(middle[3], 255);
        // Lit, not the dark red of a back face, so the depth test kept the near side.
        assert!(middle[0] > 100 && middle[1] > 80, "{middle:?}");
        assert_eq!(at(1, 1)[3], 0);
        assert_eq!(at(size - 2, size - 2)[3], 0);
        // The ball spans 90% of the picture: just inside its edge there are pixels, just outside there are none.
        assert_eq!(at(size / 2, (size as f32 * 0.5 + size as f32 * 0.43) as u32)[3], 255);
        assert_eq!(at(size / 2, (size as f32 * 0.5 + size as f32 * 0.47) as u32)[3], 0);
    }

    #[test]
    fn the_wireframe_draws_dark_edges_and_no_quad_diagonals() {
        // A flat quad as two triangles: four edges as a quad, five as triangles.
        let square = || GpuMesh::new(1, [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]].iter().flat_map(|p| [p[0], p[1], 0.0, 0.0, 0.0, 1.0]).collect(), vec![0, 1, 2, 0, 2, 3]);
        assert_eq!(square().lines(true).len(), 8);
        assert_eq!(square().lines(false).len(), 10);
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 96u32;
        let dark = |wire| render_image(&gpu.device, &gpu.queue, &square(), &uniforms(size), (size, size), wire).iter().filter(|p| p[3] == 255 && p[0] < 20).count();
        assert_eq!(dark(false), 0);
        assert!(dark(true) > 100);
    }

    #[test]
    fn faces_turned_away_are_dark_red() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 64u32;
        let pixels = render_image(&gpu.device, &gpu.queue, &ball(true, 2), &uniforms(size), (size, size), false);
        let middle = pixels[(size * size / 2 + size / 2) as usize];
        assert_eq!(middle, [110, 25, 25, 255]);
    }

    #[test]
    fn a_million_triangles_draw() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 128u32;
        let mesh = ball(false, 9);
        assert!(mesh.indices.len() / 3 > 1_000_000, "{}", mesh.indices.len() / 3);
        let pixels = render_image(&gpu.device, &gpu.queue, &mesh, &uniforms(size), (size, size), false);
        assert_eq!(pixels[(size * size / 2 + size / 2) as usize][3], 255);
    }
}
