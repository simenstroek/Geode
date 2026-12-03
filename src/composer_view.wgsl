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
    // the box around the drawn shapes: rays that miss it are not marched
    box_lo: vec4f,
    box_hi: vec4f,
    // march step limit, reference opacity, reference drawn (0 or 1), 0
    settings: vec4f,
    // The viewport look, as the Noise graph's raymarch.wgsl takes it: [sun direction, strength], [sun colour, sky light],
    // [sky top], [sky bottom]; [colour, specular], [roughness, soft shadows, 0, 0]. Colours are linear.
    lighting: array<vec4f, 4>,
    look: array<vec4f, 2>,
}

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> shapes: array<vec4f>;
@group(0) @binding(2) var<storage, read> ops: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> test_points: array<vec4f>;
// The reference model, rasterised at the same size: its colour (alpha 0 where there is none) and its distance from the eye.
@group(0) @binding(4) var reference_color: texture_2d<f32>;
@group(0) @binding(5) var reference_distance: texture_2d<f32>;

var<private> reference_rgb: vec3f;
var<private> reference_t: f32;

// What a pixel shows given the composition's colour there (or the background) and how far along the ray it was: the
// reference covers it when it is nearer, fully or through its opacity.
fn composite(base: vec3f, base_t: f32) -> vec3f {
    if (reference_t >= 1e8 || base_t < reference_t) { return base; }
    return mix(base, reference_rgb, u.settings.y);
}

fn sdf_op_count() -> u32 {
    return u.counts.x;
}

// ---- tests: distances at given points ----

