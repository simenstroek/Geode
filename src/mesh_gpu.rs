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
/// Floats per vertex: position, normal, UV and the stretch there.
pub const FLOATS_PER_VERTEX: usize = 9;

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
    flags: [f32; 4],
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
            flags: [0.0; 4],
        }
    }

    /// The surface drawn with a checker pattern of `checkers` cells to a unit of UV, and/or coloured by stretch.
    pub fn with_surface(mut self, checkers: Option<f32>, stretch: bool) -> MeshUniforms {
        self.flags = [checkers.is_some() as u32 as f32, stretch as u32 as f32, checkers.unwrap_or(1.0), 0.0];
        self
    }

    /// The surface drawn with the `MeshCallback::maps`.
    pub fn with_maps(mut self, look: MapLook) -> MeshUniforms {
        self.flags[3] = match look {
            MapLook::Lit { green_up: false } => 1.0,
            MapLook::Lit { green_up: true } => 2.0,
            MapLook::Unlit => 3.0,
        };
        self
    }
}

/// How the view uses its maps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapLook {
    /// Lit, with the first map as a tangent-space normal map (green down unless `green_up`) and the second as occlusion.
    Lit { green_up: bool },
    /// The first map's colours as they are.
    Unlit,
}

/// A baked map as the GPU takes it: RGBA bytes.
pub struct MapData {
    pub size: [u32; 2],
    pub rgba: Vec<u8>,
}

/// The maps a view draws with (a normal map and occlusion, or one map unlit); `key` changes when they do.
pub struct GpuMaps {
    pub key: u64,
    pub first: Option<MapData>,
    pub second: Option<MapData>,
}

/// The mesh as the GPU takes it: interleaved position and normal floats, and the triangles' corner indices.
pub struct GpuMesh {
    pub key: u64,
    pub vertices: Vec<f32>,
    pub indices: Vec<u32>,
    /// The edges to draw as a wireframe, made when first asked for.
    lines: std::sync::OnceLock<Vec<u32>>,
    /// Edges drawn blue and thicker (the borders between patches), and red and thicker (the borders between UV islands), as
    /// pairs of vertex indices.
    borders: std::sync::OnceLock<(Vec<u32>, Vec<u32>)>,
}

impl GpuMesh {
    pub fn new(key: u64, vertices: Vec<f32>, indices: Vec<u32>) -> GpuMesh {
        GpuMesh { key, vertices, indices, lines: Default::default(), borders: Default::default() }
    }

    /// Interleaved vertices: `uvs` (V up) and `stretch` may be empty (a mesh without UVs).
    pub fn vertices_of(positions: &[[f32; 3]], normals: &[[f32; 3]], uvs: &[[f32; 2]], stretch: &[f32]) -> Vec<f32> {
        (0..positions.len())
            .flat_map(|i| {
                let (p, n) = (positions[i], normals[i]);
                let uv = uvs.get(i).copied().unwrap_or([0.0; 2]);
                [p[0], p[1], p[2], n[0], n[1], n[2], uv[0], uv[1], stretch.get(i).copied().unwrap_or(1.0)]
            })
            .collect()
    }

    /// The wireframe of these faces instead of one found from the triangles.
    pub fn set_faces(&self, faces: &[Vec<u32>]) {
        let _ = self.lines.set(edge_pairs(faces));
    }

    /// The edges drawn over the surface as borders: between patches (blue), between UV islands (red).
    pub fn set_borders(&self, patches: &[(u32, u32)], islands: &[(u32, u32)]) {
        let flat = |edges: &[(u32, u32)]| edges.iter().flat_map(|&(a, b)| [a, b]).collect::<Vec<u32>>();
        let _ = self.borders.set((flat(patches), flat(islands)));
    }

    /// The borders as pairs of vertex indices: patches, then UV islands.
    pub fn borders(&self) -> (&[u32], &[u32]) {
        self.borders.get().map_or((&[], &[]), |b| (&b.0, &b.1))
    }

