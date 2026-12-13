// Meshes the SDF Composer rasterises: layers drawn as meshes (composer_layer_mesh.rs) and the reference model.
// `fs_gbuffer` writes the raster targets composer_view.wgsl reads: the march ends at their distance, and the lighting pass
// lights their pixels as it lights the marched surface (colour, alpha 1 for a layer mesh and 0.5 for the reference; the
// normal; the distance from the eye, 1e30 where there is none). A see-through reference is drawn after the lighting, over
// the picture (`fs_depth`, then composer_view.wgsl's `fs_forward`).

struct R {
    eye: vec4f,
    forward: vec4f,
    right: vec4f,
    up: vec4f,
    // xy: how far a still view's jittered frame moves the picture (in NDC, set by composer_gpu.rs; 0 otherwise); w: the
    // reference's opacity (set by composer_gpu.rs)
    light: vec4f,
    // aspect, tan(fov / 2), near, far
    params: vec4f,
    // the model matrix: three rows, the last column is the translation (identity for layer meshes)
    row0: vec4f,
    row1: vec4f,
    row2: vec4f,
}

@group(0) @binding(0) var<uniform> r: R;

struct VsOut {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) color: vec4f,
}

fn project(world: vec3f, normal: vec3f, color: vec4f) -> VsOut {
    let d = world - r.eye.xyz;
    let vz = dot(d, r.forward.xyz);
    let near = r.params.z;
    let far = r.params.w;
    return VsOut(vec4f(dot(d, r.right.xyz) / (r.params.y * r.params.x) - r.light.x * vz, dot(d, r.up.xyz) / r.params.y - r.light.y * vz, far * (vz - near) / (far - near), vz), world, normal, color);
}

// The reference model: positions and normals through the model matrix, in its own colour (a display colour).
@vertex
fn vs(@location(0) position: vec3f, @location(1) normal: vec3f) -> VsOut {
    let p = vec4f(position, 1.0);
    let world = vec3f(dot(r.row0, p), dot(r.row1, p), dot(r.row2, p));
    let n = vec3f(dot(r.row0.xyz, normal), dot(r.row1.xyz, normal), dot(r.row2.xyz, normal));
    return project(world, n, vec4f(0.55, 0.64, 0.78, 0.5));
}

// A layer mesh: in the file's coordinates, in its shapes' colours.
@vertex
fn vs_layer(@location(0) position: vec3f, @location(1) normal: vec3f, @location(2) color: vec3f) -> VsOut {
    return project(position, normal, vec4f(color, 1.0));
}

// Two-sided: a mesh with mixed winding still lights from the side that faces the eye.
fn facing(in: VsOut) -> vec3f {
    let n = normalize(in.normal);
    return select(n, -n, dot(n, r.eye.xyz - in.world) < 0.0);
}

struct GBuffer {
    @location(0) color: vec4f,
    @location(1) normal: vec4f,
    @location(2) distance: vec4f,
}

@fragment
fn fs_gbuffer(in: VsOut) -> GBuffer {
    return GBuffer(in.color, vec4f(facing(in), 0.0), vec4f(length(in.world - r.eye.xyz), 0.0, 0.0, 0.0));
}

// The see-through reference's depth, so only its nearest surface is blended over the picture.
@fragment
fn fs_depth(in: VsOut) -> @location(0) vec4f {
    return vec4f(0.0);
}
