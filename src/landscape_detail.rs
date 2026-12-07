//! Learned Terrain: the Erosion node's Generate kind. A small flow-matching model (a U-Net, tools/ml/gen.py) makes a new
//! terrain of a chosen type from a coarse heightmap. It is tested against that file's answers
//! (`tests/fixtures/gen_fixture.nmlw`). The network runs on the GPU in tiles of 256 cells that share one noise field, their
//! velocities blended at every step, so there are no seams. See docs/ml-terrain-results.md. (The Learned Detail node
//! that used the same network code for fine detail was removed: conventional erosion does the last mile.)

use crate::export::Progress;
use crate::landscape_erosion::{Erosion, ErosionResult};
use eframe::wgpu;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use wgpu::util::DeviceExt;

/// The terrain types the model knows (the conditioning label), in the order it was trained with.
pub const TYPES: [&str; 11] = ["alpine", "desert", "badlands", "hills", "volcanic", "karst", "coastal", "craters", "fantasy", "rocky", "icelandic"];
const TILE: usize = 256;
const OVERLAP: usize = 32;
/// The whole-terrain generator (tools/ml/gen.py): 256-cell tiles, game cells of about 2 to 8 m.
const GENERATOR: &str = "gen_terrain.nmlw";

// ---------------------------------------------------------------------------------------------------------------------
// Weight files (`tools/ml/export_weights.py`): a u32 header length, a JSON header, then f16/f32 data.

pub struct Tensors {
    pub meta: serde_json::Value,
    pub t: HashMap<String, (Vec<usize>, Vec<f32>)>,
}

impl Tensors {
    fn get(&self, name: &str) -> Result<&[f32], String> {
        self.t.get(name).map(|(_, v)| v.as_slice()).ok_or_else(|| format!("the weights have no tensor {name}"))
    }
    /// The U-Net's channels per level (`chs` in the weights; older files are the first model's 32, 64, 96, 128).
    fn chs(&self) -> [usize; 4] {
        let read = self.meta["chs"].as_array().and_then(|a| a.iter().map(|v| v.as_u64().map(|c| c as usize)).collect::<Option<Vec<_>>>());
        read.and_then(|v| v.try_into().ok()).unwrap_or([32, 64, 96, 128])
    }

    /// Weights of the sharpen stage (same grid in and out) rather than a 4x stage.
    fn lam(&self) -> bool {
        self.meta.get("lam").and_then(|m| m.as_bool()) == Some(true)
    }

    fn meta_f32(&self, key: &str) -> Result<f32, String> {
        self.meta.get(key).and_then(|v| v.as_f64()).map(|v| v as f32).ok_or_else(|| format!("the weights have no {key}"))
    }
}

fn f16_to_f32(h: u16) -> f32 {
    let s = ((h >> 15) as u32) << 31;
    let e = ((h >> 10) & 0x1f) as u32;
    let m = (h & 0x3ff) as u32;
    let bits = match e {
        0 if m == 0 => s,
        0 => {
            // Subnormal: normalise the mantissa.
            let (mut m2, mut e2) = (m, 113u32);
            while m2 & 0x400 == 0 {
                m2 <<= 1;
                e2 -= 1;
            }
            s | (e2 << 23) | ((m2 & 0x3ff) << 13)
        }
        31 => s | 0x7f80_0000 | (m << 13),
        _ => s | ((e + 112) << 23) | (m << 13),
    };
    f32::from_bits(bits)
}

pub fn read_tensors(bytes: &[u8]) -> Result<Tensors, String> {
    let bad = || "not a Geode model file".to_string();
    let len = u32::from_le_bytes(bytes.get(..4).ok_or_else(bad)?.try_into().map_err(|_| bad())?) as usize;
    let header: serde_json::Value = serde_json::from_slice(bytes.get(4..4 + len).ok_or_else(bad)?).map_err(|e| e.to_string())?;
    let data = &bytes[4 + len..];
    let mut t = HashMap::new();
    for e in header["tensors"].as_array().ok_or_else(bad)? {
        let name = e["name"].as_str().ok_or_else(bad)?.to_string();
        let shape: Vec<usize> = e["shape"].as_array().ok_or_else(bad)?.iter().map(|v| v.as_u64().unwrap_or(0) as usize).collect();
        let count: usize = shape.iter().product();
        let off = e["offset"].as_u64().ok_or_else(bad)? as usize;
        let values = match e["dtype"].as_str() {
            Some("f16") => data.get(off..off + count * 2).ok_or_else(bad)?.as_chunks::<2>().0.iter().map(|b| f16_to_f32(u16::from_le_bytes(*b))).collect(),
            Some("f32") => data.get(off..off + count * 4).ok_or_else(bad)?.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect(),
            _ => return Err(bad()),
        };
        t.insert(name, (shape, values));
    }
    Ok(Tensors { meta: header["meta"].clone(), t })
}

/// Where the weight files are: the folder in GEODE_DETAIL_WEIGHTS, else `ml` next to the program.
fn weights_path(name: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("GEODE_DETAIL_WEIGHTS") {
        return PathBuf::from(dir).join(name);
    }
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().map_or_else(|| PathBuf::from("ml"), |d| d.join("ml")).join(name)
}

/// The weights, read once per file.
fn load_weights(name: &str) -> Result<Arc<Tensors>, String> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Arc<Tensors>>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(t) = cache.lock().map_err(|_| "weights cache unusable")?.get(name) {
        return Ok(t.clone());
    }
    let path = weights_path(name);
    let bytes = std::fs::read(&path).map_err(|e| format!("Learned Terrain needs its model file in the ml folder next to geode.exe (the release zip has them): {} ({e})", path.display()))?;
    let t = Arc::new(read_tensors(&bytes)?);
    if t.meta["types"].as_array().is_none_or(|a| a.iter().map(|v| v.as_str()).ne(TYPES.iter().map(|s| Some(*s)))) {
        return Err(format!("{} is for another version of Geode (its terrain types differ); use the ml folder from this release", path.display()));
    }
    cache.lock().map_err(|_| "weights cache unusable")?.insert(name.to_string(), t.clone());
    Ok(t)
}

// ---------------------------------------------------------------------------------------------------------------------
// The model's inputs, on the CPU. Grids are row-major [h][w]; each function matches its PyTorch counterpart in
// tools/ml/terrain_ml.py (the fixture test checks).

