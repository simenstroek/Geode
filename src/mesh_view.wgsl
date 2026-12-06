// The Mesh graph tab's mesh view on the GPU: the mesh is drawn into an offscreen picture with a depth buffer, lit like
// the other tabs' views (a port of `Shading::shade`), and that picture is then drawn into egui's pass, which has no depth.

struct U {
    axis_x: vec4f,   // where the view puts the x, y and z axes of the mesh (a rotation)
    axis_y: vec4f,
    axis_z: vec4f,
    scale: vec4f,    // x, y: clip space per unit of view space; z: 1 when egui's target is sRGB; w: a point in clip y
    sun: vec4f,      // the sun's direction in view space
    up: vec4f,       // the sky's up in view space
    light: array<vec4f, 4>,   // Lighting::pack: [sun direction, strength], [sun colour, ambient], sky top, sky bottom
    look: array<vec4f, 2>,    // Material: [colour, specular], [roughness, ...]
    albedo: vec4f,
    flags: vec4f,     // x: 1 for the checker pattern, y: 1 to colour by stretch, z: checker cells to a unit of UV
}

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var picture_sampler: sampler;

struct MeshOut {
    @builtin(position) pos: vec4f,
    @location(0) normal: vec3f,
    @location(1) uv: vec2f,
    @location(2) stretch: f32,
}

@vertex
fn mesh_vs(@location(0) p: vec3f, @location(1) n: vec3f, @location(2) uv: vec2f, @location(3) stretch: f32) -> MeshOut {
    let v = u.axis_x.xyz * p.x + u.axis_y.xyz * p.y + u.axis_z.xyz * p.z;
    let nv = u.axis_x.xyz * n.x + u.axis_y.xyz * n.y + u.axis_z.xyz * n.z;
    var out: MeshOut;
    // Orthographic, looking down -z: nearer (larger z) gets the smaller depth.
    out.pos = vec4f(v.x * u.scale.x, v.y * u.scale.y, 0.5 - v.z * 0.25, 1.0);
    out.normal = nv;
    out.uv = uv;
    out.stretch = stretch;
    return out;
}

fn shade(n: vec3f, rd: vec3f, albedo: vec3f) -> vec3f {
    let l0 = u.light[0];
    let l1 = u.light[1];
    let diff = max(dot(n, u.sun.xyz), 0.0);
    let sky = 0.5 + 0.5 * dot(n, u.up.xyz);
    let rough = max(u.look[1].x, 0.05);
    let specular = u.look[0].w;
    let h = u.sun.xyz - rd;
    let hl = max(length(h), 1e-20);
    var spec = 0.0;
    if (diff > 0.0) {
        spec = specular * pow(max(dot(n, h) / hl, 0.0), 2.0 / (rough * rough));
    }
    let r = rd - 2.0 * dot(rd, n) * n;
    let m = dot(r, u.up.xyz) * 0.5 + 0.5;
    let env = (u.light[3].xyz + (u.light[2].xyz - u.light[3].xyz) * m) * 3.0 * l1.w;
    let c = albedo * (diff * 0.9 * l0.w * l1.xyz + sky * 0.25 * l1.w) + spec * l0.w + env * specular * (1.0 - rough);
    return pow(clamp(c, vec3f(0.0), vec3f(1.0)), vec3f(1.0 / 2.2));
}

// Blue where the UVs keep the surface's shape (1), through green and yellow to red where they stretch it (1.6 or more).
fn stretch_colour(s: f32) -> vec3f {
    let t = clamp((s - 1.0) / 0.6, 0.0, 1.0);
    let blue = vec3f(0.1, 0.25, 0.95);
    let green = vec3f(0.1, 0.85, 0.3);
    let yellow = vec3f(0.95, 0.9, 0.1);
    let red = vec3f(0.95, 0.15, 0.1);
    if (t < 0.333) {
        return mix(blue, green, t / 0.333);
    }
    if (t < 0.666) {
        return mix(green, yellow, (t - 0.333) / 0.333);
    }
    return mix(yellow, red, (t - 0.666) / 0.334);
}

// Faces turned away show dark red, which also exposes inside-out or folded triangles. Premultiplied, opaque.
@fragment
fn mesh_fs(in: MeshOut, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    if (!front) {
        return vec4f(110.0 / 255.0, 25.0 / 255.0, 25.0 / 255.0, 1.0);
    }
    var albedo = u.albedo.xyz;
    if (u.flags.y > 0.5) {
        albedo = stretch_colour(in.stretch);
    }
    if (u.flags.x > 0.5) {
        let cell = floor(in.uv * u.flags.z);
        albedo = albedo * mix(0.3, 1.0, f32((i32(cell.x) + i32(cell.y)) & 1));
    }
    return vec4f(shade(normalize(in.normal), vec3f(0.0, 0.0, -1.0), albedo), 1.0);
}

// Edges over the surface: pulled a little toward the camera so the surface does not swallow them.
@vertex
fn wire_vs(@location(0) p: vec3f) -> @builtin(position) vec4f {
    let v = u.axis_x.xyz * p.x + u.axis_y.xyz * p.y + u.axis_z.xyz * p.z;
    return vec4f(v.x * u.scale.x, v.y * u.scale.y, 0.5 - v.z * 0.25 - 0.001, 1.0);
}

@fragment
fn wire_fs() -> @location(0) vec4f {
    return vec4f(0.03, 0.03, 0.03, 1.0);
}

// Marked edges (patch borders on sharp bends): blue, each instance shifted by up to a point.
@vertex
fn marked_vs(@location(0) p: vec3f, @builtin(instance_index) i: u32) -> @builtin(position) vec4f {
    let v = u.axis_x.xyz * p.x + u.axis_y.xyz * p.y + u.axis_z.xyz * p.z;
    let shift = (vec2f(f32(i % 3u), f32(i / 3u)) - vec2f(1.0)) * u.scale.w * 0.8;
    return vec4f(v.x * u.scale.x + shift.x * u.scale.x / u.scale.y, v.y * u.scale.y + shift.y, 0.5 - v.z * 0.25 - 0.002, 1.0);
}

@fragment
fn marked_fs() -> @location(0) vec4f {
    return vec4f(0.05, 0.3, 1.0, 1.0);
}

// UV borders: the same lines in red.
@fragment
fn seam_fs() -> @location(0) vec4f {
    return vec4f(1.0, 0.1, 0.08, 1.0);
}

struct BlitOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn blit_vs(@builtin(vertex_index) i: u32) -> BlitOut {
    let corner = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var out: BlitOut;
    out.pos = vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2f(corner.x, 1.0 - corner.y);
    return out;
}

@fragment
fn blit_fs(in: BlitOut) -> @location(0) vec4f {
    let c = textureSample(picture, picture_sampler, in.uv);
    if (u.scale.z > 0.5) {
        return vec4f(pow(c.rgb / max(c.a, 1e-4), vec3f(2.2)) * c.a, c.a);
    }
    return c;
}
