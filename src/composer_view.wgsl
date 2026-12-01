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
