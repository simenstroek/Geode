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
    // x: sky light strength; y: 1 to darken by the vertices' occlusion; w: which matcap, 0 for none
    look: vec4f,
}

@group(0) @binding(0) var<uniform> u: U;

struct Out {
    @builtin(position) pos: vec4f,
    @location(0) normal: vec3f,
    @location(1) tint: f32,
    // alpha: how open the surface is (chunk_sampler.wgsl)
    @location(2) color: vec4f,
}

@vertex
fn vs(@location(0) p: vec3f, @location(1) n: vec3f, @location(2) tint: f32, @location(3) color: vec4f) -> Out {
    let v = p - u.eye.xyz;
    let z = dot(v, u.forward.xyz);
    var out: Out;
    out.pos = vec4f(dot(v, u.right.xyz) * u.proj.x, dot(v, u.up.xyz) * u.proj.y, (z - u.proj.z) * u.proj.w / (u.proj.w - u.proj.z), z);
    out.normal = n;
    out.tint = tint;
    out.color = color;
    return out;
}

// Matcaps: a material and its lighting as the picture of a sphere, looked up by the normal as the camera sees it, so
// the light follows the view. The file's colours are not used.
@group(0) @binding(1) var matcaps: texture_2d_array<f32>;
@group(0) @binding(2) var matcap_sampler: sampler;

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
        // A hair inside the sphere's edge.
        let at = vec2f(0.5, 0.5) + seen.xy * vec2f(0.495, -0.495);
        c = textureSampleLevel(matcaps, matcap_sampler, at, i32(u.look.w + 0.5) - 1, 0.0).rgb;
        c = mix(c, orange * (0.35 + 0.65 * max(seen.z, 0.0)), selected);
    } else {
        let albedo = mix(pow(mix(in.color.rgb, vec3f(0.78, 0.76, 0.72), u.right.w), vec3f(2.2)), orange, selected);
        c = albedo * (0.85 * u.light.w * sun * u.light.rgb + 0.35 * u.look.x * sky) + vec3f(0.03 * u.look.x);
    }
    // Squared: in linear light a plain factor hardly shows.
    let open = mix(1.0, in.color.a * in.color.a, u.look.y);
    c *= 0.4 + 0.6 * open;
    // egui's target is not sRGB on most devices: write gamma-encoded colour there.
    if (u.sun.w < 0.5) { c = pow(c, vec3f(1.0 / 2.2)); }
    return vec4f(c, 1.0);
}

// For the screen-space effects (effects.wgsl): the normal as the camera sees it, and the depth.
@fragment
fn fs_normals(in: Out) -> @location(0) vec4f {
    let n = normalize(in.normal);
    return vec4f(dot(n, u.right.xyz), dot(n, u.up.xyz), -dot(n, u.forward.xyz), 1.0 / in.pos.w);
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
