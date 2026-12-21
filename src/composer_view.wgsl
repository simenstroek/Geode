// The SDF Composer's viewport: a ray marcher over the interpreter in composer_sdf_lib.wgsl (concatenated by
// composer_gpu.rs). The maths is the CPU evaluator's (sdf_model.rs), line for line.

struct U {
    eye: vec4f,
    forward: vec4f,
    right: vec4f,
    up: vec4f,
    // aspect, tan(fov / 2), far, selected shapes tint strength
    params: vec4f,
    // operation count, shape count, test point count, 0
    counts: vec4u,
    // the box around the drawn shapes: rays that miss it are not marched (box_lo.w: 1 for a stack deeper than the
    // registers; box_hi.w: 1 for ambient occlusion, which composer_post.wgsl draws)
    box_lo: vec4f,
    box_hi: vec4f,
    // march step limit, 1, 1 to smooth a still picture (composer_gpu.rs), culling margin
    settings: vec4f,
    // The viewport look, as the Noise graph's raymarch.wgsl takes it: [sun direction, strength], [sun colour, sky light],
    // [sky top], [sky bottom]; [colour, specular], [roughness, soft shadows, 0, 0]. Colours are linear.
    lighting: array<vec4f, 4>,
    look: array<vec4f, 2>,
    // The picture's size in pixels, how far apart a first-pass tile's rays get per unit along them, and which pixel of
    // each 2x2 square a quarter frame marches (0 to 3: x, then y).
    frame: vec4f,
    // The camera of the frame before (for fs_resolve): eye, forward, right (w: aspect * tan(fov / 2)), up (w: tan(fov / 2)).
    previous: array<vec4f, 4>,
    // x: 1 when the raster targets hold meshes (layers drawn as meshes, an opaque reference: composer_reference.wgsl);
    // y: the curvature's amount; zw: where in its pixel each ray goes this frame (a still view's jittered frames, else 0)
    meshes: vec4f,
    // The grid behind the shapes in an axis view: minor spacing, major spacing, 1 to draw it, 0.
    grid: vec4f,
}

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> shapes: array<vec4f>;
@group(0) @binding(2) var<storage, read> ops: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> test_points: array<vec4f>;
// The matcaps (matcap.rs, which adds `matcap_colour`); u.look[1].z picks one, 0 for none.
@group(0) @binding(6) var matcaps: texture_2d_array<f32>;
@group(0) @binding(7) var matcap_sampler: sampler;
// Where each tile's rays may start (fs_coarse), 1e30 where they all miss.
@group(0) @binding(8) var coarse: texture_2d<f32>;
const TILE: f32 = 8.0;
// The first pass's most steps: past them it stops where it is (a safe start). Its few rays run long chains of steps on a
// GPU they leave mostly idle, so the pixels' own rays take the rest faster (night-1214 log: 16 left silhouette holes
// where grazing rays ran out of steps, 64 gained little).
const COARSE_STEPS: i32 = 32;
// The frame before (colour, and distance along its rays, 1e30 for the background) and a quarter frame's marched pixels.
@group(0) @binding(9) var previous_color: texture_2d<f32>;
@group(0) @binding(10) var previous_distance: texture_2d<f32>;
@group(0) @binding(11) var quarter_color: texture_2d<f32>;
@group(0) @binding(12) var quarter_distance: texture_2d<f32>;

// The raster targets, full size: layer meshes and an opaque reference model. Their colour (display colours; alpha 1 on a
// layer mesh, 0.5 on the reference), normal, and distance from the eye (1e30 where there is none). The march ends at
// them and the lighting pass lights them like the marched surface.
@group(0) @binding(13) var layer_color: texture_2d<f32>;
@group(0) @binding(14) var layer_normal: texture_2d<f32>;
@group(0) @binding(15) var layer_distance: texture_2d<f32>;

// The frame before's and the quarter frame's surfaces (`Shaded.surface`), to light a pixel taken from the frame before
// for the view as it is now.
@group(0) @binding(16) var previous_surface: texture_2d<f32>;
@group(0) @binding(17) var quarter_surface: texture_2d<f32>;

// The G-buffer the march (fs_march, fs_march_quarter) leaves for the lighting pass (fs_light, fs_light_quarter): distance
// along the ray (1e30: the background), then the field's gradient (its length is the field's slope, a layer mesh's is
// its normal); 1 on a layer mesh.
@group(0) @binding(18) var gbuffer_geometry: texture_2d<f32>;
@group(0) @binding(19) var gbuffer_flags: texture_2d<f32>;

// A pixel of the picture: its colour; distance along the ray, then 0.4 * shadow,
// then the normal (octahedral); and the surface: albedo (linear), then 1 (-1: tinted under a matcap).
struct Shaded {
    @location(0) color: vec4f,
    @location(1) distance: vec4f,
    @location(2) surface: vec4f,
}

fn marched(color: vec4f, t: f32) -> Shaded {
    return Shaded(color, vec4f(t, 0.0, 0.0, 0.0), vec4f(0.0));
}

fn octahedral(n: vec3f) -> vec2f {
    let p = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    if (n.z >= 0.0) { return p; }
    return (1.0 - abs(p.yx)) * select(vec2f(-1.0), vec2f(1.0), p >= vec2f(0.0));
}

fn from_octahedral(e: vec2f) -> vec3f {
    var n = vec3f(e, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) { n = vec3f((1.0 - abs(n.yx)) * select(vec2f(-1.0), vec2f(1.0), n.xy >= vec2f(0.0)), n.z); }
    return normalize(n);
}

fn sdf_op_count() -> u32 {
    return u.counts.x;
}

// ---- tests: distances at given points ----

// settings.w: the march's culling margin in world units; 0 draws without bounds tests. `near` scales it for the shading
// taps (normals, shadows), which look further from the surface and need the true distance there.
fn cull_margin(scale: f32) -> f32 {
    return select(1e30, u.settings.w * scale, u.settings.w > 0.0);
}

@compute @workgroup_size(64)
fn cs_eval(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= u.counts.z) { return; }
    sdf_cull = cull_margin(1.0);
    sdf_deep = u.box_lo.w > 0.5;
    // counts.w 3: the owning shape instead of the distance (a test compares it with the patch builder's).
    if (u.counts.w == 3u) {
        test_points[id.x].w = f32(owner_shape(test_points[id.x].xyz));
        return;
    }
    // counts.w 4: the patch label (shape, copy, face, sides), its bits in place of the point.
    if (u.counts.w == 4u) {
        test_points[id.x] = bitcast<vec4f>(patch_label(test_points[id.x].xyz));
        return;
    }
    test_points[id.x].w = map(test_points[id.x].xyz);
}

// ---- drawing ----

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return VsOut(vec4f(p * 2.0 - 1.0, 0.0, 1.0), vec2f(p.x, 1.0 - p.y));
}

// The field's gradient; its length is 1 for an exact distance and less inside smooth blends.
// Tolerances grow with the size of a pixel where they are: `t` along the ray as the perspective view's lens sees it
// (an orthographic view's eye is far back behind a narrow lens: composer_render.rs, ORTHO_STRETCH).
fn lens(t: f32) -> f32 {
    return t * u.params.y / 0.42279322;
}

fn gradient_at(p: vec3f, t: f32) -> vec3f {
    let h = 0.0008 * (1.0 + lens(t));
    let k0 = vec3f(1.0, -1.0, -1.0);
    let k1 = vec3f(-1.0, -1.0, 1.0);
    let k2 = vec3f(-1.0, 1.0, -1.0);
    let k3 = vec3f(1.0, 1.0, 1.0);
    return (k0 * map(p + k0 * h) + k1 * map(p + k1 * h) + k2 * map(p + k2 * h) + k3 * map(p + k3 * h)) / (4.0 * h);
}