/// Gaussian blur with edge replication; the kernel has 2 round(3 sigma) + 1 taps (Python rounds halves to even).
pub(crate) fn gauss(x: &[f32], h: usize, w: usize, sigma: f32) -> Vec<f32> {
    let k = 2 * (3.0 * sigma).round_ties_even() as usize + 1;
    let r = (k / 2) as isize;
    let mut g: Vec<f32> = (0..k).map(|i| (-((i as f32 - r as f32).powi(2)) / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = g.iter().sum();
    g.iter_mut().for_each(|v| *v /= sum);
    let mut tmp = vec![0.0f32; h * w];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (xo, out) in row.iter_mut().enumerate() {
            let mut s = 0.0;
            for (i, gi) in g.iter().enumerate() {
                let xx = (xo as isize + i as isize - r).clamp(0, w as isize - 1) as usize;
                s += gi * x[y * w + xx];
            }
            *out = s;
        }
    });
    let mut out = vec![0.0f32; h * w];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (xo, o) in row.iter_mut().enumerate() {
            let mut s = 0.0;
            for (i, gi) in g.iter().enumerate() {
                let yy = (y as isize + i as isize - r).clamp(0, h as isize - 1) as usize;
                s += gi * tmp[yy * w + xo];
            }
            *o = s;
        }
    });
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// The network on the GPU.

const SHADER: &str = "
struct P {
    cin: u32, cout: u32, h: u32, w: u32,
    wo: u32, bo: u32, go: u32, beo: u32,
    fmul: u32, fadd: u32, flags: u32, dst_off: u32,
    src_off: u32, ty: u32, tx: u32, gw: u32,
    factor: f32, aux_off: u32, count: u32, pad: u32,
};
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var<storage, read> wt: array<f32>;
@group(0) @binding(2) var<storage, read> film: array<f32>;
@group(0) @binding(3) var<storage, read_write> src: array<f32>;
@group(0) @binding(4) var<storage, read_write> dst: array<f32>;
@group(0) @binding(5) var<storage, read_write> aux: array<f32>;

var<workgroup> red: array<f32, 256>;

fn flat(wid: vec3u, nw: vec3u, li: u32) -> u32 { return (wid.y * nw.x + wid.x) * 256u + li; }

fn reduce(li: u32) -> f32 {
    for (var k = 128u; k > 0u; k = k >> 1u) {
        if (li < k) { red[li] = red[li] + red[li + k]; }
        workgroupBarrier();
    }
    return red[0];
}

// GroupNorm statistics, two levels: 32 partial (count, mean, M2) per group, then combined (Chan et al.).
@compute @workgroup_size(256)
fn gn_partial(@builtin(workgroup_id) wid: vec3u, @builtin(local_invocation_index) li: u32) {
    let cpg = p.cin / 8u; let hw = p.h * p.w; let n = cpg * hw;
    let base = p.src_off + wid.y * n;
    let lo = n * wid.x / 32u; let hi = n * (wid.x + 1u) / 32u;
    var s = 0.0;
    for (var i = lo + li; i < hi; i = i + 256u) { s = s + src[base + i]; }
    red[li] = s; workgroupBarrier();
    let mean = reduce(li) / f32(max(hi - lo, 1u));
    workgroupBarrier();
    var q = 0.0;
    for (var i = lo + li; i < hi; i = i + 256u) { let d = src[base + i] - mean; q = q + d * d; }
    red[li] = q; workgroupBarrier();
    let m2 = reduce(li);
    if (li == 0u) { let k = 16u + (wid.y * 32u + wid.x) * 3u; aux[k] = f32(hi - lo); aux[k + 1u] = mean; aux[k + 2u] = m2; }
}

@compute @workgroup_size(8)
fn gn_final(@builtin(local_invocation_index) g: u32) {
    var n = 0.0; var mean = 0.0; var m2 = 0.0;
    for (var j = 0u; j < 32u; j = j + 1u) {
        let k = 16u + (g * 32u + j) * 3u;
        let nb = aux[k]; if (nb == 0.0) { continue; }
        let d = aux[k + 1u] - mean; let nt = n + nb;
        mean = mean + d * nb / nt;
        m2 = m2 + aux[k + 2u] + d * d * n * nb / nt;
        n = nt;
    }
    aux[g * 2u] = mean;
    aux[g * 2u + 1u] = inverseSqrt(m2 / n + 1e-5);
}

// GroupNorm with its affine, optionally FiLM (flags & 2), then SiLU.
@compute @workgroup_size(256)
fn norm_act(@builtin(workgroup_id) wid: vec3u, @builtin(num_workgroups) nw: vec3u, @builtin(local_invocation_index) li: u32) {
    let i = flat(wid, nw, li); let hw = p.h * p.w;
    if (i >= p.cin * hw) { return; }
    let c = i / hw; let g = c / (p.cin / 8u);
    var v = (src[p.src_off + i] - aux[g * 2u]) * aux[g * 2u + 1u] * wt[p.go + c] + wt[p.beo + c];
    if ((p.flags & 2u) != 0u) { v = v * film[p.fmul + c] + film[p.fadd + c]; }
    dst[p.dst_off + i] = v / (1.0 + exp(-v));
}

// 3x3 convolution, zero padding. A workgroup makes 16 x 16 pixels by 16 output channels; input channels go through
// workgroup memory 8 at a time (an 18 x 18 patch each) with their weights. flags & 1: add aux (a residual).
const CI: u32 = 8u;
var<workgroup> s_in: array<f32, 2592>;  // CI * 18 * 18
var<workgroup> s_w: array<vec4f, 288>;  // [ci * 9 + tap][4]: the 16 output channels as 4 vec4s

fn bias4(c: u32) -> vec4f {
    var b = vec4f(0.0);
    for (var j = 0u; j < 4u; j = j + 1u) { if (c + j < p.cout) { b[j] = wt[p.bo + c + j]; } }
    return b;
}

