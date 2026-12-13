// The Composer view's screen-space effects over the finished picture (composer_gpu.rs runs them after the lighting or
// the resolve pass, before a see-through reference): ambient occlusion at half size from the picture's distances and
// normals, then one full-size pass that blurs it (not across depth steps), adds the curvature (ridges lighter, creases
// darker, as the mobile app's effects.wgsl) and multiplies the picture by both. Every surface gets them alike: marched
// shapes, layer meshes, the opaque reference, and pixels a quarter frame took from the frame before. The occlusion is
// blurred at half size in between.

// composer_view.wgsl's uniforms, field for field (the same buffer).
struct U {
    eye: vec4f,
    forward: vec4f,
    right: vec4f,
    up: vec4f,
    params: vec4f,
    counts: vec4u,
    box_lo: vec4f,
    // w: 1 for ambient occlusion
    box_hi: vec4f,
    settings: vec4f,
    lighting: array<vec4f, 4>,
    look: array<vec4f, 2>,
    frame: vec4f,
    previous: array<vec4f, 4>,
    // y: the curvature's amount (0: none); zw: the frame's jitter in pixels (composer_view.wgsl)
    meshes: vec4f,
}

@group(0) @binding(0) var<uniform> u: U;
// The picture's distance target: distance along the ray (1e30: background), 0.4 * shadow, the normal (octahedral).
@group(0) @binding(1) var picture: texture_2d<f32>;
// fs_occlusion's output (fs_blur reads it), or fs_blur's (fs_composite reads it), half size: occlusion (1 open), and
// the distance it was measured at.
@group(0) @binding(2) var occlusion: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return VsOut(vec4f(p * 2.0 - 1.0, 0.0, 1.0));
}

fn from_octahedral(e: vec2f) -> vec3f {
    var n = vec3f(e, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) { n = vec3f((1.0 - abs(n.yx)) * select(vec2f(-1.0), vec2f(1.0), n.xy >= vec2f(0.0)), n.z); }
    return normalize(n);
}

fn view_ray(at: vec2f) -> vec3f {
    let pixel = at + u.meshes.zw;
    let ndc = vec2f(pixel.x / u.frame.x * 2.0 - 1.0, 1.0 - pixel.y / u.frame.y * 2.0);
    let hs = u.params.y;
    return normalize(u.forward.xyz + u.right.xyz * (ndc.x * hs * u.params.x) + u.up.xyz * (ndc.y * hs));
}

fn load(p: vec2i) -> vec4f {
    return textureLoad(picture, clamp(p, vec2i(0), vec2i(u.frame.xy) - 1), 0);
}

const SAMPLES: i32 = 16;

// One pixel of each 2x2 square: how much of the hemisphere over it nearby surfaces cover, from points of the picture on
// a disc around it (out to a few percent of the scene's size, at most 48 pixels). A sample counts by how far above the
// surface's plane it is, fading out with distance, so a surface far behind an edge does not darken next to it (no
// halos). The disc's turn is one of 16 in a fixed 4x4 pattern, which fs_blur averages away: no noise, no flicker.
@fragment
fn fs_occlusion(in: VsOut) -> @location(0) vec2f {
    let q = vec2i(in.pos.xy);
    let at = q * 2;
    let here = load(at);
    let t = here.x;
    if (t >= 1e29) { return vec2f(1.0, 1e30); }
    let pixel = vec2f(at) + 0.5;
    let p = u.eye.xyz + view_ray(pixel) * t;
    let n = from_octahedral(here.zw);
    let pixel_size = 2.0 * u.params.y / u.frame.y;
    let radius_pixels = clamp(0.05 * length(u.box_hi.xyz - u.box_lo.xyz) / (t * pixel_size), 3.0, 48.0);
    let radius = radius_pixels * t * pixel_size;
    // 4x4 Bayer order: neighbouring pixels' discs turn far apart.
    let b = vec2u(q & vec2i(3));
    let bayer = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    let turn = bayer[b.x + 4u * b.y] / 16.0;
    var covered = 0.0;
    for (var i = 0; i < SAMPLES; i++) {
        let along = (f32(i) + turn) / f32(SAMPLES);
        let angle = 6.2831853 * (f32(i) * 0.618034 + turn);
        let s = pixel + vec2f(cos(angle), sin(angle)) * radius_pixels * (0.15 + 0.85 * along);
        let ts = load(vec2i(s)).x;
        if (ts >= 1e29) { continue; }
        let v = u.eye.xyz + view_ray(s) * ts - p;
        let d2 = dot(v, v);
        let falloff = max(1.0 - d2 / (radius * radius), 0.0);
        covered += max(dot(v, n) * inverseSqrt(d2 + 1e-12) - 0.1, 0.0) * falloff;
    }
    return vec2f(clamp(1.0 - 4.0 * covered / f32(SAMPLES), 0.0, 1.0), t);
}