@compute @workgroup_size(64)
fn cs_eval(@builtin(global_invocation_id) id: vec3u) {
    if (id.x >= u.counts.z) { return; }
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
fn gradient_at(p: vec3f, t: f32) -> vec3f {
    let h = 0.0008 * (1.0 + t);
    let k0 = vec3f(1.0, -1.0, -1.0);
    let k1 = vec3f(-1.0, -1.0, 1.0);
    let k2 = vec3f(-1.0, 1.0, -1.0);
    let k3 = vec3f(1.0, 1.0, 1.0);
    return (k0 * map(p + k0 * h) + k1 * map(p + k1 * h) + k2 * map(p + k2 * h) + k3 * map(p + k3 * h)) / (4.0 * h);
}

fn selected_distance(p: vec3f) -> f32 {
    var best = 1e30;
    let count = u.counts.y;
    for (var i = 0u; i < count; i++) {
        if (shapes[i * STRIDE + 11u].x > 0.5) {
            best = min(best, abs(shape_distance(i, p)));
        }
    }
    return best;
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

// The shape that shapes the surface at `p`: of each join, the side its result is more sensitive to.
fn owner_shape(p: vec3f) -> u32 {
    var stack: array<f32, 32>;
    var owners: array<u32, 32>;
    var top = 0;
    let e = 1e-4;
    for (var i = 0u; i < sdf_op_count(); i++) {
        let op = ops[i];
        let kind = u32(op.x);
        if (kind == 0u) {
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
            if (by_a > by_b) { owners[top - 1] = owners[top]; }
        }
    }
    return owners[0];
}

// One colour per patch: the owning shape, its copy, the face of a box or cylinder, and the side of each of its axis planes.
fn patch_color(p: vec3f) -> vec3f {
    var index = owner_shape(p);
    let kind = u32(shapes[index * STRIDE + 6u].x);
    var key = 0u;
    if (kind == 5u) {
        // A spline's segments are one patch.
        index = u32(shapes[index * STRIDE + 4u].x);
    } else {
        let local = shape_local(index, p);
        let q = local.xyz;
        let h = shapes[index * STRIDE + 7u].xyz;
        var face = 0u;
        var across = 3u;
        if (kind == 1u) {
            let d = abs(q) - h;
            across = 0u;
            if (d.y > d.x) { across = 1u; }
            if (d.z > max(d.x, d.y)) { across = 2u; }
            face = 1u + 2u * across + select(0u, 1u, q[across] > 0.0);
        } else if (kind == 2u && length(q.xz) - h.x < abs(q.y) - h.y) {
            across = 1u;
            face = 1u + select(0u, 1u, q.y > 0.0);
        }
        var sides = 0u;
        for (var k = 0u; k < 3u; k++) {
            if (k != across && q[k] > 0.0) { sides |= 1u << k; }
        }
        key = u32(local.w) * 64u + face * 8u + sides;
    }
    var h = (index * 7919u + key + 1u) * 2654435761u;
    h = (h ^ (h >> 15u)) * 2246822519u;
    return 0.15 + 0.8 * vec3f(f32(h >> 24u), f32((h >> 16u) & 255u), f32((h >> 8u) & 255u)) / 255.0;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    reference_t = 1e30;
    if (u.settings.z > 0.5) {
        let pixel = vec2i(in.pos.xy);
        let c = textureLoad(reference_color, pixel, 0);
        if (c.a > 0.5) {
            reference_rgb = c.rgb;
            reference_t = textureLoad(reference_distance, pixel, 0).r;
        }
    }
    let ndc = vec2f(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    let hs = u.params.y;
    let direction = normalize(u.forward.xyz + u.right.xyz * (ndc.x * hs * u.params.x) + u.up.xyz * (ndc.y * hs));
    let origin = u.eye.xyz;
    let background = pow(mix(u.lighting[3].xyz, u.lighting[2].xyz, ndc.y * 0.5 + 0.5), vec3f(1.0 / 2.2));
    let inverse = 1.0 / select(direction, vec3f(1e-9), abs(direction) < vec3f(1e-9));
    let t0 = (u.box_lo.xyz - origin) * inverse;
    let t1 = (u.box_hi.xyz - origin) * inverse;
    let near_t = max(max(min(t0.x, t1.x), min(t0.y, t1.y)), max(min(t0.z, t1.z), 0.0));
    let far_t = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), max(t0.z, t1.z));
    if (near_t > far_t) { return vec4f(composite(background, 1e30), 1.0); }
    // A reference that hides everything behind it ends the march at its surface.
    var far = min(u.params.z, far_t);
    if (u.settings.y > 0.999) { far = min(far, reference_t); }
    var t = near_t;
    var hit = false;
    let steps = i32(u.settings.x);
    for (var i = 0; i < steps; i++) {
        let d = map(origin + direction * t);
        if (d < 0.0004 * (1.0 + t)) {
            hit = true;
            break;
        }
        t += max(d * 0.85, 0.0002);
        if (t > far) { break; }
    }
    if (!hit) {
        return vec4f(composite(background, 1e30), 1.0);
    }
    let p = origin + direction * t;
    let gradient = gradient_at(p, t);
    let n = normalize(gradient);
    let sun = u.lighting[0].xyz;
    let diffuse = max(dot(n, sun), 0.0);
    let rim = pow(1.0 - max(dot(n, -direction), 0.0), 3.0) * 0.15;
    // Ambient occlusion: how much the distance field closes in along the normal, five steps out to a few percent of
    // the scene's size. Measured against the field's own slope here, so a wide smooth blend (whose distances are too
    // small everywhere) does not read as occluded.
    let reach = length(u.box_hi.xyz - u.box_lo.xyz) * 0.05;
    let slope = clamp(length(gradient), 0.05, 2.0);
    var occlusion = 0.0;
    var weight = 1.0;
    for (var i = 1; i <= 5; i++) {
        let h = reach * f32(i) / 5.0;
        occlusion += max(slope * h - map(p + n * h), 0.0) / (slope * reach) * weight;
        weight *= 0.75;
    }
    let ao = clamp(1.0 - 0.9 * occlusion, 0.25, 1.0);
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
    // File colours are display colours; the material colour is linear, as in the Noise graph.
    var albedo = u.look[0].xyz;
    if (u.counts.w == 1u) {
        albedo = pow(surface_color(p), vec3f(2.2));
    }
    if (u.counts.w == 2u) {
        albedo = pow(patch_color(p), vec3f(2.2));
    }
    if (u.params.w > 0.5 && selected_distance(p) < 0.0025 * (1.0 + t)) {
        albedo = pow(vec3f(0.98, 0.58, 0.18), vec3f(2.2));
    }
    // raymarch.wgsl's shading, with the occlusion on the sky light and the rim kept.
    let rough = max(u.look[1].x, 0.05);
    let h = normalize(sun - direction);
    let spec = u.look[0].w * pow(max(dot(n, h), 0.0), 2.0 / (rough * rough)) * (0.15 + 0.85 * shadow) * select(0.0, 1.0, diffuse > 0.0);
    let r = reflect(direction, n);
    let env = mix(u.lighting[3].xyz, u.lighting[2].xyz, r.y * 0.5 + 0.5) * 3.0 * u.lighting[1].w;
    let sky = (0.5 + 0.5 * n.y) * ao;
    let lit = albedo * (diffuse * shadow * 0.9 * u.lighting[0].w * u.lighting[1].xyz + sky * 0.25 * u.lighting[1].w + rim) + vec3f(spec * u.lighting[0].w) + env * u.look[0].w * (1.0 - rough) * ao;
    return vec4f(composite(min(pow(max(lit, vec3f(0.0)), vec3f(1.0 / 2.2)), vec3f(1.0)), t), 1.0);
}