@compute @workgroup_size(16, 16)
fn conv3(@builtin(workgroup_id) wid: vec3u, @builtin(local_invocation_id) lid: vec3u) {
    let hw = p.h * p.w; let co0 = wid.z * 16u;
    let x0 = i32(wid.x * 16u) - 1; let y0 = i32(wid.y * 16u) - 1;
    let li = lid.y * 16u + lid.x;
    var a0 = bias4(co0); var a1 = bias4(co0 + 4u); var a2 = bias4(co0 + 8u); var a3 = bias4(co0 + 12u);
    for (var c0 = 0u; c0 < p.cin; c0 = c0 + CI) {
        for (var e = li; e < CI * 324u; e = e + 256u) {
            let ci = c0 + e / 324u; let r = e % 324u;
            let yy = y0 + i32(r / 18u); let xx = x0 + i32(r % 18u);
            var v = 0.0;
            if (ci < p.cin && yy >= 0 && yy < i32(p.h) && xx >= 0 && xx < i32(p.w)) { v = src[p.src_off + ci * hw + u32(yy) * p.w + u32(xx)]; }
            s_in[e] = v;
        }
        for (var e = li; e < CI * 9u * 4u; e = e + 256u) {
            let q = e % 4u; let rem = e / 4u; let ci = c0 + rem / 9u; let tap = rem % 9u;
            var v = vec4f(0.0);
            for (var j = 0u; j < 4u; j = j + 1u) {
                let co = co0 + q * 4u + j;
                if (co < p.cout && ci < p.cin) { v[j] = wt[p.wo + (co * p.cin + ci) * 9u + tap]; }
            }
            s_w[e] = v;
        }
        workgroupBarrier();
        for (var ci = 0u; ci < CI; ci = ci + 1u) {
            for (var ky = 0u; ky < 3u; ky = ky + 1u) {
                for (var kx = 0u; kx < 3u; kx = kx + 1u) {
                    let v = s_in[ci * 324u + (lid.y + ky) * 18u + lid.x + kx];
                    let b = (ci * 9u + ky * 3u + kx) * 4u;
                    a0 = a0 + v * s_w[b]; a1 = a1 + v * s_w[b + 1u]; a2 = a2 + v * s_w[b + 2u]; a3 = a3 + v * s_w[b + 3u];
                }
            }
        }
        workgroupBarrier();
    }
    let x = wid.x * 16u + lid.x; let y = wid.y * 16u + lid.y;
    if (x >= p.w || y >= p.h) { return; }
    let px = y * p.w + x;
    let add = (p.flags & 1u) != 0u;
    let m = mat4x4f(a0, a1, a2, a3);
    for (var k = 0u; k < 16u; k = k + 1u) {
        let co = co0 + k;
        if (co >= p.cout) { break; }
        var r = m[k / 4u][k % 4u];
        if (add) { r = r + aux[p.aux_off + co * hw + px]; }
        dst[p.dst_off + co * hw + px] = r;
    }
}

// 1x1 convolution (the residual path when the channel count changes).
@compute @workgroup_size(8, 8)
fn conv1(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= p.w || id.y >= p.h) { return; }
    let hw = p.h * p.w; let co0 = id.z * 8u; let px = id.y * p.w + id.x;
    var acc: array<f32, 8>;
    for (var k = 0u; k < 8u; k = k + 1u) { acc[k] = select(0.0, wt[p.bo + co0 + k], co0 + k < p.cout); }
    for (var ci = 0u; ci < p.cin; ci = ci + 1u) {
        let v = src[p.src_off + ci * hw + px];
        for (var k = 0u; k < 8u; k = k + 1u) {
            if (co0 + k < p.cout) { acc[k] = acc[k] + v * wt[p.wo + (co0 + k) * p.cin + ci]; }
        }
    }
    for (var k = 0u; k < 8u; k = k + 1u) {
        if (co0 + k < p.cout) { dst[p.dst_off + (co0 + k) * hw + px] = acc[k]; }
    }
}

// 2x2 average (h, w: the output size).
@compute @workgroup_size(256)
fn pool(@builtin(workgroup_id) wid: vec3u, @builtin(num_workgroups) nw: vec3u, @builtin(local_invocation_index) li: u32) {
    let i = flat(wid, nw, li); let hw = p.h * p.w;
    if (i >= p.cin * hw) { return; }
    let c = i / hw; let y = (i % hw) / p.w; let x = i % p.w;
    let b = p.src_off + c * hw * 4u + y * 2u * p.w * 2u + x * 2u;
    dst[p.dst_off + i] = 0.25 * (src[b] + src[b + 1u] + src[b + p.w * 2u] + src[b + p.w * 2u + 1u]);
}

// Nearest 2x upsample (h, w: the output size).
@compute @workgroup_size(256)
fn up2(@builtin(workgroup_id) wid: vec3u, @builtin(num_workgroups) nw: vec3u, @builtin(local_invocation_index) li: u32) {
    let i = flat(wid, nw, li); let hw = p.h * p.w;
    if (i >= p.cin * hw) { return; }
    let c = i / hw; let y = (i % hw) / p.w; let x = i % p.w;
    dst[p.dst_off + i] = src[p.src_off + c * hw / 4u + (y / 2u) * (p.w / 2u) + x / 2u];
}

// The tile's noisy residual from the whole map's (src: the map, gw wide; dst: the network input's channel at dst_off).
@compute @workgroup_size(256)
fn gather(@builtin(workgroup_id) wid: vec3u, @builtin(num_workgroups) nw: vec3u, @builtin(local_invocation_index) li: u32) {
    let i = flat(wid, nw, li);
    if (i >= p.h * p.w) { return; }
    dst[p.dst_off + i] = src[(p.ty + i / p.w) * p.gw + p.tx + i % p.w];
}

// The tile's velocity into the map's, windowed (aux: the 1D window) and weighted (guidance).
@compute @workgroup_size(256)
fn scatter(@builtin(workgroup_id) wid: vec3u, @builtin(num_workgroups) nw: vec3u, @builtin(local_invocation_index) li: u32) {
    let i = flat(wid, nw, li);
    if (i >= p.h * p.w) { return; }
    let y = i / p.w; let x = i % p.w;
    let j = (p.ty + y) * p.gw + p.tx + x;
    dst[j] = dst[j] + src[i] * aux[y] * aux[x] * p.factor;
}

// One Euler step for the whole map (src: the blended velocity, cleared; dst: the residual; aux: the window sum).
@compute @workgroup_size(256)
fn euler(@builtin(workgroup_id) wid: vec3u, @builtin(num_workgroups) nw: vec3u, @builtin(local_invocation_index) li: u32) {
    let i = flat(wid, nw, li);
    if (i >= p.count) { return; }
    dst[i] = dst[i] + src[i] / aux[i] * p.factor;
    src[i] = 0.0;
}
";

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    cin: u32,
    cout: u32,
    h: u32,
    w: u32,
    wo: u32,
    bo: u32,
    go: u32,
    beo: u32,
    fmul: u32,
    fadd: u32,
    flags: u32,
    dst_off: u32,
    src_off: u32,
    ty: u32,
    tx: u32,
    gw: u32,
    /// Euler: 1 / steps; scatter: the weight of the tile's velocity (guidance).
    factor: f32,
    aux_off: u32,
    count: u32,
    pad: u32,
}
const SLOT: u64 = 256; // uniform offset alignment

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Pipe {
    GnPartial,
    GnFinal,
    NormAct,
    Conv3,
    Conv1,
    Pool,
    Up2,
    Gather,
    Scatter,
    Euler,
}
const PIPES: [(Pipe, &str); 10] = [
    (Pipe::GnPartial, "gn_partial"),
    (Pipe::GnFinal, "gn_final"),
    (Pipe::NormAct, "norm_act"),
    (Pipe::Conv3, "conv3"),
    (Pipe::Conv1, "conv1"),
    (Pipe::Pool, "pool"),
    (Pipe::Up2, "up2"),
    (Pipe::Gather, "gather"),
    (Pipe::Scatter, "scatter"),
    (Pipe::Euler, "euler"),
];

