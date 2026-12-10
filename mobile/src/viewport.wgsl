// The mobile viewport: chunk meshes, lit by one sun and a sky term.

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

@fragment
fn fs(in: Out, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    var n = normalize(in.normal);
    let sun = max(dot(n, u.sun.xyz), 0.0);
    let sky = 0.5 + 0.5 * n.y;
    // File colours are display colours (linearised as the desktop does); the selected shape is the desktop's orange.
    let albedo = mix(pow(mix(in.color, vec3f(0.78, 0.76, 0.72), u.right.w), vec3f(2.2)), pow(vec3f(0.98, 0.58, 0.18), vec3f(2.2)), clamp(in.tint, 0.0, 1.0) * (1.0 - u.eye.w));
    var c = albedo * (0.85 * sun + 0.35 * sky) + vec3f(0.03);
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
