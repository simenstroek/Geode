//! Times chunked meshing of a `.sdf` file: CPU samples vs GPU samples (with and without bounds tests), the surface nets,
//! and remeshing a few chunks; checks the GPU samples against the CPU's and writes the mesh as OBJ.
//!   mesh_bench FILE.sdf [OUT.obj] [--res 256]

use geode_mobile::chunks::{self, Lattice, Model};
use geode_mobile::gpu_sampler::Sampler;
use rayon::prelude::*;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let file = args.get(1).expect("usage: mesh_bench FILE.sdf [OUT.obj] [--res N]");
    let out = args.get(2).filter(|a| !a.starts_with("--"));
    let res = args.iter().position(|a| a == "--res").and_then(|i| args.get(i + 1)).map_or(256, |s| s.parse().unwrap());
    let model = Model::load(file.as_ref()).unwrap();
    let (lo, hi) = model.bounds().expect("nothing visible");
    let lattice = Lattice::around(lo, hi, res);
    let all = lattice.chunk_list();
    println!("{file}: {res} cells, {} chunks of {}^3 ({:?})", all.len(), chunks::N, lattice.chunks);

    let t = Instant::now();
    let live = chunks::cpu_live_chunks(&model, &lattice);
    println!("cpu  chunk centres      {:8.1} ms  -> {} live", ms(t), live.len());
    let t = Instant::now();
    let cpu: Vec<Vec<f32>> = live.par_iter().map(|c| chunks::cpu_samples(&model, &lattice, *c)).collect();
    println!("cpu  samples            {:8.1} ms", ms(t));

    let gpu = Sampler::new(&model).unwrap();
    let cell = (3f64.sqrt() * lattice.step) as f32;
    gpu.sample(&lattice, &live[..1.min(live.len())], cell); // warm up (pipeline, driver)
    let t = Instant::now();
    let centres = gpu.centres(&lattice, &all, 0.0);
    let far = lattice.empty_beyond() as f32;
    let gpu_live: Vec<[usize; 3]> = all.iter().zip(&centres).filter(|(_, d)| d.abs() <= far).map(|(c, _)| *c).collect();
    println!("gpu  chunk centres      {:8.1} ms  -> {} live", ms(t), gpu_live.len());
    let t = Instant::now();
    let plain = gpu.sample(&lattice, &live, 0.0);
    println!("gpu  samples, no cull   {:8.1} ms", ms(t));
    let t = Instant::now();
    let culled = gpu.sample(&lattice, &live, cell);
    println!("gpu  samples, culled    {:8.1} ms", ms(t));

    // GPU vs CPU: f32 vs f64 maths; the culled field is only exact near the surface.
    let (mut worst, mut worst_near, mut flips) = (0f32, 0f32, 0usize);
    for ((c, p), q) in cpu.iter().zip(&plain).zip(&culled) {
        for i in 0..c.len() {
            worst = worst.max((c[i] - p[i]).abs());
            if c[i].abs() < cell {
                worst_near = worst_near.max((c[i] - q[i]).abs());
            }
            flips += ((c[i] < 0.0) != (q[i] < 0.0)) as usize;
        }
    }
    println!("gpu vs cpu: max diff {worst:.2e}, culled near surface {worst_near:.2e}, sign flips {flips} (step {:.2e})", lattice.step);

    let t = Instant::now();
    let meshes: Vec<chunks::ChunkMesh> = live.par_iter().zip(&culled).map(|(c, s)| chunks::chunk_mesh(s, &lattice, *c)).collect();
    let tris: usize = meshes.iter().map(|m| m.triangles.len()).sum();
    println!("surface nets           {:8.1} ms  -> {tris} triangles", ms(t));

    // Drawing them, as the ray marcher's bench frames the file (yaw 0.45, distance 1.8x the size is close enough).
    let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) as f32;
    let target = [0, 1, 2].map(|a| ((lo[a] + hi[a]) / 2.0) as f32);
    let (device, queue) = gpu.device();
    println!("draw 1000x1000          {:8.2} ms/frame (median of 9)", geode_mobile::viewport::draw_ms(device, queue, &meshes, target, size * 1.8));

    // An edit: the 8 chunks around the middle of the live ones.
    let mid = live[live.len() / 2];
    let dirty: Vec<[usize; 3]> = live.iter().filter(|c| (0..3).all(|a| c[a].abs_diff(mid[a]) <= 1)).take(8).copied().collect();
    let t = Instant::now();
    let samples = gpu.sample(&lattice, &dirty, cell);
    let _m: Vec<_> = dirty.par_iter().zip(&samples).map(|(c, s)| chunks::chunk_mesh(s, &lattice, *c)).collect();
    println!("remesh {} chunks (gpu)  {:8.1} ms", dirty.len(), ms(t));
    let t = Instant::now();
    let _m: Vec<_> = dirty.par_iter().map(|c| chunks::chunk_mesh(&chunks::cpu_samples(&model, &lattice, *c), &lattice, *c)).collect();
    println!("remesh {} chunks (cpu)  {:8.1} ms", dirty.len(), ms(t));

    if let Some(out) = out {
        let mut file = std::io::BufWriter::new(std::fs::File::create(&out).unwrap());
        chunks::write_obj(&mut file, &chunks::merged(meshes.iter())).unwrap();
        println!("wrote {out}");
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