// A shape's distance on its own in world units: `shape_distance` is in its group's units, and the group scales that the
// march applies as ops are the reciprocal of the length of a row of its frame (groups scale evenly).
fn shape_world_distance(index: u32, p: vec3f) -> f32 {
    return shape_distance(index, p) / length(shapes[index * STRIDE].xyz);
}

// The distance to the nearest selected shape, and its mark: 1 selected (orange), 2 the active one of several (green).
fn selected_distance(p: vec3f) -> vec2f {
    var best = 1e30;
    var mark = 0.0;
    let count = u.counts.y;
    for (var i = 0u; i < count; i++) {
        let m = shapes[i * STRIDE + 11u].x;
        if (m > 0.5) {
            let d = abs(shape_world_distance(i, p));
            if (d < best) {
                best = d;
                mark = m;
            }
        }
    }
    return vec2f(best, mark);
}

const SELECTED_ORANGE: vec3f = vec3f(0.98, 0.58, 0.18);
const ACTIVE_GREEN: vec3f = vec3f(0.42, 0.85, 0.35);

fn mark_color(mark: f32) -> vec3f {
    return select(SELECTED_ORANGE, ACTIVE_GREEN, mark > 1.5);
}

// ---- patch view: which part of which shape the surface is, as quad_field's layout test cuts it ----

// The shape's own coordinates at `point`, after mirror and repeat folding, and a number for the copy `point` is in.
fn shape_local(index: u32, point: vec3f) -> vec4f {
    let base = index * STRIDE;
    var p = affine(base, point);
    let head = shapes[base + 6u];
    let mirror = u32(head.y);
    var copy = 0u;
    if ((mirror & 1u) != 0u) { if (p.x < 0.0) { copy |= 1u; } p.x = smooth_abs(p.x, head.z); }
    if ((mirror & 2u) != 0u) { if (p.y < 0.0) { copy |= 2u; } p.y = smooth_abs(p.y, head.z); }
    if ((mirror & 4u) != 0u) { if (p.z < 0.0) { copy |= 4u; } p.z = smooth_abs(p.z, head.z); }
    let local = affine(base + 3u, p);
    let repeat = u32(head.w);
    if (repeat == 1u) {
        let steps = shapes[base + 9u].xyz;
        let last = shapes[base + 10u].xyz - vec3f(1.0);
        let shifted = local + 0.5 * steps * last;
        let id = clamp(round(shifted / steps), vec3f(0.0), last);
        var cell = shifted - steps * id;
        let odd = vec3<i32>(id) & vec3<i32>(1);
        cell = select(cell, -cell, odd == vec3<i32>(1));
        return vec4f(cell, f32(copy + 8u * u32(id.x + 31.0 * id.y + 961.0 * id.z)));
    }
    if (repeat == 2u) {
        let a = shapes[base + 9u];
        let axis = u32(a.z);
        var r = local.zy;
        if (axis == 1u) { r = local.zx; }
        if (axis == 2u) { r = local.yx; }
        let angle_step = TAU / a.y;
        let id = floor(atan2(r.y, r.x) / angle_step);
        var best = 1e30;
        var out = vec4f(0.0);
        for (var k = 0; k < 2; k++) {
            let angle = angle_step * (id + f32(k));
            let turned = vec2f(cos(angle) * r.x + sin(angle) * r.y, -sin(angle) * r.x + cos(angle) * r.y);
            var q = vec3f(local.x, turned.y, turned.x - a.x);
            if (axis == 1u) { q = vec3f(turned.y, local.y, turned.x - a.x); }
            if (axis == 2u) { q = vec3f(turned.y, turned.x - a.x, local.z); }
            let d = brush_distance(u32(head.x), shapes[base + 7u].xyz, shapes[base + 8u], q);
            if (d < best) {
                best = d;
                out = vec4f(q, f32(copy + 8u * u32((id + f32(k) + 2.0 * a.y) % a.y)));
            }
        }
        return out;
    }
    return vec4f(local, f32(copy));
}

// The finite-difference step of `owner_shape` and how much more sensitive the join must be to a new side for it to take
// over: `OWNER_STEP` and `OWNER_MARGIN` in sdf_model.rs, which must be the same (a test reads them from here).
const OWNER_STEP: f32 = 1e-4;
const OWNER_MARGIN: f32 = 0.01;

// The shape that shapes the surface at `p`: of each join, the side its result is more sensitive to; on a tie (coincident
// faces) the side joined earlier. `accumulate_owner` in sdf_model.rs is the same rule, which the patch builder cuts by.
fn owner_shape(p: vec3f) -> u32 {
    var stack: array<f32, 32>;
    var owners: array<u32, 32>;
    var top = 0;
    let e = OWNER_STEP;
    for (var i = 0u; i < sdf_op_count(); i++) {
        let op = ops[i];
        let kind = u32(op.x);
        if (kind == 8u) {
            let plane = ops[i + 1u];
            if (dot(plane.xyz, p) + plane.w < 0.0) { stack[top] = 1e10; owners[top] = 0u; top++; i += 1u + u32(op.y); } else { i += 1u; }
        } else if (kind == 4u) {
            i += 2u;
        } else if (kind == 0u) {
            stack[top] = shape_distance(u32(op.y), p);
            owners[top] = u32(op.y);
            top++;
        } else if (kind == 3u) {
            stack[top - 1] = stack[top - 1] * op.y;
        } else {
            let a = stack[top - 1];
            let b = stack[top - 2];
            let mode = u32(op.y);
            let chamfer = kind == 2u;
            let by_a = abs(combine(mode, a + e, b, op.z, op.w, chamfer) - combine(mode, a - e, b, op.z, op.w, chamfer));
            let by_b = abs(combine(mode, a, b + e, op.z, op.w, chamfer) - combine(mode, a, b - e, op.z, op.w, chamfer));
            top--;
            stack[top - 1] = combine(mode, a, b, op.z, op.w, chamfer);
            if (by_a > by_b * (1.0 + OWNER_MARGIN)) { owners[top - 1] = owners[top]; }
        }
    }
    return owners[0];
}

// A box's round edges fill an axis at this share of its half extent: `FULL_ROUND` in sdf_model.rs.
const FULL_ROUND: f32 = 0.9;

// The longest of the half extents `e` (its axis) and how many times longer it is than the second longest, rounded to the
// nearest whole number and at least 1 (its y). `stretch_of` in sdf_model.rs is the same function.
fn stretch_of(e: vec3f) -> vec2u {
    var axis = 0u;
    if (e.y > e.x) { axis = 1u; }
    if (e.z > max(e.x, e.y)) { axis = 2u; }
    var second = 0.0;
    for (var k = 0u; k < 3u; k++) {
        if (k != axis) { second = max(second, e[k]); }
    }
    if (second < 1e-6) { return vec2u(axis, 1u); }
    let ratio = floor(e[axis] / second + 0.5 + 1e-3);
    return vec2u(axis, u32(clamp(ratio, 1.0, 32.0)));
}

