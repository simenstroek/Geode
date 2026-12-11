// Screen-space curvature, over the finished view: reads the normals and depths drawn by viewport.wgsl's `fs_normals`
// (at half the view's size) and works out how much darker or lighter each of the view's pixels gets.

// normal in the camera's frame (x right, y up, z towards the eye), and depth; depth 0 where nothing was drawn
@group(0) @binding(0) var surface: texture_2d<f32>;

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

// Blended as twice this times what is there: 0.5 changes nothing.
@fragment
fn fs(in: Out) -> @location(0) vec4f {
    let p = vec2i(in.uv * vec2f(textureDimensions(surface)));
    let here = load(p);
    if (here.w <= 0.0) { discard; }
    let f = 1.0 + clamp(bend(p, here) * 0.45, -0.25, 0.3);
    return vec4f(vec3f(0.5 * f), 1.0);
}
