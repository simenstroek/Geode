//! Chunk samples on the GPU: the desktop Composer's interpreter (composer_sdf_lib.wgsl) run once per lattice sample.

use crate::chunks::{Lattice, Model};
use crate::sdf_model::{GpuScene, file_scene_marked_culled};
use eframe::wgpu;
use wgpu::util::DeviceExt;

const SDF_LIBRARY: &str = include_str!("../../src/composer_sdf_lib.wgsl");
/// Chunks per dispatch: bounds the readback buffer (64 * 34^3 floats = 10 MB).
const BATCH: usize = 64;

pub struct Sampler {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    shapes: wgpu::Buffer,
    ops: wgpu::Buffer,
    op_count: u32,
    deep: bool,
}

impl Sampler {
    /// A headless device (Vulkan preferred: DX12 compiles this shader for minutes) and the model's scene.
    pub fn new(model: &Model) -> Result<Sampler, String> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = crate::backends();
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).map_err(|e| e.to_string())?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).map_err(|e| e.to_string())?;
        Ok(Sampler::with_device(device, queue, model))
    }

    /// On a device someone else made (the viewport's).
    pub fn with_device(device: wgpu::Device, queue: wgpu::Queue, model: &Model) -> Sampler {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("chunk sampler"),
            source: wgpu::ShaderSource::Wgsl(format!("{}\n{}", include_str!("chunk_sampler.wgsl"), SDF_LIBRARY).into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("chunk sampler"),
            layout: None,
            module: &module,
            entry_point: Some("cs_sample"),
            compilation_options: Default::default(),
            cache: None,
        });
        let scene = file_scene_marked_culled(&model.fields, usize::MAX, &[]);
        let (shapes, ops, op_count, deep) = scene_buffers(&device, &scene);
        Sampler { device, queue, pipeline, shapes, ops, op_count, deep }
    }

    /// The model changed (an edit): upload its scene; the pipeline stays.
    pub fn set_scene(&mut self, model: &Model) {
        let scene = file_scene_marked_culled(&model.fields, usize::MAX, &[]);
        (self.shapes, self.ops, self.op_count, self.deep) = scene_buffers(&self.device, &scene);
    }

    pub fn device(&self) -> (&wgpu::Device, &wgpu::Queue) {
        (&self.device, &self.queue)
    }

    /// The samples of each chunk (side()^3 each, chunks.rs's order), `cull` the bounds-test margin (0: none).
    pub fn sample(&self, lattice: &Lattice, chunks: &[[usize; 3]], cull: f32) -> Vec<Vec<f32>> {
        let side = lattice.side();
        let per = side * side * side;
        self.run(lattice, chunks, side as u32, [-1.0; 3], cull).chunks(per).map(|c| c.to_vec()).collect()
    }

    /// The field at each chunk's centre.
    pub fn centres(&self, lattice: &Lattice, chunks: &[[usize; 3]], cull: f32) -> Vec<f32> {
        self.run(lattice, chunks, 1, [0.5 * lattice.n as f32; 3], cull)
    }

    fn run(&self, lattice: &Lattice, chunks: &[[usize; 3]], side: u32, offset: [f32; 3], cull: f32) -> Vec<f32> {
        let per = (side * side * side) as usize;
        let mut result = Vec::with_capacity(per * chunks.len());
        for batch in chunks.chunks(BATCH) {
            let origins: Vec<[i32; 4]> = batch.iter().map(|c| [(c[0] * lattice.n) as i32, (c[1] * lattice.n) as i32, (c[2] * lattice.n) as i32, 0]).collect();
            let uniform: [u32; 12] = [
                (lattice.lo[0] as f32).to_bits(), (lattice.lo[1] as f32).to_bits(), (lattice.lo[2] as f32).to_bits(), (lattice.step as f32).to_bits(),
                self.op_count, batch.len() as u32, side, self.deep as u32,
                offset[0].to_bits(), offset[1].to_bits(), offset[2].to_bits(), cull.to_bits(),
            ];
            let d = &self.device;
            let ubuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&uniform), usage: wgpu::BufferUsages::UNIFORM });
            let obuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&origins), usage: wgpu::BufferUsages::STORAGE });
            let size = (per * batch.len() * 4) as u64;
            let out = d.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
            let read = d.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let bind = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: self.shapes.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: self.ops.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: obuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: out.as_entire_binding() },
                ],
            });
            let mut enc = d.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind, &[]);
                let groups = (per * batch.len()).div_ceil(64) as u32;
                let (x, y) = if groups <= 65535 { (groups, 1) } else { (65535, groups.div_ceil(65535)) };
                pass.dispatch_workgroups(x, y, 1);
            }
            enc.copy_buffer_to_buffer(&out, 0, &read, 0, size);
            self.queue.submit([enc.finish()]);
            read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            result.extend_from_slice(bytemuck::cast_slice(&read.slice(..).get_mapped_range().unwrap()));
        }
        result
    }
}

fn scene_buffers(device: &wgpu::Device, scene: &GpuScene) -> (wgpu::Buffer, wgpu::Buffer, u32, bool) {
    // Empty storage buffers are not allowed: one zero entry.
    let pad = |v: &Vec<[f32; 4]>| if v.is_empty() { vec![[0.0f32; 4]] } else { v.clone() };
    let make = |v: Vec<[f32; 4]>| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&v), usage: wgpu::BufferUsages::STORAGE });
    (make(pad(&scene.shapes)), make(pad(&scene.ops)), scene.ops.len() as u32, scene.stack_depth() > 8)
}