    /// Pairs of vertex indices, each edge once. `quads`: of the faces the triangles pair back into (as OutMesh writes
    /// quads), so a quad's diagonal is not drawn.
    fn lines(&self, quads: bool) -> &[u32] {
        self.lines.get_or_init(|| {
            let faces: Vec<Vec<u32>> = if quads {
                let positions: Vec<[f32; 3]> = self.vertices.chunks_exact(FLOATS_PER_VERTEX).map(|v| [v[0], v[1], v[2]]).collect();
                let raw = crate::surface::RawMesh { normals: vec![[0.0, 0.0, 1.0]; positions.len()], positions, triangles: self.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect(), ..Default::default() };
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

/// The maps on the GPU and the bind group that holds them with the uniforms.
struct UploadedMaps {
    key: u64,
    group: wgpu::BindGroup,
}

struct Uploaded {
    key: u64,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    /// The wireframe's index buffer and its length.
    lines: Option<(wgpu::Buffer, u32)>,
    /// The borders' index buffers and lengths: patches, UV islands.
    patches: Option<(wgpu::Buffer, u32)>,
    islands: Option<(wgpu::Buffer, u32)>,
    borders_made: bool,
}

/// The pipelines, the uniforms, the uploaded mesh and the offscreen picture, kept in egui's callback resources.
pub struct MeshGpu {
    mesh_pipeline: wgpu::RenderPipeline,
    wire_pipeline: wgpu::RenderPipeline,
    marked_pipeline: wgpu::RenderPipeline,
    seam_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    mesh_group: wgpu::BindGroup,
    mesh_layout: wgpu::BindGroupLayout,
    maps: Option<UploadedMaps>,
    blit_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniforms: wgpu::Buffer,
    format: wgpu::TextureFormat,
    uploaded: Option<Uploaded>,
    targets: Option<Targets>,
    /// The matcaps (`crate::matcap`), written with the first uniforms (`write_uniforms`).
    matcaps: (wgpu::Texture, wgpu::TextureView),
    matcaps_written: bool,
}

impl MeshGpu {
    fn write_uniforms(&mut self, queue: &wgpu::Queue, uniforms: &MeshUniforms) {
        if !std::mem::replace(&mut self.matcaps_written, true) {
            crate::matcap::upload(queue, &self.matcaps.0);
        }
        queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(uniforms));
    }

    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> MeshGpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("mesh view"), source: wgpu::ShaderSource::Wgsl(format!("{}{}{}", include_str!("mesh_view.wgsl"), crate::SHADE_WGSL, crate::matcap::WGSL).into()) });
        let uniform_entry = wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let map_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let mesh_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh view"),
            entries: &[
                uniform_entry,
                map_entry(1),
                map_entry(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                crate::matcap::layout_entries(6)[0],
                crate::matcap::layout_entries(6)[1],
            ],
        });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh view picture"),
            entries: &[
                uniform_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 5, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pipeline_layout = |label: &str, layout: &wgpu::BindGroupLayout| device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(layout)], immediate_size: 0 });
        let vertex_attributes = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 24, shader_location: 2 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 32, shader_location: 3 },
        ];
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
        let seam_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh view island borders"),
            layout: Some(&pipeline_layout("mesh view island borders", &mesh_layout)),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("marked_vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout { array_stride: (FLOATS_PER_VERTEX * 4) as u64, step_mode: wgpu::VertexStepMode::Vertex, attributes: &vertex_attributes[..1] })],
            },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("seam_fs"), compilation_options: Default::default(), targets: &[Some(PICTURE_FORMAT.into())] }),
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
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let matcaps = crate::matcap::texture(device);
        let mesh_group = mesh_group(device, &mesh_layout, &uniforms, &sampler, &matcaps.1, None, None);
        MeshGpu { mesh_pipeline, wire_pipeline, marked_pipeline, seam_pipeline, blit_pipeline, mesh_group, mesh_layout, maps: None, blit_layout, sampler, uniforms, format, uploaded: None, targets: None, matcaps, matcaps_written: false }
    }

    /// The maps into textures, and the bind group that reads them, when they are not up already.
    fn upload_maps(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, maps: &GpuMaps) {
        if self.maps.as_ref().is_some_and(|m| m.key == maps.key) {
            return;
        }
        let texture = |map: &MapData| {
            let size = wgpu::Extent3d { width: map.size[0], height: map.size[1], depth_or_array_layers: 1 };
            let t = device.create_texture(&wgpu::TextureDescriptor { label: Some("mesh view map"), size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, view_formats: &[] });
            queue.write_texture(t.as_image_copy(), &map.rgba, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * map.size[0]), rows_per_image: None }, size);
            t.create_view(&Default::default())
        };
        // A missing map reads as white (no occlusion).
        let white = MapData { size: [1, 1], rgba: vec![255; 4] };
        let (first, second) = (texture(maps.first.as_ref().unwrap_or(&white)), texture(maps.second.as_ref().unwrap_or(&white)));
        let group = mesh_group(device, &self.mesh_layout, &self.uniforms, &self.sampler, &self.matcaps.1, Some(&first), Some(&second));
        self.maps = Some(UploadedMaps { key: maps.key, group });
    }

    fn upload(&mut self, device: &wgpu::Device, mesh: &GpuMesh) {
        if self.uploaded.as_ref().is_some_and(|u| u.key == mesh.key) {
            return;
        }
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh view vertices"), contents: bytemuck::cast_slice(&mesh.vertices), usage: wgpu::BufferUsages::VERTEX });
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh view indices"), contents: bytemuck::cast_slice(&mesh.indices), usage: wgpu::BufferUsages::INDEX });
        self.uploaded = Some(Uploaded { key: mesh.key, vertices, indices, count: mesh.indices.len() as u32, lines: None, patches: None, islands: None, borders_made: false });
    }

    fn upload_lines(&mut self, device: &wgpu::Device, mesh: &GpuMesh, quads: bool) {
        if let Some(u) = &mut self.uploaded
            && u.lines.is_none()
        {
            let lines = mesh.lines(quads);
            if !lines.is_empty() {
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("mesh view edges"), contents: bytemuck::cast_slice(lines), usage: wgpu::BufferUsages::INDEX });
                u.lines = Some((buffer, lines.len() as u32));
            }
        }
    }

    fn upload_borders(&mut self, device: &wgpu::Device, mesh: &GpuMesh) {
        if let Some(u) = &mut self.uploaded
            && !u.borders_made
        {
            u.borders_made = true;
            let (patches, islands) = mesh.borders();
            let buffer = |label: &str, edges: &[u32]| (!edges.is_empty()).then(|| (device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: bytemuck::cast_slice(edges), usage: wgpu::BufferUsages::INDEX }), edges.len() as u32));
            u.patches = buffer("mesh view patch borders", patches);
            u.islands = buffer("mesh view island borders", islands);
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
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&picture_view) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.targets = Some(Targets { size, picture, picture_view, depth_view, blit_group });
    }

    /// Draws the uploaded mesh into the offscreen picture.
    fn draw_mesh(&self, encoder: &mut wgpu::CommandEncoder, wire: bool, patches: bool, islands: bool) {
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
        pass.set_bind_group(0, self.maps.as_ref().map_or(&self.mesh_group, |m| &m.group), &[]);
        pass.set_vertex_buffer(0, uploaded.vertices.slice(..));
        pass.set_index_buffer(uploaded.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..uploaded.count, 0, 0..1);
        if wire && let Some((lines, count)) = &uploaded.lines {
            pass.set_pipeline(&self.wire_pipeline);
            pass.set_index_buffer(lines.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..*count, 0, 0..1);
        }
        // Nine copies a point apart make a line three wide.
        for (shown, edges, pipeline) in [(patches, &uploaded.patches, &self.marked_pipeline), (islands, &uploaded.islands, &self.seam_pipeline)] {
            if shown && let Some((buffer, count)) = edges {
                pass.set_pipeline(pipeline);
                pass.set_index_buffer(buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..*count, 0, 0..9);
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

/// The uniforms, two maps (an empty pixel, for a view that reads none) and their sampler.
fn mesh_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, uniforms: &wgpu::Buffer, sampler: &wgpu::Sampler, matcaps: &wgpu::TextureView, first: Option<&wgpu::TextureView>, second: Option<&wgpu::TextureView>) -> wgpu::BindGroup {
    let empty = device.create_texture(&wgpu::TextureDescriptor { label: Some("mesh view no map"), size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[] }).create_view(&Default::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("mesh view"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(first.unwrap_or(&empty)) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(second.unwrap_or(&empty)) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(matcaps) },
            wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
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
    /// Draw the borders between patches (blue) and between UV islands (red).
    pub patches: bool,
    pub islands: bool,
    /// The maps the surface reads, for `MeshUniforms::with_maps`.
    pub maps: Option<Arc<GpuMaps>>,
}

impl egui_wgpu::CallbackTrait for MeshCallback {
    fn prepare(&self, device: &wgpu::Device, queue: &wgpu::Queue, screen: &egui_wgpu::ScreenDescriptor, encoder: &mut wgpu::CommandEncoder, resources: &mut egui_wgpu::CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if resources.get::<MeshGpu>().is_none_or(|g| g.format != self.format) {
            resources.insert(MeshGpu::new(device, self.format));
        }
        let gpu: &mut MeshGpu = resources.get_mut().expect("just inserted");
        gpu.upload(device, &self.mesh);
        match &self.maps {
            Some(maps) => gpu.upload_maps(device, queue, maps),
            None => gpu.maps = None,
        }
        if let Some(quads) = self.wire {
            gpu.upload_lines(device, &self.mesh, quads);
        }
        let side = |points: f32| ((points * screen.pixels_per_point * 2.0).round() as u32).clamp(1, MAX_SIDE);
        if self.patches || self.islands {
            gpu.upload_borders(device, &self.mesh);
        }
        gpu.resize(device, [side(self.size.x), side(self.size.y)]);
        gpu.write_uniforms(queue, &self.uniforms);
        gpu.draw_mesh(encoder, self.wire.is_some(), self.patches, self.islands);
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
pub fn render_image(device: &wgpu::Device, queue: &wgpu::Queue, mesh: &GpuMesh, uniforms: &MeshUniforms, size: (u32, u32), wire: bool) -> Vec<[u8; 4]> {
    render_image_with(device, queue, mesh, uniforms, size, wire, false, false, None)
}

/// `render_image` with the borders between patches and between UV islands too.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn render_image_with(device: &wgpu::Device, queue: &wgpu::Queue, mesh: &GpuMesh, uniforms: &MeshUniforms, (width, height): (u32, u32), wire: bool, patches: bool, islands: bool, maps: Option<&GpuMaps>) -> Vec<[u8; 4]> {
    let mut gpu = MeshGpu::new(device, PICTURE_FORMAT);
    gpu.upload(device, mesh);
    if let Some(maps) = maps {
        gpu.upload_maps(device, queue, maps);
    }
    gpu.resize(device, [width, height]);
    gpu.write_uniforms(queue, uniforms);
    let row = (4 * width).div_ceil(256) * 256;
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * height) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    gpu.upload_lines(device, mesh, true);
    gpu.upload_borders(device, mesh);
    gpu.draw_mesh(&mut encoder, wire, patches, islands);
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
        let vertices = GpuMesh::vertices_of(&ball.positions, &ball.positions, &[], &[]);
        let indices = ball.triangles.iter().flat_map(|t| if flip { [t[0], t[2], t[1]] } else { *t }).collect();
        GpuMesh::new(1, vertices, indices)
    }

    fn uniforms(size: u32) -> MeshUniforms {
        let identity = |p: [f32; 3]| p;
        MeshUniforms::new(&identity, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], 1.0, (size as f32, size as f32), &crate::Shading::default(), [0.8; 3], false)
    }

    #[test]
    fn a_matcap_colours_the_ball_by_its_normals_as_seen() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 96u32;
        let normals = crate::matcap::named("Normals").unwrap();
        let mut shading = crate::Shading::default();
        shading.look[1][2] = normals as f32;
        let identity = |p: [f32; 3]| p;
        let u = MeshUniforms::new(&identity, [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], 1.0, (size as f32, size as f32), &shading, [0.8; 3], false);
        let pixels = render_image(&gpu.device, &gpu.queue, &ball(false, 3), &u, (size, size), false);
        let at = |x: u32, y: u32| pixels[(y * size + x) as usize];
        // The ball's sides read the matcap's sides (display colours, as the picture has them).
        for (x, y, sx, sy) in [(size / 2 + 30, size / 2, 0.7, 0.0), (size / 2, size / 2 - 30, 0.0, 0.7), (size / 2 - 30, size / 2, -0.7, 0.0)] {
            let want = crate::matcap::sample(normals, sx, sy).map(|c| (c * 255.0) as i32);
            let got = at(x, y);
            assert!((0..3).all(|c| (got[c] as i32 - want[c]).abs() < 40), "at {x},{y}: {got:?}, want about {want:?}");
        }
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
        let square = || {
            let corners = [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.5, 0.5, 0.0], [-0.5, 0.5, 0.0]];
            GpuMesh::new(1, GpuMesh::vertices_of(&corners, &[[0.0, 0.0, 1.0]; 4], &[], &[]), vec![0, 1, 2, 0, 2, 3])
        };
        assert_eq!(square().lines(true).len(), 8);
        assert_eq!(square().lines(false).len(), 10);
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 96u32;
        let dark = |wire| render_image(&gpu.device, &gpu.queue, &square(), &uniforms(size), (size, size), wire).iter().filter(|p| p[3] == 255 && p[0] < 20).count();
        assert_eq!(dark(false), 0);
        assert!(dark(true) > 100);
    }

    /// A unit square at the origin with a UV across it (V up) and `stretch` at every corner.
    fn uv_square(stretch: f32) -> GpuMesh {
        let corners = [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.5, 0.5, 0.0], [-0.5, 0.5, 0.0]];
        GpuMesh::new(2, GpuMesh::vertices_of(&corners, &[[0.0, 0.0, 1.0]; 4], &[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], &[stretch; 4]), vec![0, 1, 2, 0, 2, 3])
    }

    #[test]
    fn checkers_make_light_and_dark_squares_and_stretch_colours_the_surface() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 96u32;
        let draw = |mesh: &GpuMesh, u: MeshUniforms| render_image(&gpu.device, &gpu.queue, mesh, &u, (size, size), false).into_iter().filter(|p| p[3] == 255).collect::<Vec<_>>();
        let plain = draw(&uv_square(1.0), uniforms(size));
        let brightness = |p: &[u8; 4]| p[0] as u32 + p[1] as u32 + p[2] as u32;
        let spread = |pixels: &[[u8; 4]]| pixels.iter().map(brightness).max().unwrap() as f32 / pixels.iter().map(brightness).min().unwrap().max(1) as f32;
        assert!(spread(&plain) < 1.2, "a flat square is one shade: {}", spread(&plain));
        let checkered = draw(&uv_square(1.0), uniforms(size).with_surface(Some(4.0), false));
        assert!(spread(&checkered) > 1.5, "squares of two shades: {}", spread(&checkered));
        // Stretch 1 is blue, 2 or more is red.
        let blue = draw(&uv_square(1.0), uniforms(size).with_surface(None, true));
        let red = draw(&uv_square(2.0), uniforms(size).with_surface(None, true));
        let mean = |pixels: &[[u8; 4]], c: usize| pixels.iter().map(|p| p[c] as u32).sum::<u32>() as f32 / pixels.len() as f32;
        assert!(mean(&blue, 2) > 1.5 * mean(&blue, 0), "{:?}", [mean(&blue, 0), mean(&blue, 1), mean(&blue, 2)]);
        assert!(mean(&red, 0) > 1.5 * mean(&red, 2), "{:?}", [mean(&red, 0), mean(&red, 1), mean(&red, 2)]);
    }

    #[test]
    fn patch_borders_draw_blue_and_island_borders_red_each_on_its_own() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 96u32;
        let mesh = uv_square(1.0);
        mesh.set_borders(&[(0, 1)], &[(1, 2)]);
        let draw = |patches, islands| render_image_with(&gpu.device, &gpu.queue, &mesh, &uniforms(size), (size, size), false, patches, islands, None);
        let blue = |p: &[u8; 4]| p[3] == 255 && p[2] > 200 && p[0] < 60;
        let red = |p: &[u8; 4]| p[3] == 255 && p[0] > 200 && p[1] < 60 && p[2] < 60;
        let none = draw(false, false);
        assert_eq!((none.iter().filter(|p| blue(p)).count(), none.iter().filter(|p| red(p)).count()), (0, 0));
        let patches = draw(true, false);
        assert!(patches.iter().filter(|p| blue(p)).count() > 50 && patches.iter().filter(|p| red(p)).count() == 0);
        let islands = draw(false, true);
        assert!(islands.iter().filter(|p| red(p)).count() > 50 && islands.iter().filter(|p| blue(p)).count() == 0);
    }

    #[test]
    fn baked_maps_colour_tilt_and_darken_the_surface() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let size = 96u32;
        let one = |rgb: [u8; 3]| Some(MapData { size: [1, 1], rgba: vec![rgb[0], rgb[1], rgb[2], 255] });
        let draw = |maps: GpuMaps, look: MapLook| {
            let pixels = render_image_with(&gpu.device, &gpu.queue, &uv_square(1.0), &uniforms(size).with_maps(look), (size, size), false, false, false, Some(&maps));
            pixels[(size * size / 2 + size / 2) as usize]
        };
        // Unlit: the map's colour as it is.
        assert_eq!(draw(GpuMaps { key: 1, first: one([200, 40, 10]), second: None }, MapLook::Unlit), [200, 40, 10, 255]);
        // Lit: a flat normal map and no occlusion look like no maps; a tilted normal and occlusion change that.
        let lit = MapLook::Lit { green_up: false };
        let flat = draw(GpuMaps { key: 2, first: one([128, 128, 255]), second: None }, lit);
        let plain = render_image(&gpu.device, &gpu.queue, &uv_square(1.0), &uniforms(size), (size, size), false)[(size * size / 2 + size / 2) as usize];
        assert!((0..3).all(|c| (flat[c] as i32 - plain[c] as i32).abs() <= 2), "{flat:?} {plain:?}");
        let tilted = draw(GpuMaps { key: 3, first: one([230, 128, 180]), second: None }, lit);
        assert!((tilted[0] as i32 - flat[0] as i32).abs() > 10, "{tilted:?} {flat:?}");
        let dark = draw(GpuMaps { key: 4, first: one([128, 128, 255]), second: one([0, 0, 0]) }, lit);
        assert!((dark[0] as u32) < flat[0] as u32 * 3 / 4, "{dark:?} {flat:?}");
        // The wireframe draws over the maps.
        let maps = GpuMaps { key: 5, first: one([200, 40, 10]), second: None };
        let wired = render_image_with(&gpu.device, &gpu.queue, &uv_square(1.0), &uniforms(size).with_maps(MapLook::Unlit), (size, size), true, false, false, Some(&maps));
        assert!(wired.iter().filter(|p| p[3] == 255 && p[0] < 20).count() > 100 && wired.iter().filter(|p| p[0] == 200).count() > 100);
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