/// A buffer of the plan, by index.
type Buf = usize;

enum Op {
    Run { pipe: Pipe, slot: u32, bind: usize, groups: [u32; 3] },
    Copy { src: Buf, src_off: u64, dst: Buf, dst_off: u64, size: u64 },
}

/// One residual block's shape and where its weights are.
struct Block {
    name: String,
    cin: usize,
    cout: usize,
}

fn blocks(chs: [usize; 4]) -> Vec<Block> {
    let mut out = Vec::new();
    let mut c = chs[0];
    for (l, &ch) in chs.iter().enumerate() {
        out.push(Block { name: format!("down.{l}.0"), cin: c, cout: ch });
        out.push(Block { name: format!("down.{l}.1"), cin: ch, cout: ch });
        c = ch;
    }
    out.push(Block { name: "mid".into(), cin: c, cout: c });
    for (i, &ch) in chs.iter().rev().enumerate() {
        out.push(Block { name: format!("up.{i}.0"), cin: c + ch, cout: ch });
        out.push(Block { name: format!("up.{i}.1"), cin: ch, cout: ch });
        c = ch;
    }
    out
}

/// A loaded model on a device, with its buffers for one tile size, and the operations of one network call.
struct Net<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    w: Arc<Tensors>,
    cell: f32,
    tile: usize,
    pipes: HashMap<Pipe, wgpu::ComputePipeline>,
    bgl: wgpu::BindGroupLayout,
    weights: wgpu::Buffer,
    offsets: HashMap<String, u32>,
    film: wgpu::Buffer,
    film_offsets: Vec<(u32, u32)>,
    film_len: usize,
    bufs: Vec<wgpu::Buffer>,
    params: Vec<Params>,
    uniform: Option<wgpu::Buffer>,
    binds: Vec<(Buf, Buf, Buf)>,
    bind_groups: Vec<wgpu::BindGroup>,
    ops: Vec<Op>,
    /// The network's input (5 channels; the generator's 1) and output (1 channel).
    input: Buf,
    output: Buf,
}

const STORAGE: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE.union(wgpu::BufferUsages::COPY_SRC).union(wgpu::BufferUsages::COPY_DST);

