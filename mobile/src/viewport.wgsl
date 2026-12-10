// The mobile viewport: chunk meshes, lit by one sun and a sky term, or by a matcap.

struct U {
    // w = 1: no selection colour (the library picture)
    eye: vec4f,
    // w = 1: plain grey instead of the file's colours
    right: vec4f,
    up: vec4f,
    forward: vec4f,
    // x, y scale (1 / tan(fov/2) per aspect), near, far
    proj: vec4f,
    // sun direction (world) and whether the target is sRGB (w = 1)
    sun: vec4f,
    // sun colour, and its strength
    light: vec4f,
    // x: sky light strength; w: which matcap, 0 for none
    look: vec4f,
}

@group(0) @binding(0) var<uniform> u: U;

struct Out {
    @builtin(position) pos: vec4f,
    @location(0) normal: vec3f,
    @location(1) tint: f32,
    @location(2) color: vec3f,
}

@vertex
fn vs(@location(0) p: vec3f, @location(1) n: vec3f, @location(2) tint: f32, @location(3) color: vec4f) -> Out {
    let v = p - u.eye.xyz;
    let z = dot(v, u.forward.xyz);
    var out: Out;
    out.pos = vec4f(dot(v, u.right.xyz) * u.proj.x, dot(v, u.up.xyz) * u.proj.y, (z - u.proj.z) * u.proj.w / (u.proj.w - u.proj.z), z);
    out.normal = n;
    out.tint = tint;
    out.color = color.rgb;
    return out;
}

// A material and its lighting as a function of the normal alone, as seen by the camera, so the light follows the
// view. The file's colours are not used. 1 clay, 2 wax, 3 chrome, 4 normals (shading.rs).
fn matcap(which: i32, n: vec3f) -> vec3f {
    let key = normalize(vec3f(-0.4, 0.6, 0.7));
    let facing = dot(n, key);
    let wrap = 0.5 + 0.5 * facing;
    let half = max(dot(n, normalize(key + vec3f(0.0, 0.0, 1.0))), 0.0);
    let rim = pow(1.0 - clamp(n.z, 0.0, 1.0), 3.0);
    if (which == 1) {
        return vec3f(0.55, 0.47, 0.41) * (0.08 + 0.92 * wrap * wrap) + vec3f(0.06 * pow(half, 20.0));
    }
    if (which == 2) {
        let base = vec3f(0.36, 0.055, 0.03);
        return base * (0.08 + 1.1 * wrap * wrap + 0.6 * rim) + vec3f(0.55 * pow(half, 60.0));
    }
    if (which == 3) {
        // A mirror under a bright sky with a dark ground.
        let r = 2.0 * n.z * n - vec3f(0.0, 0.0, 1.0);
        let room = mix(vec3f(0.025, 0.022, 0.02), vec3f(0.5, 0.57, 0.68), smoothstep(-0.15, 0.45, r.y));
        return room * (1.0 - 0.5 * smoothstep(0.55, 1.0, r.y)) + vec3f(1.4 * pow(max(dot(r, key), 0.0), 30.0) + 0.25 * rim);
    }
    // The normal as a colour, as a normal map stores it. Squared up to linear, so the screen shows these very values.
    return pow(0.5 + 0.5 * n, vec3f(2.2));
}

@fragment
fn fs(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    var n = normalize(in.normal);
    let sun = max(dot(n, u.sun.xyz), 0.0);
    let sky = 0.5 + 0.5 * n.y;
    // File colours are display colours (linearised as the desktop does); the selected shape is the desktop's orange.
    let selected = clamp(in.tint, 0.0, 1.0) * (1.0 - u.eye.w);
    let orange = pow(vec3f(0.98, 0.58, 0.18), vec3f(2.2));
    var c: vec3f;
    if (u.look.w > 0.5) {
        // In the camera's frame: x right, y up, z towards the eye.
        let seen = vec3f(dot(n, u.right.xyz), dot(n, u.up.xyz), -dot(n, u.forward.xyz));
        c = matcap(i32(u.look.w + 0.5), seen);
        c = mix(c, orange * (0.35 + 0.65 * max(seen.z, 0.0)), selected);
    } else {
        let albedo = mix(pow(mix(in.color, vec3f(0.78, 0.76, 0.72), u.right.w), vec3f(2.2)), orange, selected);
        c = albedo * (0.85 * u.light.w * sun * u.light.rgb + 0.35 * u.look.x * sky) + vec3f(0.03 * u.look.x);
    }
    // egui's target is not sRGB on most devices: write gamma-encoded colour there.
    if (u.sun.w < 0.5) { c = pow(c, vec3f(1.0 / 2.2)); }
    return vec4f(c, 1.0);
}

// The reference model: a flat blue-grey, as opaque as `tint` says.
@fragment
fn fs_reference(in: Out) -> @location(0) vec4f {
    let n = normalize(in.normal);
    let sun = max(dot(n, u.sun.xyz), 0.0);
    var c = vec3f(0.16, 0.27, 0.42) * (0.85 * sun + 0.5 * (0.5 + 0.5 * n.y)) + vec3f(0.03);
    if (u.sun.w < 0.5) { c = pow(c, vec3f(1.0 / 2.2)); }
    return vec4f(c, in.tint);
}