// One patch per label: the owning shape, its copy, the face of a box, cylinder, polygon or prism, and the side of each of
// its axis planes. The rules are those of `face_and_axis_sides` in quadfield/patches.rs (the quad mesher's patch builder);
// change them in both.
//  - A cap (the flat end of a cylinder, polygon, prism, or a stretched box's long ends) is everything beyond the cap plane,
//    half the round width (at least 0.01) inside the cap face. The sides end at that plane. A point inside the shape's own
//    surface (a deboss floor) is measured on the shape shrunk by its depth.
//  - A box rounded right across an axis (edge round at least FULL_ROUND of its half extent there) has only the two faces
//    across that axis (or those across the axes so rounded): the others are only the rounding between them.
//  - A stretched shape (long extent / second longest rounds to n >= 2) has its long axis cut into n equal tiles (n + 1 when n is odd, so the middle plane stays a cut).
// The label at `p` as (shape, copy, face, sides); `patch_color` gives each label its own colour.
fn patch_label(p: vec3f) -> vec4u {
    let index = owner_shape(p);
    let kind = u32(shapes[index * STRIDE + 6u].x);
    if (kind == 5u) {
        // A spline's segments are one patch.
        return vec4u(u32(shapes[index * STRIDE + 4u].x), 0u, 0u, 0u);
    }
    // A lathe is one patch (it is not one of the patch builder's primitives).
    if (kind == 6u) { return vec4u(index, 0u, 0u, 0u); }
    let local = shape_local(index, p);
    let q = local.xyz;
    let h = shapes[index * STRIDE + 7u].xyz;
    let b = shapes[index * STRIDE + 8u];
    var e = h;
    if (kind == 4u) { e = vec3f(h.x, h.y, h.x); }
    let stretch = stretch_of(e);
    // The cap axis (3: none) and the width of the round edges around the cap.
    var cap = 3u;
    var round_width = 0.0;
    if (kind == 1u) {
        round_width = max(b.y, b.z);
        if (stretch.y >= 2u) { cap = stretch.x; }
    } else if (kind == 2u) {
        round_width = min(b.x, 0.999 * min(h.x, h.z));
        cap = 1u;
    } else if (kind == 3u) {
        round_width = b.x;
        cap = 2u;
    } else if (kind == 4u) {
        round_width = b.x;
        cap = 1u;
    }
    // A surface inside the shape's own (a deboss floor) is cut as on the shape shrunk by that depth: the cap plane moves
    // in with it and the round edges narrow (`is_on_cap_at` in sdf_model.rs).
    let depth = max(-brush_distance(kind, h, b, q), 0.0);
    var on_cap = false;
    if (cap < 3u) {
        let offset = min(max(0.5 * max(round_width - depth, 0.0), 0.01), 0.5 * e[cap]);
        on_cap = abs(q[cap]) > e[cap] - depth - offset;
    }
    var face = 0u;
    var across = 3u;
    if (on_cap) {
        across = cap;
        face = 1u + select(0u, 1u, q[cap] > 0.0);
        if (kind == 1u) { face = 1u + 2u * across + select(0u, 1u, q[across] > 0.0); }
    } else if (kind == 1u) {
        let d = abs(q) - h;
        // Faces with no flat part across an axis the round edges fill (a slot rounded right across its width) are only
        // the rounding between that axis's own two faces (`fully_rounded_at` in sdf_model.rs).
        let edge = max(b.z - depth, 0.0);
        var full = 0u;
        for (var k = 0u; k < 3u; k++) {
            if (k != cap && edge > 0.0 && edge >= FULL_ROUND * (h[k] - depth)) { full |= 1u << k; }
        }
        var best = -1e30;
        for (var k = 0u; k < 3u; k++) {
            if (k != cap && (full == 0u || (full & (1u << k)) != 0u) && d[k] > best) {
                best = d[k];
                across = k;
            }
        }
        face = 1u + 2u * across + select(0u, 1u, q[across] > 0.0);
    } else if (kind == 3u) {
        // The sides of the triangle: the bottom, then the slanted ones (+x, -x), whichever is furthest out.
        let norm = max(sqrt(4.0 * h.y * h.y + h.x * h.x), 1e-12);
        let n = vec2f(2.0 * h.y, h.x) / norm;
        let up = q.y + h.y;
        let right = n.x * (q.x - h.x) + n.y * up;
        let left = n.x * (-q.x - h.x) + n.y * up;
        face = 3u;
        if (right > -up && right >= left) { face = 4u; }
        if (left > -up && left > right) { face = 5u; }
    } else if (kind == 4u) {
        // The side between two neighbouring corners, counted round from +z.
        let sides_count = floor(b.z + 0.5) * select(1.0, 2.0, b.w < 0.999);
        let turns = atan2(q.x, q.z) / TAU;
        let k = min(floor((turns - floor(turns)) * sides_count), sides_count - 1.0);
        face = 3u + u32(min(k, 250.0));
    }
    var sides = 0u;
    for (var k = 0u; k < 3u; k++) {
        if (k != across && q[k] > 0.0) { sides |= 1u << k; }
    }
    if (stretch.y >= 2u && stretch.x != across) {
        let tiles = max(2u, stretch.y + (stretch.y & 1u));
        let at = floor((q[stretch.x] + e[stretch.x]) / (2.0 * e[stretch.x]) * f32(tiles));
        sides |= min(u32(max(at, 0.0)), tiles - 1u) << 3u;
    }
    return vec4u(index, u32(local.w), face, sides);
}

fn patch_color(p: vec3f) -> vec3f {
    let label = patch_label(p);
    // Each part hashed in turn, so no two labels share a colour by their numbers overlapping.
    var h = 2166136261u;
    for (var k = 0u; k < 4u; k++) {
        h = (h ^ label[k]) * 16777619u;
        h = (h ^ (h >> 15u)) * 2654435761u;
    }
    h = (h ^ (h >> 15u)) * 2246822519u;
    return 0.15 + 0.8 * vec3f(f32(h >> 24u), f32((h >> 16u) & 255u), f32((h >> 8u) & 255u)) / 255.0;
}

// The view ray through a point of the picture, in pixels from its top left.
fn view_ray(at: vec2f) -> vec3f {
    let pixel = at + u.meshes.zw;
    let ndc = vec2f(pixel.x / u.frame.x * 2.0 - 1.0, 1.0 - pixel.y / u.frame.y * 2.0);
    let hs = u.params.y;
    return normalize(u.forward.xyz + u.right.xyz * (ndc.x * hs * u.params.x) + u.up.xyz * (ndc.y * hs));
}

// Where a ray enters and leaves the scene's box grown by `grow` (entry past exit: it misses).
fn box_span(origin: vec3f, direction: vec3f, grow: f32) -> vec2f {
    let inverse = 1.0 / select(direction, vec3f(1e-9), abs(direction) < vec3f(1e-9));
    let t0 = (u.box_lo.xyz - grow - origin) * inverse;
    let t1 = (u.box_hi.xyz + grow - origin) * inverse;
    let near_t = max(max(min(t0.x, t1.x), min(t0.y, t1.y)), max(min(t0.z, t1.z), 0.0));
    let far_t = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), max(t0.z, t1.z));
    return vec2f(near_t, far_t);
}