impl<'a> Net<'a> {
    fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue, w: Arc<Tensors>, tile: usize) -> Result<Net<'a>, String> {
        if !tile.is_multiple_of(8) {
            return Err("the tile size must be a multiple of 8".into());
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("terrain detail"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None }, count: None };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("terrain detail"),
            entries: &[
                wgpu::BindGroupLayoutEntry { binding: 0, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<Params>() as u64) }, count: None },
                storage(1, true),
                storage(2, true),
                storage(3, false),
                storage(4, false),
                storage(5, false),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let pipes = PIPES.iter().map(|(k, entry)| (*k, device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(entry), layout: Some(&layout), module: &module, entry_point: Some(entry), compilation_options: Default::default(), cache: None }))).collect();
        // All tensors in one buffer.
        let mut all = Vec::new();
        let mut offsets = HashMap::new();
        let mut names: Vec<&String> = w.t.keys().collect();
        names.sort();
        for name in names {
            offsets.insert(name.clone(), all.len() as u32);
            all.extend_from_slice(&w.t[name].1);
        }
        let weights = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("detail weights"), contents: bytemuck::cast_slice(&all), usage: wgpu::BufferUsages::STORAGE });
        let mut film_offsets = Vec::new();
        let mut film_len = 0usize;
        for b in blocks(w.chs()) {
            film_offsets.push((film_len as u32, (film_len + b.cout) as u32));
            film_len += 2 * b.cout;
        }
        let film = device.create_buffer(&wgpu::BufferDescriptor { label: Some("detail film"), size: (film_len * 4) as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let cell = w.meta_f32("cell")?;
        let mut net = Net { device, queue, w, cell, tile, pipes, bgl, weights, offsets, film, film_offsets, film_len, bufs: Vec::new(), params: Vec::new(), uniform: None, binds: Vec::new(), bind_groups: Vec::new(), ops: Vec::new(), input: 0, output: 0 };
        net.plan()?;
        Ok(net)
    }

    fn off(&self, name: &str) -> Result<u32, String> {
        self.offsets.get(name).copied().ok_or_else(|| format!("the weights have no tensor {name}"))
    }

    fn buffer(&mut self, floats: usize) -> Buf {
        self.bufs.push(self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (floats.max(4) * 4) as u64, usage: STORAGE, mapped_at_creation: false }));
        self.bufs.len() - 1
    }

    /// Adds a dispatch; `bind` = (src, dst, aux).
    fn run(&mut self, pipe: Pipe, p: Params, bind: (Buf, Buf, Buf), groups: [u32; 3]) -> u32 {
        let slot = self.params.len() as u32;
        self.params.push(p);
        let b = match self.binds.iter().position(|x| *x == bind) {
            Some(b) => b,
            None => {
                self.binds.push(bind);
                self.binds.len() - 1
            }
        };
        self.ops.push(Op::Run { pipe, slot, bind: b, groups });
        slot
    }

    fn groups_1d(count: usize) -> [u32; 3] {
        let n = count.div_ceil(256) as u32;
        [n.min(65535), n.div_ceil(65535), 1]
    }

    #[allow(clippy::too_many_arguments)]
    fn conv3(&mut self, name: &str, cin: usize, cout: usize, s: usize, src: Buf, dst: Buf, add: Option<Buf>) -> Result<(), String> {
        let p = Params { cin: cin as u32, cout: cout as u32, h: s as u32, w: s as u32, wo: self.off(&format!("{name}.weight"))?, bo: self.off(&format!("{name}.bias"))?, flags: u32::from(add.is_some()), ..Default::default() };
        let g = (s as u32).div_ceil(16);
        self.run(Pipe::Conv3, p, (src, dst, add.unwrap_or(self.dummy())), [g, g, (cout as u32).div_ceil(16)]);
        Ok(())
    }

    fn dummy(&self) -> Buf {
        0
    }

    /// GroupNorm (+ FiLM of block `film`) + SiLU of `src` (c channels, s x s) into `dst`.
    #[allow(clippy::too_many_arguments)]
    fn norm(&mut self, name: &str, c: usize, s: usize, src: Buf, dst: Buf, stats: Buf, film: Option<usize>) -> Result<(), String> {
        let base = Params { cin: c as u32, h: s as u32, w: s as u32, ..Default::default() };
        self.run(Pipe::GnPartial, base, (src, self.dummy(), stats), [32, 8, 1]);
        self.run(Pipe::GnFinal, base, (src, self.dummy(), stats), [1, 1, 1]);
        let (fmul, fadd) = film.map_or((0, 0), |k| self.film_offsets[k]);
        let p = Params { go: self.off(&format!("{name}.weight"))?, beo: self.off(&format!("{name}.bias"))?, fmul, fadd, flags: if film.is_some() { 2 } else { 0 }, ..base };
        self.run(Pipe::NormAct, p, (src, dst, stats), Self::groups_1d(c * s * s));
        Ok(())
    }

    /// The operations of one network call (see flow.FlowNet), with buffers for each level.
    fn plan(&mut self) -> Result<(), String> {
        let dummy = self.buffer(4);
        debug_assert_eq!(dummy, 0);
        let s0 = self.tile;
        let chs = self.w.chs();
        // A level's widest buffer is its concatenation: its own channels and the level below's.
        let maxc: Vec<usize> = (0..4).map(|l| chs[l] + chs[(l + 1).min(3)]).collect();
        let sizes: Vec<usize> = (0..4).map(|l| s0 >> l).collect();
        let mut lv = Vec::new(); // per level: a, b, tmp, h, k, skip, cat
        for l in 0..4 {
            let n = maxc[l] * sizes[l] * sizes[l];
            lv.push([self.buffer(n), self.buffer(n), self.buffer(n), self.buffer(n), self.buffer(n), self.buffer(n), self.buffer(n)]);
        }
        let stats = self.buffer(16 + 8 * 32 * 3);
        let cin = self.w.get("inp.weight")?.len() / (chs[0] * 9);
        self.input = self.buffer(cin * s0 * s0);
        self.output = self.buffer(s0 * s0);
        let bl = blocks(chs);
        let mut k = 0usize;
        // A residual block: src -> dst at level l.
        let mut block = |net: &mut Net, l: usize, src: Buf, dst: Buf| -> Result<(), String> {
            let b = &bl[k];
            let (s, [_, _, tmp, h, kb, _, _]) = (sizes[l], lv[l]);
            net.norm(&format!("{}.n1", b.name), b.cin, s, src, tmp, stats, None)?;
            net.conv3(&format!("{}.c1", b.name), b.cin, b.cout, s, tmp, h, None)?;
            net.norm(&format!("{}.n2", b.name), b.cout, s, h, tmp, stats, Some(k))?;
            let residual = if b.cin != b.cout {
                let p = Params { cin: b.cin as u32, cout: b.cout as u32, h: s as u32, w: s as u32, wo: net.off(&format!("{}.skip.weight", b.name))?, bo: net.off(&format!("{}.skip.bias", b.name))?, ..Default::default() };
                let g = (s as u32).div_ceil(8);
                net.run(Pipe::Conv1, p, (src, kb, 0), [g, g, (b.cout as u32).div_ceil(8)]);
                kb
            } else {
                src
            };
            net.conv3(&format!("{}.c2", b.name), b.cout, b.cout, s, tmp, dst, Some(residual))?;
            k += 1;
            Ok(())
        };
        let [a0, ..] = lv[0];
        self.conv3("inp", cin, chs[0], s0, self.input, a0, None)?;
        for l in 0..4 {
            let [a, b, _, _, _, skip, _] = lv[l];
            block(self, l, a, b)?;
            block(self, l, b, skip)?;
            if l < 3 {
                let s = sizes[l + 1];
                let p = Params { cin: chs[l] as u32, h: s as u32, w: s as u32, ..Default::default() };
                self.run(Pipe::Pool, p, (skip, lv[l + 1][0], 0), Self::groups_1d(chs[l] * s * s));
            }
        }
        let [a3, _, _, _, _, skip3, _] = lv[3];
        block(self, 3, skip3, a3)?;
        // Up: the level's input is [h, skip] in its cat buffer.
        let mut cur = a3;
        let mut c = chs[3];
        for (i, l) in (0..4).rev().enumerate() {
            let [a, b, _, _, _, skip, cat] = lv[l];
            let s = sizes[l];
            let plane = (s * s * 4) as u64;
            if i == 0 {
                self.ops.push(Op::Copy { src: cur, src_off: 0, dst: cat, dst_off: 0, size: c as u64 * plane });
            } else {
                let p = Params { cin: c as u32, h: s as u32, w: s as u32, ..Default::default() };
                self.run(Pipe::Up2, p, (cur, cat, 0), Self::groups_1d(c * s * s));
            }
            self.ops.push(Op::Copy { src: skip, src_off: 0, dst: cat, dst_off: c as u64 * plane, size: chs[l] as u64 * plane });
            block(self, l, cat, b)?;
            block(self, l, b, a)?;
            cur = a;
            c = chs[l];
        }
        let [_, _, tmp0, ..] = lv[0];
        self.norm("out.0", chs[0], s0, cur, tmp0, stats, None)?;
        self.conv3("out.2", chs[0], 1, s0, tmp0, self.output, None)?;
        Ok(())
    }

    /// Uploads the parameters and makes the bind groups; `extra` are buffers made after `plan` (the sampler's).
    fn finish(&mut self) {
        let mut bytes = vec![0u8; self.params.len() * SLOT as usize];
        for (i, p) in self.params.iter().enumerate() {
            bytes[i * SLOT as usize..i * SLOT as usize + std::mem::size_of::<Params>()].copy_from_slice(bytemuck::bytes_of(p));
        }
        self.uniform = Some(self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("detail params"), contents: &bytes, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST }));
        let uniform = self.uniform.as_ref().expect("made above");
        self.bind_groups = self
            .binds
            .iter()
            .map(|&(s, d, a)| {
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &self.bgl,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: uniform, offset: 0, size: wgpu::BufferSize::new(std::mem::size_of::<Params>() as u64) }) },
                        wgpu::BindGroupEntry { binding: 1, resource: self.weights.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 2, resource: self.film.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: self.bufs[s].as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 4, resource: self.bufs[d].as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: self.bufs[a].as_entire_binding() },
                    ],
                })
            })
            .collect();
    }

    fn encode(&self, enc: &mut wgpu::CommandEncoder, ops: &[Op]) {
        let mut i = 0;
        while i < ops.len() {
            match &ops[i] {
                Op::Copy { src, src_off, dst, dst_off, size } => {
                    enc.copy_buffer_to_buffer(&self.bufs[*src], *src_off, &self.bufs[*dst], *dst_off, *size);
                    i += 1;
                }
                Op::Run { .. } => {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    while let Some(Op::Run { pipe, slot, bind, groups }) = ops.get(i) {
                        pass.set_pipeline(&self.pipes[pipe]);
                        pass.set_bind_group(0, &self.bind_groups[*bind], &[*slot * SLOT as u32]);
                        pass.dispatch_workgroups(groups[0], groups[1], groups[2]);
                        i += 1;
                    }
                }
            }
        }
    }

    /// The conditioning vector (flow.FlowNet.mlp) and every block's FiLM multiplier and offset, for one tile and time.
    /// `tid` None: the mean of the type embeddings, an average terrain (what guidance steers away from).
    fn film_values(&self, tid: Option<usize>, sigma: f32, cell_m: f32, t: f32, lam: f32) -> Result<Vec<f32>, String> {
        let linear = |name: &str, x: &[f32]| -> Result<Vec<f32>, String> {
            let (wt, b) = (self.w.get(&format!("{name}.weight"))?, self.w.get(&format!("{name}.bias"))?);
            Ok((0..b.len()).map(|o| b[o] + x.iter().enumerate().map(|(i, v)| v * wt[o * x.len() + i]).sum::<f32>()).collect())
        };
        let embed = self.w.get("embed.weight")?;
        let cond = embed.len() / TYPES.len();
        let mut x: Vec<f32> = match tid {
            Some(tid) => embed[tid * cond..(tid + 1) * cond].to_vec(),
            None => (0..cond).map(|j| (0..TYPES.len()).map(|k| embed[k * cond + j]).sum::<f32>() / TYPES.len() as f32).collect(),
        };
        x.push(sigma.ln() / 3.0);
        x.push((cell_m / self.cell).log2());
        let ang: Vec<f32> = (0..16).map(|j| t * 1000.0 * (-(10000.0f32).ln() * j as f32 / 16.0).exp()).collect();
        x.extend(ang.iter().map(|a| a.sin()));
        x.extend(ang.iter().map(|a| a.cos()));
        if self.w.lam() {
            x.push(lam);
        }
        let h: Vec<f32> = linear("mlp.0", &x)?.into_iter().map(|v| v / (1.0 + (-v).exp())).collect();
        let c = linear("mlp.2", &h)?;
        let mut out = vec![0.0f32; self.film_len];
        for (k, b) in blocks(self.w.chs()).iter().enumerate() {
            let f = linear(&format!("{}.film", b.name), &c)?;
            let (mul, add) = self.film_offsets[k];
            for j in 0..b.cout {
                out[mul as usize + j] = 1.0 + f[j];
                out[add as usize + j] = f[b.cout + j];
            }
        }
        Ok(out)
    }

    fn read(&self, buf: Buf, floats: usize) -> Result<Vec<f32>, String> {
        let read = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (floats * 4) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(&self.bufs[buf], 0, &read, 0, (floats * 4) as u64);
        self.queue.submit([enc.finish()]);
        read.map_async(wgpu::MapMode::Read, .., |r| r.expect("map detail result"));
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("{e:?}"))?;
        let view = read.get_mapped_range(..).map_err(|e| format!("{e:?}"))?;
        Ok(bytemuck::cast_slice(&view).to_vec())
    }
}

