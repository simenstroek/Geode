// Screen-space ambient occlusion and curvature, over the finished view: reads the normals and depths drawn by
// viewport.wgsl's `fs_normals` (at half the view's size), works out the occlusion at that size (`fs_occlusion`), and
// then how much darker or lighter each of the view's pixels gets (`fs`).

struct E {
    // the camera's x, y scale (viewport.wgsl `proj`)
    proj: vec2f,
    // 1: on
    occlusion: f32,
    curvature: f32,
    // how far occlusion looks, in the scene's units
    radius: f32,
}

@group(0) @binding(0) var<uniform> e: E;
// normal in the camera's frame (x right, y up, z towards the eye), and depth; depth 0 where nothing was drawn
@group(0) @binding(1) var surface: texture_2d<f32>;
// what `fs_occlusion` drew, and a sampler to read between its pixels
@group(0) @binding(2) var occlusion: texture_2d<f32>;
@group(0) @binding(3) var between: sampler;

struct Out {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

// One triangle over the whole view, at the far plane: the final pass keeps only the pixels in front of it, which are
// the model's.
@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Out(vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 1.0, 1.0), uv);
}

fn load(p: vec2i) -> vec4f {
    return textureLoad(surface, clamp(p, vec2i(0), vec2i(textureDimensions(surface)) - 1), 0);
}

// Where the surface seen at pixel `p` is, in the camera's frame.
fn place(p: vec2i, depth: f32) -> vec3f {
    let ndc = (vec2f(p) + 0.5) / vec2f(textureDimensions(surface)) * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0);
    return vec3f(ndc / e.proj * depth, -depth);
}

// How much of the sky above the surface at `p` other surfaces cover, 0 to 1: a spiral of samples, turned from pixel
// to pixel so its pattern reads as fine grain rather than bands.
fn covered(p: vec2i, here: vec4f, screen: vec2f) -> f32 {
    let n = normalize(here.xyz);
    let origin = place(p, here.w);
    let reach = clamp(e.radius * e.proj.y / here.w * 0.5 * f32(textureDimensions(surface).y), 2.0, 80.0);
    let turn = 6.2832 * fract(52.9829 * fract(dot(screen, vec2f(0.06711, 0.00584))));
    var sum = 0.0;
    for (var i = 0; i < 12; i++) {
        let t = (f32(i) + 0.5) / 12.0;
        let angle = turn + f32(i) * 2.39996;
        let q = p + vec2i(vec2f(cos(angle), sin(angle)) * reach * t);
        let there = load(q);
        if (there.w <= 0.0) { continue; }
        let to = place(q, there.w) - origin;
        let d = max(length(to), 1e-6);
        // Above the surface (not grazing it), and near enough to count.
        sum += max(dot(n, to) / d - 0.1, 0.0) * clamp(1.0 - d * d / (4.0 * e.radius * e.radius), 0.0, 1.0);
    }
    return clamp(sum / 12.0 * 3.0, 0.0, 1.0);
}

// How fast the normal turns around `p`: positive on a ridge, negative in a crease.
fn bend(p: vec2i, here: vec4f) -> f32 {
    // A few pixels either side, further on a bigger view, which also evens out the mesh's small bumps.
    let k = max(i32(textureDimensions(surface).y) / 280, 1);
    let left = load(p - vec2i(k, 0));
    let right = load(p + vec2i(k, 0));
    let above = load(p - vec2i(0, k));
    let below = load(p + vec2i(0, k));
    // Not across a silhouette or a step in depth, which would light up as a ridge.
    let depths = vec4f(left.w, right.w, above.w, below.w);
    if (any(abs(depths - vec4f(here.w)) > vec4f(here.w * 0.03))) { return 0.0; }
    // Fading towards the silhouette, where the normal turns fast on any round shape.
    return ((right.x - left.x) + (above.y - below.y)) * smoothstep(0.1, 0.5, here.z);
}

@fragment
fn fs_occlusion(in: Out) -> @location(0) vec4f {
    let p = vec2i(in.uv * vec2f(textureDimensions(surface)));
    let here = load(p);
    if (here.w <= 0.0) { return vec4f(0.0); }
    return vec4f(covered(p, here, in.pos.xy));
}

// The occlusion averaged over its neighbours, which takes the grain out.
fn occluded(uv: vec2f) -> f32 {
    let step = 0.75 / vec2f(textureDimensions(occlusion));
    var sum = 0.0;
    for (var i = 0; i < 4; i++) {
        let side = vec2f(f32(i & 1), f32(i >> 1)) * 2.0 - 1.0;
        sum += textureSampleLevel(occlusion, between, uv + side * step, 0.0).r;
    }
    return sum / 4.0;
}

// Blended as twice this times what is there: 0.5 changes nothing.
@fragment
fn fs(in: Out) -> @location(0) vec4f {
    let p = vec2i(in.uv * vec2f(textureDimensions(surface)));
    let here = load(p);
    if (here.w <= 0.0) { discard; }
    var f = 1.0;
    if (e.occlusion > 0.5) { f *= 1.0 - 0.85 * occluded(in.uv); }
    if (e.curvature > 0.5) { f *= 1.0 + clamp(bend(p, here) * 0.45, -0.25, 0.3); }
    return vec4f(vec3f(0.5 * f), 1.0);
}