// How fast the normal turns around pixel `p` on the screen: positive on a ridge, negative in a crease (effects.wgsl's
// `bend`). Not across a silhouette or a step in depth; fading towards the silhouette, where any round shape turns fast.
fn bend(p: vec2i, t: f32, n: vec3f) -> f32 {
    let k = max(i32(u.frame.y) / 280, 1);
    let left = load(p - vec2i(k, 0));
    let right = load(p + vec2i(k, 0));
    let above = load(p - vec2i(0, k));
    let below = load(p + vec2i(0, k));
    let depths = vec4f(left.x, right.x, above.x, below.x);
    if (any(abs(depths - vec4f(t)) > vec4f(t * 0.03))) { return 0.0; }
    let r = from_octahedral(right.zw);
    let l = from_octahedral(left.zw);
    let a = from_octahedral(above.zw);
    let b = from_octahedral(below.zw);
    let facing = -dot(n, u.forward.xyz);
    return (dot(r - l, u.right.xyz) + dot(a - b, u.up.xyz)) * smoothstep(0.1, 0.5, facing);
}

// The occlusion averaged over the 4x4 half-size pixels around (every turn of the pattern once: no noise left), those at
// about this one's distance.
@fragment
fn fs_blur(in: VsOut) -> @location(0) vec2f {
    let q = vec2i(in.pos.xy);
    let size = vec2i(textureDimensions(occlusion));
    let t = textureLoad(occlusion, q, 0).y;
    if (t >= 1e29) { return vec2f(1.0, 1e30); }
    var sum = 0.0;
    var weight = 0.0;
    for (var j = 0; j < 16; j++) {
        let o = textureLoad(occlusion, clamp(q + vec2i(j & 3, j >> 2) - 1, vec2i(0), size - 1), 0).xy;
        let w = max(1.0 - abs(o.y - t) / (0.02 * t), 0.0);
        sum += o.x * w;
        weight += w;
    }
    return vec2f(sum / weight, t);
}

// Blended as twice this times the picture: 0.5 leaves it as it is.
@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4f {
    let p = vec2i(in.pos.xy);
    let here = load(p);
    let t = here.x;
    if (t >= 1e29) { discard; }
    var f = 1.0;
    if (u.box_hi.w > 0.5) {
        // The four blurred half-size pixels around this one, weighted by how near they are and only those at about
        // this distance.
        let size = vec2i(textureDimensions(occlusion));
        let centre = in.pos.xy * 0.5 - 0.5;
        let base = vec2i(floor(centre));
        let along = centre - floor(centre);
        var sum = 0.0;
        var weight = 0.0;
        for (var j = 0; j < 4; j++) {
            let o = textureLoad(occlusion, clamp(base + vec2i(j & 1, j >> 1), vec2i(0), size - 1), 0).xy;
            let near = mix(1.0 - along, along, vec2f(f32(j & 1), f32(j >> 1)));
            let w = (near.x * near.y + 1e-3) * max(1.0 - abs(o.y - t) / (0.02 * t), 0.0);
            sum += o.x * w;
            weight += w;
        }
        if (weight > 1e-4) { f = sum / weight; }
    }
    let amount = u.meshes.y;
    if (amount > 0.0) {
        f *= 1.0 + clamp(bend(p, t, from_octahedral(here.zw)) * 0.9 * amount, -0.5 * amount, 0.6 * amount);
    }
    return vec4f(vec3f(0.5 * f), 1.0);
}
