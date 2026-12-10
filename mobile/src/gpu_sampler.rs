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
    colorer: wgpu::ComputePipeline,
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
        let compute = |entry| device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        });
        let (pipeline, colorer) = (compute("cs_sample"), compute("cs_color"));
        let scene = file_scene_marked_culled(&model.fields, usize::MAX, &[]);
        let (shapes, ops, op_count, deep) = scene_buffers(&device, &scene);
        Sampler { device, queue, pipeline, colorer, shapes, ops, op_count, deep }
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

    /// The surface colour at each point (RGBA8, display colours), in one pass.
    pub fn colors(&self, points: &[[f32; 4]]) -> Vec<u32> {
        let mut result = Vec::with_capacity(points.len());
        // A million points a pass keeps within the 128 MB a storage binding may hold.
        for batch in points.chunks(1 << 20) {
            let uniform: [u32; 12] = [0, 0, 0, 0, self.op_count, batch.len() as u32, 0, 0, 0, 0, 0, 0];
            let input = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(batch), usage: wgpu::BufferUsages::STORAGE });
            result.extend(self.dispatch(&self.colorer, &uniform, (5, &input), 6, batch.len()));
        }
        result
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
            let input = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&origins), usage: wgpu::BufferUsages::STORAGE });
            result.extend(self.dispatch(&self.pipeline, &uniform, (3, &input), 4, per * batch.len()).into_iter().map(f32::from_bits));
        }
        result
    }

    /// Runs `count` invocations over the scene with one input buffer and reads back one 32-bit value from each.
    fn dispatch(&self, pipeline: &wgpu::ComputePipeline, uniform: &[u32; 12], input: (u32, &wgpu::Buffer), output: u32, count: usize) -> Vec<u32> {
        let d = &self.device;
        let ubuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(uniform), usage: wgpu::BufferUsages::UNIFORM });
        let size = (count * 4) as u64;
        let out = d.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let read = d.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let bind = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.shapes.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.ops.as_entire_binding() },
                wgpu::BindGroupEntry { binding: input.0, resource: input.1.as_entire_binding() },
                wgpu::BindGroupEntry { binding: output, resource: out.as_entire_binding() },
            ],
        });
        let mut enc = d.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            let groups = count.div_ceil(64) as u32;
            let (x, y) = if groups <= 65535 { (groups, 1) } else { (65535, groups.div_ceil(65535)) };
            pass.dispatch_workgroups(x, y, 1);
        }
        enc.copy_buffer_to_buffer(&out, 0, &read, 0, size);
        self.queue.submit([enc.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        bytemuck::cast_slice(&read.slice(..).get_mapped_range().unwrap()).to_vec()
    }
}

fn scene_buffers(device: &wgpu::Device, scene: &GpuScene) -> (wgpu::Buffer, wgpu::Buffer, u32, bool) {
    // Empty storage buffers are not allowed: one zero entry.
    let pad = |v: &Vec<[f32; 4]>| if v.is_empty() { vec![[0.0f32; 4]] } else { v.clone() };
    let make = |v: Vec<[f32; 4]>| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&v), usage: wgpu::BufferUsages::STORAGE });
    (make(pad(&scene.shapes)), make(pad(&scene.ops)), scene.ops.len() as u32, scene.stack_depth() > 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each shape's surface has its own colour, and a paint shape colours the surface inside it.
    #[test]
    fn vertices_take_the_shapes_colours() {
        let mut ball = crate::edit::new_shape("sphere");
        (ball.scale, ball.color) = ([1.0; 3], [1.0, 0.0, 0.0]);
        let mut other = ball.clone();
        (other.position, other.color) = ([3.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let mut paint = ball.clone();
        (paint.position, paint.scale, paint.color) = ([3.5, 0.0, 0.0], [0.4; 3], [0.0, 0.0, 1.0]);
        paint.set("mode", "paint");
        let mut file = crate::sdf_file::SdfFile::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/SDFs/Snowman.sdf"))).unwrap();
        file.assemblies[0].shapes = vec![ball, other, paint];
        file.layers.truncate(1);
        let layer = &mut file.layers[0];
        (layer.assembly, layer.position, layer.rotation, layer.scale) = (0, [0.0; 3], [0.0; 3], [1.0; 3]);
        let sampler = Sampler::new(&Model::of(&file)).unwrap();
        let colors = sampler.colors(&[[-0.5, 0.0, 0.0, 0.0], [2.5, 0.0, 0.0, 0.0], [3.5, 0.0, 0.0, 0.0]]);
        assert_eq!(colors.iter().map(|c| c.to_le_bytes()).collect::<Vec<_>>(), [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]);
    }
}