// The first pass: one ray per TILE square through its middle, standing for all the square's rays, which stay within
// `cone` = frame.z * t of it. Where the field's distance is more than that, every one of them is clear by the
// difference, so the march steps by it; it stops where a surface may be that close, and that distance is where the
// square's own rays start. The box is grown by the widest the cone gets in it, so a ray of the square that enters the
// box is never before this one's start. 1e30: they all miss.
@fragment
fn fs_coarse(in: VsOut) -> @location(0) vec4f {
    let origin = u.eye.xyz;
    let direction = view_ray(in.pos.xy * TILE);
    let reach = length(origin - 0.5 * (u.box_lo.xyz + u.box_hi.xyz)) + 0.5 * length(u.box_hi.xyz - u.box_lo.xyz);
    let span = box_span(origin, direction, u.frame.z * reach);
    if (span.x > span.y) { return vec4f(1e30); }
    let far = min(u.params.z, span.y);
    var t = span.x;
    sdf_cull = cull_margin(1.0);
    sdf_deep = u.box_lo.w > 0.5;
    let steps = min(i32(u.settings.x), COARSE_STEPS);
    for (var i = 0; i < steps; i++) {
        let clear = map(origin + direction * t) * 0.85 - u.frame.z * t;
        if (clear < 0.0004 * (1.0 + lens(t))) { return vec4f(t); }
        t += clear;
        if (t > far) { return vec4f(1e30); }
    }
    return vec4f(t);
}

// The background at a pixel: the sky's gradient, and the grid in an axis view.
fn background_at(at: vec2f) -> vec3f {
    let sky = pow(mix(u.lighting[3].xyz, u.lighting[2].xyz, 1.0 - at.y / u.frame.y), vec3f(1.0 / 2.2));
    if (u.grid.z < 0.5) { return sky; }
    return grid_over(sky, at);
}

// How much a grid line of `spacing` covers the point `c` (world units along one axis), `pixel` world units across.
fn grid_line(c: f32, spacing: f32, pixel: f32) -> f32 {
    let off = abs(fract(c / spacing + 0.5) - 0.5) * spacing / pixel;
    return 1.0 - smoothstep(0.0, 1.0, off);
}

// The grid on the plane through the world's origin facing the view (the view looks down an axis, so the camera's
// right and up are world axes): minor lines faint and faded out where they would crowd, major lines brighter, and the
// axes through the origin in their colours.
fn grid_over(sky: vec3f, at: vec2f) -> vec3f {
    let direction = view_ray(at);
    let f = u.forward.xyz;
    let t = -dot(u.eye.xyz, f) / dot(direction, f);
    let p = u.eye.xyz + direction * t;
    let pixel = abs(t) * 2.0 * u.params.y / u.frame.y;
    let a = dot(p, u.right.xyz);
    let b = dot(p, u.up.xyz);
    let minor_fade = smoothstep(3.0, 8.0, u.grid.x / pixel);
    let major_fade = smoothstep(3.0, 8.0, u.grid.y / pixel);
    let minor = max(grid_line(a, u.grid.x, pixel), grid_line(b, u.grid.x, pixel)) * minor_fade;
    let major = max(grid_line(a, u.grid.y, pixel), grid_line(b, u.grid.y, pixel)) * major_fade;
    var color = mix(sky, vec3f(0.62), minor * 0.12);
    color = mix(color, vec3f(0.75), major * 0.28);
    // The line where a = 0 runs along the view's up: that world axis, in its colour (x red, y green, z blue).
    let axis_colors = mat3x3f(vec3f(0.9, 0.3, 0.3), vec3f(0.45, 0.8, 0.3), vec3f(0.3, 0.5, 0.95));
    let on_a = 1.0 - smoothstep(0.0, 1.0, abs(a) / pixel);
    let on_b = 1.0 - smoothstep(0.0, 1.0, abs(b) / pixel);
    color = mix(color, axis_colors * abs(u.up.xyz), on_a * 0.7);
    color = mix(color, axis_colors * abs(u.right.xyz), on_b * 0.7);
    return color;
}

struct GBuffer {
    @location(0) geometry: vec4f,
    @location(1) flags: vec4f,
}

// Pass 1 of a frame: the ray through pixel `at` marched, and the normal where it hits, into the G-buffer. Colour,
// shadow and lighting come after (`light_at`): kept out of the march's shader, they do not cost it registers (the
// gradient's taps cost it little; in the lighting pass they cost four times as much).
fn march_at(at: vec2f) -> GBuffer {
    let hit = march(at);
    if (hit.x >= 1e29) { return GBuffer(vec4f(1e30, 0.0, 0.0, 0.0), vec4f(0.0)); }
    // Culling with the march's margin is exact (a skipped node is further away than what it is joined to), so the
    // normal taps keep it; the colour's blend weights take the wider one (`colour`).
    sdf_cull = cull_margin(1.0);
    sdf_deep = u.box_lo.w > 0.5;
    // A mesh's normal is read by the lighting pass, from the raster targets.
    var gradient = vec3f(0.0);
    if (hit.y < 0.5) {
        gradient = gradient_at(u.eye.xyz + view_ray(at) * hit.x, hit.x);
    }
    return GBuffer(vec4f(hit.x, gradient), vec4f(hit.y, 0.0, 0.0, 0.0));
}

// Pass 2: the G-buffer's pixel `g`, which is picture pixel `at`, coloured and lit (shadow taps, matcap or
// lighting); a mesh's normal from the raster targets.
fn light_at(g: vec2i, at: vec2f) -> Shaded {
    let a = textureLoad(gbuffer_geometry, g, 0);
    if (a.x >= 1e29) { return marched(vec4f(background_at(at), 1.0), 1e30); }
    let on_mesh = textureLoad(gbuffer_flags, g, 0).x > 0.5;
    var gradient = a.yzw;
    if (on_mesh) { gradient = textureLoad(layer_normal, vec2i(at), 0).xyz; }
    return lit_surface(at, view_ray(at), a.x, gradient, on_mesh);
}

// A whole frame: every pixel.
@fragment
fn fs_march(in: VsOut) -> GBuffer {
    return march_at(in.pos.xy);
}

@fragment
fn fs_light(in: VsOut) -> Shaded {
    return light_at(vec2i(in.pos.xy), in.pos.xy);
}

// A quarter frame: one pixel of each 2x2 square, frame.w says which (the G-buffer's top left quarter holds them).
fn quarter_pixel(pos: vec2f) -> vec2f {
    let k = u32(u.frame.w);
    return floor(pos) * 2.0 + vec2f(f32(k & 1u), f32(k >> 1u)) + 0.5;
}

@fragment
fn fs_march_quarter(in: VsOut) -> GBuffer {
    let pixel = quarter_pixel(in.pos.xy);
    if (pixel.x >= u.frame.x || pixel.y >= u.frame.y) { return GBuffer(vec4f(1e30, 0.0, 0.0, 0.0), vec4f(0.0)); }
    return march_at(pixel);
}

@fragment
fn fs_light_quarter(in: VsOut) -> Shaded {
    let pixel = quarter_pixel(in.pos.xy);
    if (pixel.x >= u.frame.x || pixel.y >= u.frame.y) { return marched(vec4f(0.0), 1e30); }
    return light_at(vec2i(in.pos.xy), pixel);
}

// How unevenly the normals of the four marched pixels around a pixel may turn (|n00 - n10 - n01 + n11|) for it to take
// their mix: beyond, a rim or crease, fs_refine takes the field's normal. 0.3 flags ~2.5% of the picture at G2_Exp01
// close up, 0.1 ~5% for little more gain (night-1214 log).
const SPREAD: f32 = 0.3;

// How near the shapes (in pixels at its distance) a guess's point must be for this pixel's ray to meet them there
// (not widened by the slope between the marched pixels: off the surface across a slant, the field is still small).
const ON_SURFACE: f32 = 1.5;

// Where a point was in the frame before, in its pixels (x < 0: behind its camera), and how far from its eye.
fn previous_pixel(point: vec3f) -> vec3f {
    let v = point - u.previous[0].xyz;
    let z = dot(v, u.previous[1].xyz);
    if (z <= 1e-6) { return vec3f(-1.0, -1.0, 0.0); }
    let ndc = vec2f(dot(v, u.previous[2].xyz) / (z * u.previous[2].w), dot(v, u.previous[3].xyz) / (z * u.previous[3].w));
    return vec3f((ndc.x + 1.0) * 0.5 * u.frame.x, (1.0 - ndc.y) * 0.5 * u.frame.y, length(v));
}

