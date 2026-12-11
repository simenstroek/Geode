//! Curvature in screen space (effects.wgsl). egui's own pass cannot be read from, so the meshes are drawn once more
//! beforehand into a texture of normals and depths, and one triangle in egui's pass then darkens and lightens what
//! was drawn there. That texture is half the view's size, to save time. (Occlusion is baked into the vertices:
//! chunk_sampler.wgsl.)

use crate::viewport::DEPTH;
use eframe::egui_wgpu::wgpu;

/// What viewport.wgsl's `fs_normals` draws into.
pub const SURFACE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

pub struct Effects {
    pipeline: wgpu::RenderPipeline,
    target: Option<Target>,
    /// This frame's `prepare` drew the surface, so `apply` has something to read.
    ready: bool,
}

/// The textures, at half the view's size.
struct Target {
    size: [u32; 2],
    surface: wgpu::TextureView,
    depth: wgpu::TextureView,
    bind: wgpu::BindGroup,
}

impl Effects {
    /// `format`: of the pass `apply` draws in.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Effects {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("effects"), source: wgpu::ShaderSource::Wgsl(include_str!("effects.wgsl").into()) });
        // Twice the shader's value times what is there, so it can darken and lighten.
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Dst, dst_factor: wgpu::BlendFactor::Src, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        // Only where the model is in front of the triangle.
        let on_model = wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::Greater), stencil: Default::default(), bias: Default::default() };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("effects"),
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })] }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(on_model),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Effects { pipeline, target: None, ready: false }
    }

    /// Records the pass that draws the surface, for a view `size` pixels big; nothing is drawn unless `on`.
    /// `draw` draws the meshes with `fs_normals`.
    pub fn prepare(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, size: [u32; 2], on: bool, draw: impl FnOnce(&mut wgpu::RenderPass<'_>)) {
        self.ready = on;
        if !on {
            // The textures are the size of the screen: not kept while unused.
            self.target = None;
            return;
        }
        let size = size.map(|s| s.div_ceil(2).clamp(1, device.limits().max_texture_dimension_2d));
        if self.target.as_ref().is_none_or(|t| t.size != size) {
            let texture = |format, usage| {
                let size = wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 };
                device.create_texture(&wgpu::TextureDescriptor { label: Some("effects"), size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] }).create_view(&Default::default())
            };
            let surface = texture(SURFACE, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
            let depth = texture(DEPTH, wgpu::TextureUsages::RENDER_ATTACHMENT);
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.pipeline.get_bind_group_layout(0), entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&surface) }] });
            self.target = Some(Target { size, surface, depth, bind });
        }
        let target = self.target.as_ref().unwrap();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("surface"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &target.surface, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &target.depth, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }), stencil_ops: None }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        draw(&mut pass);
    }

    /// Over the meshes just drawn, in a viewport of the size given to `prepare`.
    pub fn apply(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Some(target) = self.target.as_ref().filter(|_| self.ready) {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &target.bind, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