/// Deterministic standard normal noise for cell `i` of a map (a PCG hash and Box-Muller).
fn noise(seed: u32, i: u32) -> f32 {
    let mix = |v: u32| {
        let v = v.wrapping_mul(747796405).wrapping_add(2891336453);
        let w = ((v >> ((v >> 28) + 4)) ^ v).wrapping_mul(277803737);
        (w >> 22) ^ w
    };
    let a = mix(i.wrapping_mul(2654435761) ^ mix(seed));
    let b = mix(a ^ 0x9E37_79B9);
    let u1 = (a as f64 + 0.5) / 4294967296.0;
    let u2 = (b as f64 + 0.5) / 4294967296.0;
    ((-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()) as f32
}

/// A Gaussian of `sigma` cells over `x` [n][n] (edges extended with their own values, as `gauss`). A wide one (64 cells
/// and up) is made on a grid 16 times coarser (block means, then bilinear back up), some fifty times faster and within
/// a fraction of a percent of the field's spread. The map is first extended by the kernel's reach, so the coarse grid
/// sees the same edges as the full Gaussian.
fn smooth_field(x: &[f32], n: usize, sigma: f32) -> Vec<f32> {
    const F: usize = 16;
    if sigma < 64.0 {
        return gauss(x, n, n, sigma);
    }
    let m = (3.0 * sigma).ceil() as usize;
    let c = (n + 2 * m).div_ceil(F);
    let coarse: Vec<f32> = (0..c * c)
        .into_par_iter()
        .map(|i| {
            let (y0, x0) = ((i / c) * F, (i % c) * F);
            let src = |v: usize| v.saturating_sub(m).min(n - 1);
            (0..F * F).map(|k| x[src(y0 + k / F) * n + src(x0 + k % F)]).sum::<f32>() / (F * F) as f32
        })
        .collect();
    let g = gauss(&coarse, c, c, sigma / F as f32);
    // Coarse cell k covers extended cells k*F .. k*F+F-1, centred at k*F + (F-1)/2; fine cell v is extended cell v+m.
    let at = |v: f32| ((v + m as f32 - (F as f32 - 1.0) / 2.0) / F as f32).clamp(0.0, (c - 1) as f32);
    (0..n * n)
        .into_par_iter()
        .map(|i| {
            let (fy, fx) = (at((i / n) as f32), at((i % n) as f32));
            let (y0, x0) = (fy.floor() as usize, fx.floor() as usize);
            let (y1, x1) = ((y0 + 1).min(c - 1), (x0 + 1).min(c - 1));
            let (ty, tx) = (fy - y0 as f32, fx - x0 as f32);
            let row = |y: usize| g[y * c + x0] * (1.0 - tx) + g[y * c + x1] * tx;
            row(y0) * (1.0 - ty) + row(y1) * ty
        })
        .collect()
}

/// The generator (gen.img2img_tiled): `h` [n][n] metres at `cell_m` (game metres), mixed with noise at `strength` (0: `h`
/// back; 1: a new terrain with only `h`'s mean and relief), then the rest of the flow steps. Larger than a tile: tiles
/// share one state, their velocities blended with Hann windows every step; the state is normalised by smooth local fields
/// (a Gaussian of half a tile) so each tile sees about zero mean and unit spread. One tile: the patch's own mean and std.
#[allow(clippy::too_many_arguments)]
fn img2img(device: &wgpu::Device, queue: &wgpu::Queue, w: Arc<Tensors>, h: &[f32], n: usize, tid: usize, cell_m: f32, strength: f32, steps: u32, guidance: f32, seed: u32, x0: Option<&[f32]>, tile: usize, overlap: usize, report: &dyn Fn(f32)) -> Result<Vec<f32>, String> {
    if n < tile {
        return Err(format!("the map ({n}) is smaller than a tile ({tile})"));
    }
    let (m, s): (Vec<f32>, Vec<f32>) = if n == tile {
        let count = (n * n) as f32;
        let mean = h.iter().sum::<f32>() / count;
        // torch's std: the unbiased estimate.
        let std = (h.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / (count - 1.0)).sqrt().max(0.05);
        (vec![mean; n * n], vec![std; n * n])
    } else {
        let sigma = tile as f32 / 2.0;
        let m = smooth_field(h, n, sigma);
        let sq: Vec<f32> = h.iter().zip(&m).map(|(a, b)| (a - b) * (a - b)).collect();
        (m, smooth_field(&sq, n, sigma).iter().map(|v| v.sqrt().max(0.05)).collect())
    };
    let strength = strength.clamp(0.0, 1.0);
    let t0 = 1.0 - strength;
    let mut x: Vec<f32> = match x0 {
        Some(x0) => x0.to_vec(),
        None => (0..(n * n) as u32).into_par_iter().map(|i| noise(seed, i)).collect(),
    };
    for i in 0..n * n {
        x[i] = strength * x[i] + t0 * (h[i] - m[i]) / s[i];
    }
    let starts: Vec<usize> = {
        let mut v: Vec<usize> = (0..=n - tile).step_by(tile - overlap).collect();
        if *v.last().expect("n >= tile") != n - tile {
            v.push(n - tile);
        }
        v
    };
    let win1: Vec<f32> = (0..tile).map(|i| (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (tile - 1) as f32).cos()).max(1e-3)).collect();
    // Per tile: its corner and its mean local spread (the relief it is conditioned on).
    let tiles: Vec<(usize, usize, f32)> = starts
        .iter()
        .flat_map(|&y| starts.iter().map(move |&xx| (y, xx)))
        .map(|(y, xx)| (y, xx, (0..tile * tile).map(|k| s[(y + k / tile) * n + xx + k % tile]).sum::<f32>() / (tile * tile) as f32))
        .collect();
    let mut wsum = vec![0.0f32; n * n];
    for &(y, xx, _) in &tiles {
        for i in 0..tile {
            for j in 0..tile {
                wsum[(y + i) * n + xx + j] += win1[i] * win1[j];
            }
        }
    }
    let mut net = Net::new(device, queue, w, tile)?;
    let mk = |net: &mut Net, data: &[f32]| {
        net.bufs.push(device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(data), usage: STORAGE }));
        net.bufs.len() - 1
    };
    let (xs, v, ws, win) = (mk(&mut net, &x), mk(&mut net, &vec![0.0; n * n]), mk(&mut net, &wsum), mk(&mut net, &win1));
    let calls = ((steps as f32 * strength).round() as u32).max(1);
    // As enhance: per tile, gather its state into the input and scatter its windowed velocity; one Euler step per call.
    let n_ops = net.ops.len();
    let tp = Params { h: tile as u32, w: tile as u32, gw: n as u32, dst_off: 0, ..Default::default() };
    let gather_slot = net.run(Pipe::Gather, tp, (xs, net.input, 0), Net::groups_1d(tile * tile));
    let scatter_slot = net.run(Pipe::Scatter, Params { factor: 1.0, ..tp }, (net.output, v, win), Net::groups_1d(tile * tile));
    net.run(Pipe::Euler, Params { count: (n * n) as u32, factor: strength / calls as f32, ..Default::default() }, (v, xs, ws), Net::groups_1d(n * n));
    let sampler: Vec<Op> = net.ops.drain(n_ops..).collect();
    net.finish();
    let uniform = net.uniform.as_ref().expect("finished");
    let passes: &[(Option<usize>, f32)] = if guidance == 1.0 { &[(Some(tid), 1.0)] } else { &[(Some(tid), guidance), (None, 1.0 - guidance)] };
    let total = calls as usize * tiles.len();
    for c in 0..calls {
        let t = t0 + strength * c as f32 / calls as f32;
        for (k, &(y, xx, sig)) in tiles.iter().enumerate() {
            for &(which, weight) in passes {
                queue.write_buffer(&net.film, 0, bytemuck::cast_slice(&net.film_values(which, sig, cell_m, t, 0.0)?));
                for slot in [gather_slot, scatter_slot] {
                    let mut p = Params { ty: y as u32, tx: xx as u32, ..net.params[slot as usize] };
                    if slot == scatter_slot {
                        p.factor = weight;
                    }
                    queue.write_buffer(uniform, slot as u64 * SLOT, bytemuck::bytes_of(&p));
                }
                let mut enc = device.create_command_encoder(&Default::default());
                net.encode(&mut enc, &sampler[..1]);
                net.encode(&mut enc, &net.ops);
                net.encode(&mut enc, &sampler[1..2]);
                queue.submit([enc.finish()]);
            }
            if k % 8 == 7 {
                device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("{e:?}"))?;
                report((c as usize * tiles.len() + k + 1) as f32 / total as f32);
            }
        }
        let mut enc = device.create_command_encoder(&Default::default());
        net.encode(&mut enc, &sampler[2..]);
        queue.submit([enc.finish()]);
    }
    let x = net.read(xs, n * n)?;
    report(1.0);
    Ok((0..n * n).map(|i| x[i] * s[i] + m[i]).collect())
}