// The full picture after a quarter frame: its marched pixels as they are, the others from the frame before. For those,
// each nearby marched pixel's distance is tried as this pixel's: the point it gives is looked up in the frame before,
// which is taken when it saw a surface that far from its eye there (a surface continues smoothly into this pixel, or
// this pixel sees the same surface as the frame before did) and this pixel's ray does meet a surface there; it is lit
// for the view now. A layer mesh or the reference where no shape is in front is lit from the raster targets. Where none does (along edges, or a surface uncovered by the move), a nearby marched pixel stands
// in, so a moving view is a little coarse along such edges until it stops.
// The rims and creases fs_resolve took from the frame before (surface.a ±2: where the surface turns fast between the
// marched pixels around them), with the field's own normal (four taps: in fs_resolve they would slow every pixel by a
// fifth through its registers), lit again. The picture's distances are a copy (in the G-buffer's distance target), its
// surfaces read in place (`quarter_surface`); other pixels are left as they are.
@fragment
fn fs_refine(in: VsOut) -> Refined {
    let pixel = vec2i(in.pos.xy);
    let surface = textureLoad(quarter_surface, pixel, 0);
    if (abs(surface.a) < 1.5) { discard; }
    let d = textureLoad(gbuffer_geometry, pixel, 0);
    let t = d.x;
    let direction = view_ray(in.pos.xy);
    sdf_cull = cull_margin(1.0);
    sdf_deep = u.box_lo.w > 0.5;
    let gradient = gradient_at(u.eye.xyz + direction * t, t);
    if (dot(gradient, gradient) <= 0.0) { discard; }
    let n = normalize(gradient);
    return Refined(vec4f(light(direction, n, surface.rgb, d.y / 0.4, surface.a < 0.0), 1.0), vec4f(t, d.y, octahedral(n)));
}

struct Refined {
    @location(0) color: vec4f,
    @location(1) distance: vec4f,
}

@fragment
fn fs_resolve(in: VsOut) -> Shaded {
    let pixel = vec2i(in.pos.xy);
    let square = pixel / 2;
    let k = u32(u.frame.w);
    let own = textureLoad(quarter_color, square, 0);
    if (all(vec2u(pixel & vec2i(1)) == vec2u(k & 1u, k >> 1u))) { return Shaded(own, textureLoad(quarter_distance, square, 0), textureLoad(quarter_surface, square, 0)); }
    // Nothing marched in this tile, and no layer mesh here: the background.
    let no_mesh = u.meshes.x < 0.5 || textureLoad(layer_distance, pixel, 0).r >= 1e29;
    if (no_mesh && textureLoad(coarse, vec2i(in.pos.xy / TILE), 0).r >= 1e29) {
        return marched(vec4f(background_at(in.pos.xy), 1.0), 1e30);
    }
    let direction = view_ray(in.pos.xy);
    let quarter_size = vec2i(textureDimensions(quarter_distance));
    let pixel_size = 2.0 * u.params.y / u.frame.y;
    var best = 1e30;
    var any_surface = false;
    // Between the four marched pixels around this one, 1 / distance is linear across a flat surface: the best guess on
    // a surface seen at a slant, where each of them alone is too near or too far.
    let offset = vec2f(f32(k & 1u), f32(k >> 1u));
    let g = (in.pos.xy - 0.5 - offset) * 0.5;
    let g0 = vec2i(floor(g));
    let f = g - floor(g);
    var corners = vec4f(0.0);
    for (var c = 0; c < 4; c++) {
        corners[c] = textureLoad(quarter_distance, clamp(g0 + vec2i(c & 1, c >> 1), vec2i(0), quarter_size - 1), 0).r;
    }
    var between = 1e30;
    // How much the distance changes across a pixel here: the frame before is looked up at its nearest pixel, up to half
    // a pixel off, which on a surface seen at a slant is that much nearer or further. At most 5% (an edge between two
    // surfaces is not a slope).
    var slope = 0.0;
    if (all(corners < vec4f(1e29))) {
        let inverse = 1.0 / corners;
        between = 1.0 / mix(mix(inverse.x, inverse.y, f.x), mix(inverse.z, inverse.w, f.x), f.y);
        slope = min(max(max(corners.x, corners.y), max(corners.z, corners.w)) - min(min(corners.x, corners.y), min(corners.z, corners.w)), 0.05 * between) * 0.5;
    }
    var found = marched(own, 1e30);
    // How far from its pixel's middle the taken pixel of the frame before saw the point.
    var shift = 1.0;
    // The eleven guesses: that, the nine nearest marched pixels', then what the frame before saw at this pixel (exact
    // while the view stands still). However many frames ago its pixel was marched: the distance is this frame's guess,
    // checked against the field below, and the normal is this frame's (no drift from copying on). (Taking only pixels
    // marched at most two frames before left whole columns to the stand-in below while orbiting: night-1214 log.)
    for (var i = 0; i < 11; i++) {
        var t = textureLoad(previous_distance, pixel, 0).r;
        if (i == 0) { t = between; }
        if (i > 0 && i < 10) { t = textureLoad(quarter_distance, clamp(square + vec2i((i - 1) % 3 - 1, (i - 1) / 3 - 1), vec2i(0), quarter_size - 1), 0).r; }
        if (t >= 1e29) { continue; }
        any_surface = true;
        let before = previous_pixel(u.eye.xyz + direction * t);
        if (before.x < 0.0 || before.y < 0.0 || before.x >= u.frame.x || before.y >= u.frame.y) { continue; }
        let seen = textureLoad(previous_distance, vec2i(before.xy), 0);
        let off = abs(seen.x - before.z);
        if (off < before.z * (0.01 + 3.0 * pixel_size) + slope && off < best) {
            best = off;
            shift = length(before.xy - floor(before.xy) - 0.5);
            found = Shaded(vec4f(0.0), vec4f(t, seen.yzw), textureLoad(previous_surface, vec2i(before.xy), 0));
        }
    }
    // No pixel of the frame before agrees (on a surface seen at a slant, or where it showed something else, as a mesh
    // behind: without this, such a pixel showed it again every frame): the 1 / distance mix of the marched pixels
    // around, in the colour of the nearest of them to it, as fs_upsample does.
    if (best >= 1e29 && between < 1e29) {
        var closest = 0;
        for (var c = 1; c < 4; c++) {
            if (abs(corners[c] - between) < abs(corners[closest] - between)) { closest = c; }
        }
        let at = clamp(g0 + vec2i(closest & 1, closest >> 1), vec2i(0), quarter_size - 1);
        let taken = textureLoad(quarter_distance, at, 0);
        found = Shaded(vec4f(0.0), vec4f(between, taken.yzw), textureLoad(quarter_surface, at, 0));
        best = 0.0;
        shift = 1.0;
    }
    // The best guess is taken if this pixel's ray does meet the shapes there (a guess from a neighbour across an edge
    // agrees with the frame before but is in the air) in front of any mesh.
    let t = found.distance.x;
    let near = t * pixel_size * 1.5 + slope;
    var mesh_t = 1e30;
    if (u.meshes.x > 0.5) { mesh_t = textureLoad(layer_distance, pixel, 0).r; }
    sdf_cull = cull_margin(1.0);
    sdf_deep = u.box_lo.w > 0.5;
    if (best < 1e29 && t < mesh_t && abs(map(u.eye.xyz + direction * t)) < t * pixel_size * ON_SURFACE) {
        // The normal from the marched pixels around this one on the same surface (exact for this frame: the frame
        // before's, copied on from pixel to pixel, lags the move by up to half a pixel each time); the frame before's
        // where none is (an edge), or where the frame before saw this very point (the view stands still).
        var sum = vec3f(0.0);
        // n00 - n10 - n01 + n11: 0 where the normal turns evenly between them (a mix is right), large on a rim.
        var twist = vec3f(0.0);
        var count = 0;
        for (var c = 0; c < 4; c++) {
            let corner = textureLoad(quarter_distance, clamp(g0 + vec2i(c & 1, c >> 1), vec2i(0), quarter_size - 1), 0);
            let w = mix(1.0 - f, f, vec2f(f32(c & 1), f32(c >> 1)));
            if (abs(corner.x - t) < near) {
                let n = from_octahedral(corner.zw);
                sum += (w.x * w.y + 1e-3) * n;
                twist += select(-n, n, c == 0 || c == 3);
                count++;
            }
        }
        found.surface.a = sign(found.surface.a);
        if (shift > 0.05 && dot(sum, sum) > 1e-8) {
            found.distance = vec4f(found.distance.xy, octahedral(normalize(sum)));
            // The surface turns fast between them, or this is an edge: fs_refine takes the field's own normal.
            if (length(twist) > SPREAD) { found.surface.a = 2.0 * sign(found.surface.a); }
        }
        // Lit for the view as it is now: a matcap, highlights and the rim turn with the view, and a copy of the frame
        // before's colour would not match the marched pixels next to it.
        let surface = found.surface;
        let lit = light(direction, from_octahedral(found.distance.zw), surface.rgb, found.distance.y / 0.4, surface.a < 0.0);
        found.color = vec4f(lit, 1.0);
        return found;
    }
    // A layer mesh or the opaque reference: lit from the raster targets, which hold every pixel every frame (`colour`'s
    // mesh colours, without its interpreter code), its shadow the frame before's where that saw it (not traced again:
    // with shadows on, tracing them every orbit frame made orbiting slower than whole frames).
    if (mesh_t < 1e29) {
        var shadow = 1.0;
        if (best < 1e29 && abs(t - mesh_t) < near) { shadow = found.distance.y / 0.4; }
        return raster_lit(pixel, direction, mesh_t, shadow);
    }
    // No surface near this pixel: the background.
    if (!any_surface) { return marched(vec4f(background_at(in.pos.xy), 1.0), 1e30); }
    // Else this ray passes the surface the guess was on (an edge), or the move uncovered a surface: the furthest of the
    // four marched pixels around this one stands in (the background, or the surface behind the edge). Marching here
    // instead costs more than a whole frame: one such pixel holds up all those the GPU runs with it (and in a pass of
    // their own, these few hundred grazing rays still cost 5-6 ms: night-1214 log).
    var far = clamp(g0, vec2i(0), quarter_size - 1);
    for (var c = 1; c < 4; c++) {
        let at = clamp(g0 + vec2i(c & 1, c >> 1), vec2i(0), quarter_size - 1);
        if (textureLoad(quarter_distance, at, 0).r > textureLoad(quarter_distance, far, 0).r) { far = at; }
    }
    let far_distance = textureLoad(quarter_distance, far, 0);
    if (far_distance.x >= 1e29) { return marched(vec4f(background_at(in.pos.xy), 1.0), 1e30); }
    return Shaded(textureLoad(quarter_color, far, 0), far_distance, textureLoad(quarter_surface, far, 0));
}

