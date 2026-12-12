// Layers of the SDF Composer drawn as meshes (composer_layer_mesh.rs): rasterised into three targets the ray marcher
// (composer_view.wgsl) reads, so it shades them as it shades its own surface: the colour of the shapes there, the
// normal, and the distance from the eye (1e30 where there is no mesh).

struct R {
    eye: vec4f,
    forward: vec4f,
    right: vec4f,
    up: vec4f,
    light: vec4f,
    // aspect, tan(fov / 2), near, far
    params: vec4f,
    row0: vec4f,
    row1: vec4f,
    row2: vec4f,
}

@group(0) @binding(0) var<uniform> r: R;

struct VsIn {
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) color: vec3f,
}

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) color: vec3f,
}

@vertex
fn vs(in: VsIn) -> VsOut {
    let d = in.position - r.eye.xyz;
    let vz = dot(d, r.forward.xyz);
    let near = r.params.z;
    let far = r.params.w;
    var out: VsOut;
    out.clip = vec4f(dot(d, r.right.xyz) / (r.params.y * r.params.x), dot(d, r.up.xyz) / r.params.y, far * (vz - near) / (far - near), vz);
    out.world = in.position;
    out.normal = in.normal;
    out.color = in.color;
    return out;
}

struct FsOut {
    @location(0) color: vec4f,
    @location(1) normal: vec4f,
    @location(2) distance: vec4f,
}

@fragment
fn fs(in: VsOut) -> FsOut {
    var out: FsOut;
    out.color = vec4f(in.color, 1.0);
    out.normal = vec4f(normalize(in.normal), 0.0);
    out.distance = vec4f(length(in.world - r.eye.xyz), 0.0, 0.0, 0.0);
    return out;
}