/// The Erosion node's Generate kind (Learned Terrain): the input resampled to about 4 m cells (the model's; at least one
/// 256-cell tile, at most 4096 cells), a new terrain made from it at `gen_strength`, and resampled back to the grid.
/// Finer detail is Learned Detail's, after it.
#[allow(clippy::too_many_arguments)]
pub fn terrain(device: &wgpu::Device, queue: &wgpu::Queue, heights: &[f32], n: usize, cell_m: f32, e: &Erosion, seed: u32, progress: &Progress) -> Result<ErosionResult, String> {
    let tid = TYPES.iter().position(|t| *t == e.detail_type).ok_or_else(|| format!("unknown terrain type {}", e.detail_type))?;
    if heights.len() != n * n || n < 2 {
        return Err("the grid has the wrong size".into());
    }
    // About 4 m cells, at least a tile, at most 4096 (16 km).
    let g = ((((n - 1) as f32 * cell_m / 4.0).round() as usize) + 1).clamp(TILE, 4096);
    // Down to the patch: blurred first when the grid is finer, so it is not aliased.
    let src = if n > g { gauss(heights, n, n, 0.5 * n as f32 / g as f32) } else { heights.to_vec() };
    let at = |grid: &[f32], side: usize, m: usize| -> Vec<f32> { (0..m * m).map(|i| crate::landscape::bilinear(grid, side, (i % m) as f32 / (m - 1) as f32, (i / m) as f32 / (m - 1) as f32)).collect() };
    let patch = at(&src, n, g);
    let gen_cell = (cell_m * (n - 1) as f32 / (g - 1) as f32).clamp(2.0, 8.0);
    let report = |f: f32| progress.store((f * 1000.0) as u32, Ordering::Relaxed);
    let out = img2img(device, queue, load_weights(GENERATOR)?, &patch, g, tid, gen_cell, e.gen_strength, e.gen_steps.clamp(1, 256), e.gen_guidance.clamp(0.0, 8.0), seed, None, TILE, OVERLAP, &report)?;
    Ok(ErosionResult { heights: at(&out, g, n), flow: vec![0.0; n * n], ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_tests::gpu;

    fn close(name: &str, got: &[f32], want: &[f32], tol: f32) {
        assert_eq!(got.len(), want.len(), "{name}: length");
        let scale = (want.iter().map(|v| v * v).sum::<f32>() / want.len() as f32).sqrt().max(1e-6);
        let worst = got.iter().zip(want).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst <= tol * scale, "{name}: worst difference {worst} (rms of the answer {scale}, tolerance {})", tol * scale);
    }

    #[test]
    fn f16_conversion() {
        for (h, f) in [(0x3c00u16, 1.0f32), (0xc000, -2.0), (0x0001, 5.960_464_5e-8), (0x7bff, 65504.0), (0x3555, 0.333_251_95)] {
            assert_eq!(f16_to_f32(h), f, "{h:#x}");
        }
    }

    #[test]
    fn generator_matches_the_python_reference() {
        let Some(gpu) = gpu() else { return eprintln!("no GPU adapter; skipping") };
        let Ok(w) = load_weights(GENERATOR) else { return eprintln!("no generator weights (GEODE_DETAIL_WEIGHTS); skipping") };
        let f = read_tensors(&std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gen_fixture.nmlw")).unwrap()).unwrap();
        let (h, x0, g, cell) = (f.get("h").unwrap(), f.get("x0").unwrap(), f.meta_f32("guidance").unwrap(), f.meta_f32("gen_cell").unwrap());
        // One network call: a 1-channel input (no features).
        let mut net = Net::new(&gpu.device, &gpu.queue, w.clone(), 64).unwrap();
        net.finish();
        gpu.queue.write_buffer(&net.bufs[net.input], 0, bytemuck::cast_slice(f.get("xt").unwrap()));
        gpu.queue.write_buffer(&net.film, 0, bytemuck::cast_slice(&net.film_values(Some(0), f.meta_f32("sigma").unwrap(), cell, f.meta_f32("t").unwrap(), 0.0).unwrap()));
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        net.encode(&mut enc, &net.ops);
        gpu.queue.submit([enc.finish()]);
        close("network", &net.read(net.output, 64 * 64).unwrap(), f.get("v").unwrap(), 2e-3);
        // The sampler at two strengths; compared as change from the input (heights are around 1500 m).
        for (s, name) in [(0.7, "out_0.7"), (1.0, "out_1")] {
            let out = img2img(&gpu.device, &gpu.queue, w.clone(), h, 64, 0, cell, s, 3, g, 0, Some(x0), 64, 16, &|_| ()).unwrap();
            let change = |o: &[f32]| o.iter().zip(h).map(|(a, b)| a - b).collect::<Vec<_>>();
            close(name, &change(&out), &change(f.get(name).unwrap()), 5e-3);
        }
        // Tiled: 128 x 128 in tiles of 64 overlapping by 16, normalised by local fields.
        let big = f.get("big").unwrap();
        let out = img2img(&gpu.device, &gpu.queue, w.clone(), big, 128, 0, cell, 0.8, 3, g, 0, Some(f.get("x0big").unwrap()), 64, 16, &|_| ()).unwrap();
        let change = |o: &[f32]| o.iter().zip(big).map(|(a, b)| a - b).collect::<Vec<_>>();
        close("tiled", &change(&out), &change(f.get("tiled").unwrap()), 5e-3);
    }

}

#[cfg(test)]
mod timing_scratch {
    /// The coarse-grid shortcut for wide Gaussians stays within a small fraction of the field's spread.
    #[test]
    fn smooth_field_matches_the_full_gaussian() {
        let n = 700;
        let x: Vec<f32> = (0..n * n).map(|i| { let (y, x) = ((i / n) as f32, (i % n) as f32); (x * 0.013).sin() * 40.0 + (y * 0.007).cos() * 25.0 + ((i * 7919) % 101) as f32 * 0.3 }).collect();
        let (a, b) = (super::gauss(&x, n, n, 128.0), super::smooth_field(&x, n, 128.0));
        let spread = a.iter().fold(f32::MIN, |m, v| m.max(*v)) - a.iter().fold(f32::MAX, |m, v| m.min(*v));
        let err = |edge: bool| (0..n * n).filter(|&i| { let (y, x) = (i / n, i % n); (y.min(x).min(n - 1 - y).min(n - 1 - x) < 64) == edge }).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max);
        let (inner, edge) = (err(false), err(true));
        eprintln!("inner {inner} edge {edge} spread {spread}");
        assert!(inner < 0.005 * spread && edge < 0.005 * spread, "inner {inner}, within 64 cells of the edge {edge}, of spread {spread}");
    }

    #[test]
    #[ignore]
    fn time_gauss() {
        for n in [1024usize, 2048] {
            let x: Vec<f32> = (0..n * n).map(|i| (i % 97) as f32).collect();
            let t = std::time::Instant::now();
            let _ = super::gauss(&x, n, n, 128.0);
            eprintln!("gauss {n} sigma 128: {:?}", t.elapsed());
            let t = std::time::Instant::now();
            let _ = super::smooth_field(&x, n, 128.0);
            eprintln!("smooth_field {n} sigma 128: {:?}", t.elapsed());
        }
    }

    /// One network call of each model at tile 256, averaged: `cargo test --release time_net -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn time_net() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        for (name, tile) in [(super::GENERATOR, 256), (super::GENERATOR, 512)] {
            let Ok(w) = super::load_weights(name) else { eprintln!("no {name}"); continue };
            let mut net = super::Net::new(&gpu.device, &gpu.queue, w, tile).unwrap();
            net.finish();
            let film = net.film_values(Some(0), 1.0, 4.0, 0.5, 0.0).unwrap();
            gpu.queue.write_buffer(&net.film, 0, bytemuck::cast_slice(&film));
            let run = |k: usize| {
                for _ in 0..k {
                    let mut enc = gpu.device.create_command_encoder(&Default::default());
                    net.encode(&mut enc, &net.ops);
                    gpu.queue.submit([enc.finish()]);
                }
                gpu.device.poll(eframe::wgpu::PollType::wait_indefinitely()).unwrap();
            };
            run(5);
            let t = std::time::Instant::now();
            run(50);
            eprintln!("{name} tile {tile}: {:.2} ms per call", t.elapsed().as_secs_f64() * 1000.0 / 50.0);
        }
    }
}