// A layer mesh's or the opaque reference's pixel lit from the raster targets (`colour`'s mesh colours, without its
// interpreter code), with a shadow known from elsewhere (1: none).
fn raster_lit(pixel: vec2i, direction: vec3f, mesh_t: f32, shadow: f32) -> Shaded {
    let raster = textureLoad(layer_color, pixel, 0);
    var albedo = u.look[0].xyz;
    let reference = raster.a < 0.75;
    if (reference) {
        albedo = pow(raster.rgb, vec3f(2.2));
    } else if (u.counts.w == 1u || u.counts.w == 2u) {
        albedo = pow(raster.rgb, vec3f(2.2)) * u.look[0].xyz / vec3f(0.8, 0.78, 0.74);
    }
    let n = normalize(textureLoad(layer_normal, pixel, 0).xyz);
    return Shaded(vec4f(light(direction, n, albedo, shadow, reference), 1.0), vec4f(mesh_t, 0.4 * min(shadow, 0.999), octahedral(n)), vec4f(albedo, select(1.0, -1.0, reference)));
}

// How near (in pixels) to the nearest marched pixel's surface an edge pixel's ray must pass to show it (fs_upsample).
const UPSAMPLE_EDGE: f32 = 0.5;

// A whole picture from a quarter frame alone (no frame before: the scene changed, as while a slider or the gizmo is
// dragged): each pixel the quarter frame did not march takes, of the 1 / distance mix of the four marched pixels around
// it, the nearest of them and the furthest, the first that this pixel's ray meets (one field tap); the normal mixed from
// those of the four on that surface, the colour and shadow of the nearest of them; lit for its own ray. Where none
// holds (an edge the ray passes), the furthest stands in. Rims and edges are marked for fs_refine.
@fragment
fn fs_upsample(in: VsOut) -> Shaded {
    let pixel = vec2i(in.pos.xy);
    let square = pixel / 2;
    let k = u32(u.frame.w);
    if (all(vec2u(pixel & vec2i(1)) == vec2u(k & 1u, k >> 1u))) { return Shaded(textureLoad(quarter_color, square, 0), textureLoad(quarter_distance, square, 0), textureLoad(quarter_surface, square, 0)); }
    var mesh_t = 1e30;
    if (u.meshes.x > 0.5) { mesh_t = textureLoad(layer_distance, pixel, 0).r; }
    if (mesh_t >= 1e29 && textureLoad(coarse, vec2i(in.pos.xy / TILE), 0).r >= 1e29) {
        return marched(vec4f(background_at(in.pos.xy), 1.0), 1e30);
    }
    let direction = view_ray(in.pos.xy);
    let quarter_size = vec2i(textureDimensions(quarter_distance));
    let pixel_size = 2.0 * u.params.y / u.frame.y;
    let offset = vec2f(f32(k & 1u), f32(k >> 1u));
    let g = (in.pos.xy - 0.5 - offset) * 0.5;
    let g0 = vec2i(floor(g));
    let f = g - floor(g);
    var corners = vec4f(0.0);
    var nearest = 0;
    var furthest = 0;
    for (var c = 0; c < 4; c++) {
        corners[c] = textureLoad(quarter_distance, clamp(g0 + vec2i(c & 1, c >> 1), vec2i(0), quarter_size - 1), 0).r;
        if (corners[c] < corners[nearest]) { nearest = c; }
        if (corners[c] > corners[furthest]) { furthest = c; }
    }
    var between = 1e30;
    var slope = 0.0;
    if (all(corners < vec4f(1e29))) {
        let inverse = 1.0 / corners;
        between = 1.0 / mix(mix(inverse.x, inverse.y, f.x), mix(inverse.z, inverse.w, f.x), f.y);
        slope = min(corners[furthest] - corners[nearest], 0.05 * between) * 0.5;
    }
    sdf_cull = cull_margin(1.0);
    sdf_deep = u.box_lo.w > 0.5;
    var t = 1e30;
    var edge = false;
    for (var i = 0; i < 2; i++) {
        let guess = select(corners[nearest], between, i == 0);
        if (guess >= 1e29 || guess >= mesh_t) { continue; }
        // The nearest marched pixel's surface (an edge) only if this ray is close to meeting it: the march's own
        // threshold is far tighter, and a looser one grows silhouettes in a comb along the marched pixels' rows.
        if (abs(map(u.eye.xyz + direction * guess)) < guess * pixel_size * select(UPSAMPLE_EDGE, ON_SURFACE, i == 0)) {
            t = guess;
            edge = i > 0;
            break;
        }
    }
    if (t >= 1e29) {
        if (mesh_t < 1e29) { return raster_lit(pixel, direction, mesh_t, 1.0); }
        // The ray passes the nearer surface: the furthest marched pixel stands in (the background, or what is behind).
        let far = clamp(g0 + vec2i(furthest & 1, furthest >> 1), vec2i(0), quarter_size - 1);
        let far_distance = textureLoad(quarter_distance, far, 0);
        if (far_distance.x >= 1e29) { return marched(vec4f(background_at(in.pos.xy), 1.0), 1e30); }
        return Shaded(textureLoad(quarter_color, far, 0), far_distance, textureLoad(quarter_surface, far, 0));
    }
    let near = t * pixel_size * 1.5 + slope;
    var sum = vec3f(0.0);
    var twist = vec3f(0.0);
    var closest = nearest;
    for (var c = 0; c < 4; c++) {
        let corner = textureLoad(quarter_distance, clamp(g0 + vec2i(c & 1, c >> 1), vec2i(0), quarter_size - 1), 0);
        let w = mix(1.0 - f, f, vec2f(f32(c & 1), f32(c >> 1)));
        if (abs(corner.x - t) < near) {
            let n = from_octahedral(corner.zw);
            sum += (w.x * w.y + 1e-3) * n;
            twist += select(-n, n, c == 0 || c == 3);
        }
        if (abs(corner.x - t) < abs(corners[closest] - t)) { closest = c; }
    }
    let at = clamp(g0 + vec2i(closest & 1, closest >> 1), vec2i(0), quarter_size - 1);
    let taken = textureLoad(quarter_distance, at, 0);
    var surface = textureLoad(quarter_surface, at, 0);
    var n = from_octahedral(taken.zw);
    if (dot(sum, sum) > 1e-8) { n = normalize(sum); }
    surface.a = sign(surface.a);
    if (edge || length(twist) > SPREAD) { surface.a *= 2.0; }
    return Shaded(vec4f(light(direction, n, surface.rgb, taken.y / 0.4, surface.a < 0.0), 1.0), vec4f(t, taken.y, octahedral(n)), surface);
}

