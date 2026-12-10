//! Ambient occlusion and curvature in screen space (effects.wgsl). egui's own pass cannot be read from, so the
//! meshes are drawn once more beforehand into a texture of normals and depths, and one triangle in egui's pass then
//! darkens and lightens what was drawn there. That texture and the occlusion worked out from it are half the view's
//! size: at full size the tablet took three times as long over a frame.

use crate::viewport::DEPTH;
use eframe::egui_wgpu::wgpu;

/// What viewport.wgsl's `fs_normals` draws into.
// 32 bits a channel: with 16 the depth steps showed as a weave of false occlusion on flat faces.
pub const SURFACE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

/// How much each pixel is occluded.
const OCCLUSION: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

pub struct Effects {
    pipeline: wgpu::RenderPipeline,
    occlusion_pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    target: Option<Target>,
    /// This frame's `prepare` drew the surface, so `apply` has something to read.
    ready: bool,
}

/// The textures, at half the view's size.
struct Target {
    size: [u32; 2],
    surface: wgpu::TextureView,
    depth: wgpu::TextureView,
    occlusion: wgpu::TextureView,
    /// For the occlusion pass, and for the final one.
    occlusion_bind: wgpu::BindGroup,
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
        let make = |entry: &str, target: wgpu::ColorTargetState, depth_stencil| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("effects"),
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(target)] }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        // Only where the model is in front of the triangle.
        let on_model = wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::Greater), stencil: Default::default(), bias: Default::default() };
        let pipeline = make("fs", wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL }, Some(on_model));
        let occlusion_pipeline = make("fs_occlusion", OCCLUSION.into(), None);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let params = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 32, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Effects { pipeline, occlusion_pipeline, sampler, params, target: None, ready: false }
    }

    /// Records the pass that draws the surface, for a view `size` pixels big. `on`: occlusion, curvature; with both
    /// off nothing is drawn. `scene`: the viewport shader's uniform. `draw` draws the meshes with `fs_normals`.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, size: [u32; 2], on: [bool; 2], scene: &[f32], draw: impl FnOnce(&mut wgpu::RenderPass<'_>)) {
        self.ready = on[0] || on[1];
        if !self.ready {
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
            let occlusion = texture(OCCLUSION, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
            let entries = [
                wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&surface) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&occlusion) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ];
            let bind = |pipeline: &wgpu::RenderPipeline, entries| device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &pipeline.get_bind_group_layout(0), entries });
            let (occlusion_bind, bind) = (bind(&self.occlusion_pipeline, &entries[..2]), bind(&self.pipeline, &entries));
            self.target = Some(Target { size, surface, depth, occlusion, occlusion_bind, bind });
        }
        // The camera's scale, and a reach in proportion to its distance (`scene[18]` is the near plane, 0.02 of it).
        let params: [f32; 8] = [scene[16], scene[17], f32::from(on[0]), f32::from(on[1]), scene[18] * 4.0, 0.0, 0.0, 0.0];
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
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
        drop(pass);
        if on[0] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("occlusion"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &target.occlusion, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.occlusion_pipeline);
            pass.set_bind_group(0, &target.occlusion_bind, &[]);
            pass.draw(0..3, 0..1);
        }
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
