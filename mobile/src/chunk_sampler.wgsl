// Samples the SDF interpreter (composer_sdf_lib.wgsl, appended) on chunk lattices for chunks.rs: one invocation per
// sample, `side^3` samples per chunk, chunks one after another in `out`.

struct U {
    // lattice origin (xyz) and step (w)
    lo: vec4f,
    // op count, chunk count, samples per side, deep stack (1) or not
    counts: vec4u,
    // sample offset in cells (xyz), culling margin (w, 0: none)
    offset: vec4f,
    // x: the first chunk of this dispatch (chunks that share an op list are dispatched together)
    first: vec4u,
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
    let chunk = u.first.x + n / per_chunk;
    let s = n % per_chunk;
    let local = vec3f(f32(s % side), f32(s / side % side), f32(s / (side * side)));
    let p = u.lo.xyz + (vec3f(chunk_origin[chunk].xyz) + local + u.offset.xyz) * u.lo.w;
    sdf_cull = select(1e30, u.offset.w, u.offset.w > 0.0);
    sdf_deep = u.counts.w == 1u;
    out[chunk * per_chunk + s] = map(p);
}

// The surface colour at mesh vertices (the library's `surface_color`, as the desktop Composer draws) and, in alpha, how
// open the surface is there, one invocation per vertex; `points` holds each one's position and normal, `u.counts.y` is
// their number, and `u.lo.w` how far to look for what is in the way (0: not at all).
@group(0) @binding(5) var<storage, read> points: array<vec4f>;
@group(0) @binding(6) var<storage, read_write> colors: array<u32>;

@compute @workgroup_size(64)
fn cs_color(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) groups: vec3u) {
    let n = id.x + id.y * groups.x * 64u;
    if (n >= u.counts.y) { return; }
    let p = points[2u * n].xyz;
    sdf_deep = u.counts.w == 1u;
    var open = 1.0;
    if (u.lo.w > 0.0) { open = openness(p, points[2u * n + 1u].xyz, u.lo.w); }
    colors[n] = pack4x8unorm(vec4f(surface_color(p), open));
}

// Ambient occlusion from the field: at steps out along the normal the nearest surface should be the step away; where it
// is nearer, something else is in the way. Near steps count most.
fn openness(p: vec3f, n: vec3f, reach: f32) -> f32 {
    // Shapes further off than that cannot change what these samples find: their bounds tests skip them.
    sdf_cull = reach;
    var hidden = 0.0;
    var weight = 1.0;
    var total = 0.0;
    for (var i = 1; i <= 5; i++) {
        let h = reach * f32(i) / 5.0;
        hidden += weight * clamp((h - map(p + n * h)) / h, 0.0, 1.0);
        total += weight;
        weight *= 0.75;
    }
    return 1.0 - hidden / total;
}