// How far along the ray through pixel `at` it meets a surface (1e30: none), then 1 where that is a layer mesh's.
fn march(at: vec2f) -> vec2f {
    let direction = view_ray(at);
    let origin = u.eye.xyz;
    // A mesh in front (a layer's or the opaque reference) ends the march there, and stands where it finds nothing.
    var mesh_t = 1e30;
    if (u.meshes.x > 0.5) { mesh_t = textureLoad(layer_distance, vec2i(at), 0).r; }
    let span = box_span(origin, direction, 0.0);
    let start = textureLoad(coarse, vec2i(at / TILE), 0).r;
    var t = mesh_t;
    var on_mesh = mesh_t < 1e29;
    if (span.x <= span.y && start < 1e29) {
        let far = min(min(u.params.z, span.y), mesh_t);
        var m = max(span.x, start);
        sdf_cull = cull_margin(1.0);
        sdf_deep = u.box_lo.w > 0.5;
        let steps = i32(u.settings.x);
        for (var i = 0; i < steps; i++) {
            let d = map(origin + direction * m);
            if (d < 0.0004 * (1.0 + lens(m))) {
                t = m;
                on_mesh = false;
                break;
            }
            m += max(d * 0.85, 0.0002);
            if (m > far) { break; }
        }
    }
    return vec2f(t, select(0.0, 1.0, on_mesh));
}

// The albedo at surface point `p` (`t` along the ray through pixel `at`), then 1 where it shows through a matcap: the
// marched shapes', or (`on_mesh`) a layer mesh's or the reference's, from the raster targets (no selection or patch
// colours: it is not the layer edited). The reference keeps its own colour, also under a matcap.
fn colour(at: vec2f, p: vec3f, t: f32, on_mesh: bool) -> vec4f {
    // File colours are display colours; the material colour is linear, as in the Noise graph.
    var albedo = u.look[0].xyz;
    let shapes_colored = u.counts.w == 1u || (on_mesh && u.counts.w == 2u);
    if (on_mesh) {
        let raster = textureLoad(layer_color, vec2i(at), 0);
        if (raster.a < 0.75) { return vec4f(pow(raster.rgb, vec3f(2.2)), 1.0); }
        if (shapes_colored) { albedo = pow(raster.rgb, vec3f(2.2)) * u.look[0].xyz / vec3f(0.8, 0.78, 0.74); }
    } else if (u.counts.w == 1u) {
        sdf_cull = cull_margin(40.0);
        // The Material colour tints the file's colours (the default material colour leaves them as they are);
        // before, it was only used with the colours off, so picking one did nothing.
        albedo = pow(surface_color(p), vec3f(2.2)) * u.look[0].xyz / vec3f(0.8, 0.78, 0.74);
    }
    let nearest_selected = selected_distance(p);
    let selected = !on_mesh && u.params.w > 0.5 && nearest_selected.x < 0.0025 * (1.0 + lens(t));
    if (!on_mesh && u.counts.w == 2u) {
        albedo = pow(patch_color(p), vec3f(2.2));
    }
    if (selected) {
        albedo = pow(mark_color(nearest_selected.y), vec3f(2.2));
    }
    return vec4f(albedo, select(0.0, 1.0, (!on_mesh && u.counts.w == 2u) || selected));
}

// The lit surface `t` along the ray `direction` through pixel `at`, whose field `gradient` (or layer mesh normal) the
// march found: its colour and shadow from the field, then `light`. (Ambient occlusion is screen-space, over the finished
// picture: composer_post.wgsl.)
fn lit_surface(at: vec2f, direction: vec3f, t: f32, gradient: vec3f, on_mesh: bool) -> Shaded {
    let p = u.eye.xyz + direction * t;
    let c = colour(at, p, t, on_mesh);
    sdf_cull = cull_margin(1.0);
    sdf_deep = u.box_lo.w > 0.5;
    let n = normalize(gradient);
    let sun = u.lighting[0].xyz;
    let diffuse = max(dot(n, sun), 0.0);
    // Soft shadow towards the sun, in steps scaled to the scene.
    var shadow = 1.0;
    if (u.look[1].y > 0.5 && diffuse > 0.0) {
        let size = length(u.box_hi.xyz - u.box_lo.xyz);
        let start = p + n * 0.002 * size;
        var s = 0.01 * size;
        for (var k = 0; k < 48; k++) {
            let d = map(start + sun * s);
            shadow = min(shadow, 8.0 * d / s);
            s += clamp(d, 0.004 * size, 0.1 * size);
            if (shadow < 0.0 || s > 1.5 * size) { break; }
        }
        shadow = clamp(shadow, 0.0, 1.0);
    }
    let tinted = c.a > 0.5;
    let color = light(direction, n, c.rgb, shadow, tinted);
    return Shaded(vec4f(color, 1.0), vec4f(t, 0.4 * min(shadow, 0.999), octahedral(n)), vec4f(c.rgb, select(1.0, -1.0, tinted)));
}

