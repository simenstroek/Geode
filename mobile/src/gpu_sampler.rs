//! Chunk samples on the GPU: the desktop Composer's interpreter (composer_sdf_lib.wgsl) run once per lattice sample.

use crate::chunks::{Lattice, Model};
use crate::sdf_model::{GpuScene, file_scene_marked_culled};
use eframe::wgpu;
use std::collections::HashMap;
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
    /// The scene's ops, to make each chunk's own list from, and how far from a surface a difference could still matter.
    scene_ops: Vec<[f32; 4]>,
    slack: f64,
    /// Off: every chunk samples the whole scene (the equality test's reference).
    lists: bool,
}

/// One dispatch: its uniform, op buffer (None: the whole scene's) and invocations.
type Part<'a> = ([u32; 16], Option<&'a wgpu::Buffer>, usize);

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
        let slack = slack(&scene.ops);
        Sampler { device, queue, pipeline, colorer, shapes, ops, op_count, deep, scene_ops: scene.ops, slack, lists: true }
    }

    /// The model changed (an edit): upload its scene; the pipeline stays.
    pub fn set_scene(&mut self, model: &Model) {
        let scene = file_scene_marked_culled(&model.fields, usize::MAX, &[]);
        (self.shapes, self.ops, self.op_count, self.deep) = scene_buffers(&self.device, &scene);
        self.slack = slack(&scene.ops);
        self.scene_ops = scene.ops;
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

    /// The surface colour at each vertex (position, normal) as RGBA8 display colours, with its occlusion in alpha, in one pass.
    pub fn colors(&self, vertices: &[[[f32; 4]; 2]], reach: f32) -> Vec<u32> {
        let mut result = Vec::with_capacity(vertices.len());
        // Half a million vertices a pass keeps within the 128 MB a storage binding may hold.
        for batch in vertices.chunks(1 << 19) {
            let uniform: [u32; 16] = [0, 0, 0, reach.to_bits(), self.op_count, batch.len() as u32, 0, u32::from(self.deep), 0, 0, 0, 0, 0, 0, 0, 0];
            let input = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(batch), usage: wgpu::BufferUsages::STORAGE });
            result.extend(self.dispatch(&self.colorer, &[(uniform, None, batch.len())], (5, &input), 6, batch.len()));
        }
        result
    }

    fn run(&self, lattice: &Lattice, chunks: &[[usize; 3]], side: u32, offset: [f32; 3], cull: f32) -> Vec<f32> {
        let per = (side * side * side) as usize;
        let mut result = vec![0.0; per * chunks.len()];
        for (b, batch) in chunks.chunks(BATCH).enumerate() {
            // Chunks with the same op list share a dispatch. Only culled (whole chunk) samples get their own lists; the
            // emptiness test (one sample a chunk) takes the whole scene.
            let mut groups: Vec<(Option<Vec<[f32; 4]>>, Vec<usize>)> = Vec::new();
            let mut found: HashMap<Vec<u32>, usize> = HashMap::new();
            for (i, c) in batch.iter().enumerate() {
                let list = (self.lists && cull > 0.0).then(|| self.chunk_list(lattice, *c, cull));
                let key = list.as_ref().map_or(Vec::new(), |l| bytemuck::cast_slice(l).to_vec());
                let g = *found.entry(key).or_insert_with(|| {
                    groups.push((list, Vec::new()));
                    groups.len() - 1
                });
                groups[g].1.push(i);
            }
            let order: Vec<usize> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
            let origins: Vec<[i32; 4]> = order.iter().map(|&i| batch[i].map(|x| (x * lattice.n) as i32)).map(|[x, y, z]| [x, y, z, 0]).collect();
            let buffers: Vec<Option<wgpu::Buffer>> = groups.iter().map(|(list, _)| {
                list.as_ref().map(|l| self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(l), usage: wgpu::BufferUsages::STORAGE }))
            }).collect();
            let mut first = 0;
            let parts: Vec<Part> = groups.iter().zip(&buffers).map(|((list, members), buffer)| {
                let ops = list.as_ref().map_or(self.op_count, |l| l.len() as u32);
                let uniform: [u32; 16] = [
                    (lattice.lo[0] as f32).to_bits(), (lattice.lo[1] as f32).to_bits(), (lattice.lo[2] as f32).to_bits(), (lattice.step as f32).to_bits(),
                    ops, members.len() as u32, side, self.deep as u32,
                    offset[0].to_bits(), offset[1].to_bits(), offset[2].to_bits(), cull.to_bits(),
                    first, 0, 0, 0,
                ];
                first += members.len() as u32;
                (uniform, buffer.as_ref(), per * members.len())
            }).collect();
            let input = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&origins), usage: wgpu::BufferUsages::STORAGE });
            let out = self.dispatch(&self.pipeline, &parts, (3, &input), 4, per * batch.len());
            for (values, &i) in out.chunks(per).zip(&order) {
                let at = (b * BATCH + i) * per;
                for (to, v) in result[at..at + per].iter_mut().zip(values) {
                    *to = f32::from_bits(*v);
                }
            }
        }
        result
    }

    /// The ops chunk `c` needs: the scene's without the nodes too far to change its mesh.
    fn chunk_list(&self, lattice: &Lattice, c: [usize; 3], cull: f32) -> Vec<[f32; 4]> {
        let lo = lattice.sample_pos(c, [0; 3]);
        let hi = lattice.sample_pos(c, [lattice.side() - 1; 3]);
        let mut list = Vec::with_capacity(self.scene_ops.len());
        // Two cells from a surface plus what later blends can take off, twice for a field up to 2x steeper than a
        // distance (as the emptiness test allows).
        chunk_ops(&self.scene_ops, lo, hi, 2.0 * (2.0 * f64::from(cull) + self.slack), &mut list);
        list
    }

    /// Runs the parts over the scene with one input buffer and one output of `count` 32-bit values, which it reads back.
    fn dispatch(&self, pipeline: &wgpu::ComputePipeline, parts: &[Part], input: (u32, &wgpu::Buffer), output: u32, count: usize) -> Vec<u32> {
        let d = &self.device;
        let size = (count * 4) as u64;
        let out = d.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        let read = d.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let layout = pipeline.get_bind_group_layout(0);
        let binds: Vec<(wgpu::BindGroup, usize)> = parts.iter().map(|(uniform, ops, invocations)| {
            let ubuf = d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(uniform), usage: wgpu::BufferUsages::UNIFORM });
            let bind = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: self.shapes.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: ops.unwrap_or(&self.ops).as_entire_binding() },
                    wgpu::BindGroupEntry { binding: input.0, resource: input.1.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: output, resource: out.as_entire_binding() },
                ],
            });
            (bind, *invocations)
        }).collect();
        let mut enc = d.create_command_encoder(&Default::default());
        // A pass for each: in one shared pass the tablet's driver (Adreno) gets some chunks' samples wrong.
        for (bind, invocations) in &binds {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            let groups = invocations.div_ceil(64) as u32;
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

/// How much a value can move towards zero through the blends after a node is left out: every blend's width and strength,
/// in file units (a scaled group's or layer's values are in its own units).
/// shortcut: sums all blends, so a file with many wide ones leaves little out; sum only those after the node then.
fn slack(ops: &[[f32; 4]]) -> f64 {
    let (mut sum, mut scale, mut i) = (0.0, 1.0, 0);
    while i < ops.len() {
        let op = ops[i];
        match op[0] as u32 {
            // A bounds test: its box takes the next two entries.
            4 => i += 2,
            // A shell (mode 8) also has an inner surface twice its thickness in.
            1 | 2 => sum += f64::from(op[2].abs() + 2.0 * op[3].abs()) + if op[1] == 8.0 { 0.02 } else { 0.0 },
            // shortcut: every scale multiplies, nested or not, so many scaled groups leave little out; track nesting then.
            3 => scale *= f64::from(op[1]).max(1.0),
            _ => {}
        }
        i += 1;
    }
    sum * scale
}

/// `ops` without the nodes whose bounds test (`sdf_model`'s: header, two box entries, the node's ops, its blend) has a
/// box further than `margin` from the samples in `lo..hi`. The tests that stay still work per sample.
fn chunk_ops(ops: &[[f32; 4]], lo: [f64; 3], hi: [f64; 3], margin: f64, out: &mut Vec<[f32; 4]>) {
    let mut i = 0;
    while i < ops.len() {
        if ops[i][0] != 4.0 {
            out.push(ops[i]);
            i += 1;
            continue;
        }
        let (count, low, high) = (ops[i][1] as usize, ops[i + 1], ops[i + 2]);
        let gap: f64 = (0..3).map(|a| (f64::from(low[a]) - hi[a]).max(lo[a] - f64::from(high[a])).max(0.0).powi(2)).sum();
        // `low[3]`: the share of the true distance the node's field gives at least.
        if gap.sqrt() * f64::from(low[3]) > margin {
            i += 4 + count;
            continue;
        }
        let header = out.len();
        out.extend_from_slice(&ops[i..i + 3]);
        chunk_ops(&ops[i + 3..i + 3 + count], lo, hi, margin, out);
        out[header][1] = (out.len() - header - 3) as f32;
        i += 3 + count;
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
        // Positions with their normals; nothing is in the way of any of them.
        let at = |x: f32, n: f32| [[x, 0.0, 0.0, 0.0], [n, 0.0, 0.0, 0.0]];
        let colors = sampler.colors(&[at(-0.5, -1.0), at(2.5, -1.0), at(3.5, 1.0)], 0.2);
        assert_eq!(colors.iter().map(|c| c.to_le_bytes()).collect::<Vec<_>>(), [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]]);
    }

    /// Where a ball rests on another, less light gets in than at its top; with no reach, everywhere is open.
    #[test]
    fn a_crease_is_more_occluded_than_an_open_top() {
        let mut ball = crate::edit::new_shape("sphere");
        ball.scale = [1.0; 3];
        let mut upper = ball.clone();
        upper.position = [0.0, 0.9, 0.0];
        let mut file = crate::sdf_file::SdfFile::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/SDFs/Snowman.sdf"))).unwrap();
        file.assemblies[0].shapes = vec![ball, upper];
        file.layers.truncate(1);
        let layer = &mut file.layers[0];
        (layer.assembly, layer.position, layer.rotation, layer.scale) = (0, [0.0; 3], [0.0; 3], [1.0; 3]);
        let sampler = Sampler::new(&Model::of(&file)).unwrap();
        // The seam is at half the way up, 0.45; the normal there leans half up from the lower ball's.
        let crease = [[0.218, 0.45, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]];
        let top = [[0.0, 1.4, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]];
        let open = |reach| sampler.colors(&[crease, top], reach).iter().map(|c| c.to_le_bytes()[3]).collect::<Vec<_>>();
        let seen = open(0.3);
        assert!(seen[1] == 255 && seen[0] < 180, "{seen:?}");
        assert_eq!(open(0.0), [255, 255]);
    }

    /// Meshes every chunk that may hold surface, with each chunk's own op list and with the whole scene: the same
    /// triangles, vertices and normals. Prints and returns the share of op entries the lists left out.
    fn same_meshes(sampler: &mut Sampler, model: &Model, name: &str) -> f64 {
        sampler.set_scene(model);
        let (lo, hi) = model.bounds().unwrap();
        let spare = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * 0.5;
        // The viewport's lattice at 160, and its half-resolution one for dragging.
        let fine = Lattice::around(lo.map(|x| x - spare), hi.map(|x| x + spare), 320);
        let (mut kept, mut whole_ops, mut worst) = (0, 0, (0.0f32, 0.0f32));
        for lattice in [fine, fine.coarse()] {
            let cell = (3f64.sqrt() * lattice.step) as f32;
            let all = lattice.chunk_list();
            let centres = sampler.centres(&lattice, &all, 0.0);
            let live: Vec<[usize; 3]> = all.iter().zip(&centres).filter(|(_, d)| f64::from(d.abs()) <= lattice.empty_beyond()).map(|(c, _)| *c).collect();
            sampler.lists = false;
            let whole = sampler.sample(&lattice, &live, cell);
            sampler.lists = true;
            let listed = sampler.sample(&lattice, &live, cell);
            let mut triangles = 0;
            for ((c, a), b) in live.iter().zip(&whole).zip(&listed) {
                let (a, b) = (crate::chunks::chunk_mesh(a, &lattice, *c), crate::chunks::chunk_mesh(b, &lattice, *c));
                assert!(a.triangles == b.triangles && a.positions.len() == b.positions.len(), "{name}: chunk {c:?} (n {}) differs: {} and {} triangles", lattice.n, a.triangles.len(), b.triangles.len());
                // Not bit for bit: evaluating a far node's blend can round the value it leaves alone by an ulp.
                let off = |p: &[[f32; 3]], q: &[[f32; 3]]| p.iter().flatten().zip(q.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max);
                let (moved, turned) = (off(&a.positions, &b.positions), off(&a.normals, &b.normals));
                assert!(moved < 1e-4 * lattice.step as f32 + 1e-6 && turned < 1e-3, "{name}: chunk {c:?}: vertices moved {moved}, normals {turned}");
                worst = (worst.0.max(moved / lattice.step as f32), worst.1.max(turned));
                triangles += a.triangles.len();
                kept += sampler.chunk_list(&lattice, *c, cell).len();
                whole_ops += sampler.scene_ops.len();
            }
            assert!(triangles > 1000, "{name}: only {triangles} triangles");
        }
        let left_out = 1.0 - kept as f64 / whole_ops as f64;
        println!("{name}: {} ops, slack {:.2}, lists leave out {:.0}%; most a vertex moved {:.1e} cells, a normal {:.1e}", sampler.scene_ops.len(), sampler.slack, left_out * 100.0, worst.0, worst.1);
        left_out
    }

    #[test]
    fn chunk_lists_mesh_the_examples_as_the_whole_scene_does() {
        let load = |(name, text): (&str, &str)| {
            let path = std::env::temp_dir().join(format!("geode_lists_{name}_{}.sdf", std::process::id()));
            std::fs::write(&path, text).unwrap();
            let file = crate::sdf_file::SdfFile::load(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            Model::of(&file)
        };
        let mut sampler = Sampler::new(&load(crate::viewport::EXAMPLES[0])).unwrap();
        let left_out: f64 = crate::viewport::EXAMPLES.iter().map(|e| same_meshes(&mut sampler, &load(*e), e.0)).sum();
        assert!(left_out > 0.0, "no chunk left anything out: the lists did nothing");
    }

    /// Every operation, smooth and chamfered, far apart and overlapping, with a mirror, both repetitions and scaled groups.
    #[test]
    fn chunk_lists_mesh_every_operation_as_the_whole_scene_does() {
        use serde_json::json;
        let mut file = crate::sdf_file::SdfFile::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/SDFs/Snowman.sdf"))).unwrap();
        file.layers.truncate(1);
        let layer = &mut file.layers[0];
        (layer.assembly, layer.position, layer.rotation, layer.scale) = (0, [0.0; 3], [0.0; 3], [1.0; 3]);
        let shape = |brush: &str, position: [f64; 3], size: f64, mode: &str, blend: f64| {
            let mut n = crate::edit::new_shape(brush);
            (n.position, n.scale) = (position, [size; 3]);
            n.set("mode", mode);
            n.set("blend", blend);
            n
        };
        let modes = ["add", "sub", "intersect", "paint", "push", "avoid", "emboss", "deboss", "shell", "none"];
        let mut sampler = None;
        for (chamfer, blend) in [(false, 0.0), (false, 0.1), (true, 0.1)] {
            // A long bar the others sit on, so most are far from most chunks.
            let mut bar = shape("cube", [0.0; 3], 4.0, "add", 0.0);
            bar.scale = [28.0, 4.0, 4.0];
            let mut shapes = vec![bar];
            for (i, mode) in modes.iter().enumerate() {
                // An intersect or shell has to cover the model, or nothing is left.
                let (at, size) = if matches!(*mode, "intersect" | "shell") { ([0.0; 3], 60.0) } else { ([3.0 * i as f64 - 12.0, 2.0, (i % 3) as f64 - 1.0], 1.6) };
                let mut n = shape(["sphere", "cube", "cylinder"][i % 3], at, size, mode, blend);
                n.set("chamfer", chamfer);
                if matches!(*mode, "push" | "avoid" | "emboss" | "deboss" | "shell") {
                    n.set("blend_strength", 0.1);
                }
                shapes.push(n);
            }
            let mut mirrored = shape("sphere", [5.0, 0.0, 0.0], 1.0, "add", blend);
            mirrored.set("mirror_x", true);
            mirrored.set("mirror_blend", 0.2);
            shapes.push(mirrored);
            let mut row = shape("cube", [0.0, -4.0, 0.0], 0.6, "add", blend);
            row.set("linear_repeats", json!([5, 1, 1]));
            row.set("steps", json!([1.1, 1.0, 1.0]));
            shapes.push(row);
            let mut ring = shape("sphere", [0.0, 0.0, 4.0], 0.5, "add", blend);
            ring.set("repeat_mode", "radial");
            ring.set("radial_repeats", 6);
            ring.set("repeat_axis", "y");
            shapes.push(ring);
            for (scale, mode) in [(0.5, "add"), (2.0, "add"), (1.0, "sub")] {
                let mut group = crate::edit::new_group();
                (group.position, group.scale) = ([0.0, if mode == "sub" { 2.0 } else { 0.0 }, -5.0 * scale], [scale; 3]);
                group.set("mode", mode);
                group.children = Some(vec![shape("cube", [0.0; 3], 1.5, "add", 0.0), shape("sphere", [1.5, 0.0, 0.0], 1.0, "add", blend), shape("sphere", [-0.7, 0.5, 0.0], 0.8, "sub", blend)]);
                shapes.push(group);
            }
            file.assemblies[0].shapes = shapes;
            let model = Model::of(&file);
            let sampler = sampler.get_or_insert_with(|| Sampler::new(&model).unwrap());
            same_meshes(sampler, &model, &format!("every mode, blend {blend}, chamfer {chamfer}"));
        }
    }
}
