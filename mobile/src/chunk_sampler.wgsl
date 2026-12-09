// Samples the SDF interpreter (composer_sdf_lib.wgsl, appended) on chunk lattices for chunks.rs: one invocation per
// sample, `side^3` samples per chunk, chunks one after another in `out`.

struct U {
    // lattice origin (xyz) and step (w)
    lo: vec4f,
    // op count, chunk count, samples per side, deep stack (1) or not
    counts: vec4u,
    // sample offset in cells (xyz), culling margin (w, 0: none)
    offset: vec4f,
}

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> shapes: array<vec4f>;
@group(0) @binding(2) var<storage, read> ops: array<vec4f>;
// first lattice cell of each chunk (c * N)
@group(0) @binding(3) var<storage, read> chunk_origin: array<vec4i>;
@group(0) @binding(4) var<storage, read_write> out: array<f32>;

fn sdf_op_count() -> u32 {
    return u.counts.x;
}

@compute @workgroup_size(64)
fn cs_sample(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) groups: vec3u) {
    let side = u.counts.z;
    let per_chunk = side * side * side;
    let n = id.x + id.y * groups.x * 64u;
    if (n >= per_chunk * u.counts.y) { return; }
    let chunk = n / per_chunk;
    let s = n % per_chunk;
    let local = vec3f(f32(s % side), f32(s / side % side), f32(s / (side * side)));
    let p = u.lo.xyz + (vec3f(chunk_origin[chunk].xyz) + local + u.offset.xyz) * u.lo.w;
    sdf_cull = select(1e30, u.offset.w, u.offset.w > 0.0);
    sdf_deep = u.counts.w == 1u;
    out[n] = map(p);
}