// A surface's display colour seen along `direction`, from what it is (normal, albedo, shadow; `tinted`: the
// albedo shows through a matcap, for the selection and the patch colours).
fn light(direction: vec3f, n: vec3f, albedo: vec3f, shadow: f32, tinted: bool) -> vec3f {
    if (u.look[1].z > 0.5) {
        // The matcap in place of material and lighting (display colours).
        let seen = vec2f(dot(n, u.right.xyz), dot(n, u.up.xyz));
        var mc = pow(matcap_colour(u.look[1].z, seen), vec3f(2.2));
        if (tinted) {
            mc = mc * albedo / 0.6;
        }
        return min(pow(max(mc, vec3f(0.0)), vec3f(1.0 / 2.2)), vec3f(1.0));
    }
    // raymarch.wgsl's shading, with the rim kept.
    let sun = u.lighting[0].xyz;
    let diffuse = max(dot(n, sun), 0.0);
    let rim = pow(1.0 - max(dot(n, -direction), 0.0), 3.0) * 0.15;
    let rough = max(u.look[1].x, 0.05);
    let h = normalize(sun - direction);
    let spec = u.look[0].w * pow(max(dot(n, h), 0.0), 2.0 / (rough * rough)) * (0.15 + 0.85 * shadow) * select(0.0, 1.0, diffuse > 0.0);
    let r = reflect(direction, n);
    let env = mix(u.lighting[3].xyz, u.lighting[2].xyz, r.y * 0.5 + 0.5) * 3.0 * u.lighting[1].w;
    let sky = 0.5 + 0.5 * n.y;
    let lit = albedo * (diffuse * shadow * 0.9 * u.lighting[0].w * u.lighting[1].xyz + sky * 0.25 * u.lighting[1].w + rim) + vec3f(spec * u.lighting[0].w) + env * u.look[0].w * (1.0 - rough);
    return min(pow(max(lit, vec3f(0.0)), vec3f(1.0 / 2.2)), vec3f(1.0));
}

// ---- the selected shapes' outline ----

// The most selected shapes the outline follows (the first ones in the scene).
const OUTLINE_SHAPES: u32 = 16u;
// The outline's half width in pixels, and how much of it shows where the shape is behind or inside the picture's surface.
const OUTLINE_WIDTH: f32 = 1.25;
const OUTLINE_HIDDEN: f32 = 0.5;
// The faint fill over the part of a selected shape that is hidden behind or inside the picture's surface.
const OUTLINE_FILL: f32 = 0.14;

// Over the finished picture: the silhouette of the selected shapes on their own (each with its own rounding, mirrors and
// repeats, not as they join the rest), so a subtracted, intersected or buried shape shows where it is. The ray is marched
// against those shapes only; the closest it passes to them, in pixels (the distance over the distance along the ray, with
// the estimate between steps of soft shadows), is the outline. Dimmer where that point is behind the picture's surface,
// and a faint fill where the ray meets the shape behind it.
@fragment
fn fs_outline(in: VsOut) -> @location(0) vec4f {
    var picked: array<u32, OUTLINE_SHAPES>;
    var count = 0u;
    for (var i = 0u; i < u.counts.y && count < OUTLINE_SHAPES; i++) {
        if (shapes[i * STRIDE + 11u].x > 0.5) {
            picked[count] = i;
            count++;
        }
    }
    if (count == 0u) { discard; }
    let direction = view_ray(in.pos.xy);
    let origin = u.eye.xyz;
    let pixel_size = 2.0 * u.params.y / u.frame.y;
    let scene_t = textureLoad(previous_distance, vec2i(in.pos.xy), 0).r;
    let far = u.params.z;
    var t = 0.0;
    var previous = 1e30;
    var closest = 1e30;
    var closest_t = 0.0;
    var hit = -1.0;
    var hit_mark = 1.0;
    var closest_mark = 1.0;
    for (var step = 0; step < 160; step++) {
        let p = origin + direction * t;
        var d = 1e30;
        var mark = 1.0;
        for (var k = 0u; k < count; k++) {
            let dk = shape_world_distance(picked[k], p);
            if (dk < d) {
                d = dk;
                mark = shapes[picked[k] * STRIDE + 11u].x;
            }
        }
        if (d < 0.0004 * (1.0 + lens(t))) {
            hit = t;
            hit_mark = mark;
            break;
        }
        // How close the ray came between this step and the one before (Aaltonen's soft shadow estimate).
        let y = select(0.0, d * d / (2.0 * previous), previous < 1e29);
        let across = sqrt(max(d * d - y * y, 0.0));
        let ratio = across / max(t - y, 1e-6);
        if (ratio < closest) {
            closest = ratio;
            closest_t = t;
            closest_mark = mark;
        }
        previous = d;
        t += max(d * 0.9, 0.0002 * (1.0 + lens(t)));
        if (t > far) { break; }
    }
    if (hit >= 0.0) {
        // Inside the silhouette: a fill only where the picture's surface is in front of the shape.
        if (hit > scene_t * 1.0005) { return vec4f(mark_color(hit_mark), OUTLINE_FILL); }
        discard;
    }
    let pixels = closest / pixel_size;
    let alpha = 1.0 - smoothstep(OUTLINE_WIDTH - 0.75, OUTLINE_WIDTH + 0.75, pixels);
    if (alpha <= 0.0) { discard; }
    let hidden = closest_t > scene_t * 1.0005;
    return vec4f(mark_color(closest_mark), alpha * select(1.0, OUTLINE_HIDDEN, hidden));
}

// ---- a see-through reference, lit like the opaque one ----

// composer_reference.wgsl's uniforms (its camera is this view's; the model matrix and the opacity are its own).
struct Reference {
    eye: vec4f,
    forward: vec4f,
    right: vec4f,
    up: vec4f,
    light: vec4f,
    params: vec4f,
    row0: vec4f,
    row1: vec4f,
    row2: vec4f,
}
@group(1) @binding(0) var<uniform> reference: Reference;

struct ForwardOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
}

@vertex
fn vs_forward(@location(0) position: vec3f, @location(1) normal: vec3f) -> ForwardOut {
    let r = reference;
    let p = vec4f(position, 1.0);
    let world = vec3f(dot(r.row0, p), dot(r.row1, p), dot(r.row2, p));
    let n = vec3f(dot(r.row0.xyz, normal), dot(r.row1.xyz, normal), dot(r.row2.xyz, normal));
    let d = world - r.eye.xyz;
    let vz = dot(d, r.forward.xyz);
    return ForwardOut(vec4f(dot(d, r.right.xyz) / (r.params.y * r.params.x) - r.light.x * vz, dot(d, r.up.xyz) / r.params.y - r.light.y * vz, r.params.w * (vz - r.params.z) / (r.params.w - r.params.z), vz), world, n);
}

// The see-through reference over the finished picture where it is nearer than what the picture shows, lit by `light`
// as the opaque reference is (its colour shows through a matcap), at its opacity.
@fragment
fn fs_forward(in: ForwardOut) -> @location(0) vec4f {
    let to_eye = reference.eye.xyz - in.world;
    if (length(to_eye) > textureLoad(previous_distance, vec2i(in.clip.xy), 0).r) { discard; }
    var n = normalize(in.normal);
    n = select(n, -n, dot(n, to_eye) < 0.0);
    let albedo = pow(vec3f(0.55, 0.64, 0.78), vec3f(2.2));
    return vec4f(light(-normalize(to_eye), n, albedo, 1.0, true), reference.light.w);
}
