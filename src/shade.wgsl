// The surface shading of every 3D view (raymarch.wgsl, composer_view.wgsl, mesh_view.wgsl); `Shading::shade` in main.rs is
// the same on the CPU. A roughness/metallic material under a sun and a sky: Lambert, a GGX highlight, and the sky's
// gradient reflected. Linear colour in and out.
// `light`: `Lighting::pack` (its sun direction is not read: `sun` is it in the space of `n`). `gloss` 0 leaves out the
// highlight and the reflection. `shadow` and `rim` go into the sun's light and the base colour.
fn shade_surface(n: vec3f, rd: vec3f, up: vec3f, sun: vec3f, light: array<vec4f, 4>, albedo: vec3f, roughness: f32, metallic: f32, shadow: f32, rim: f32, gloss: f32) -> vec3f {
    let nl = max(dot(n, sun), 0.0);
    let nv = clamp(-dot(n, rd), 0.001, 1.0);
    let sunlight = 0.9 * light[0].w * light[1].xyz * nl * shadow;
    let metal = metallic * gloss;
    let base = albedo * (1.0 - metal) * (sunlight + 0.25 * light[1].w * (0.5 + 0.5 * dot(n, up)) + rim);

    let f0 = mix(vec3f(0.04), albedo, metal);
    // The sun as a small disc, not a point: a mirror still shows it a few pixels wide.
    let a = max(roughness * roughness, 0.02);
    let h = normalize(sun - rd);
    let nh = max(dot(n, h), 0.0);
    let d = nh * nh * (a * a - 1.0) + 1.0;
    let lobe = a * a / (d * d) * 0.5 / max(mix(2.0 * nl * nv, nl + nv, a), 1e-4);
    let fresnel = f0 + (1.0 - f0) * pow(1.0 - clamp(-dot(h, rd), 0.0, 1.0), 5.0);

    // The sky reflected: its gradient, with a firmer horizon the smoother the surface; how much of it by Karis' fit.
    let r = reflect(rd, n);
    let sky = mix(light[3].xyz, light[2].xyz, clamp(0.5 + 0.5 * dot(r, up) * mix(3.0, 1.0, roughness), 0.0, 1.0)) * 3.0 * light[1].w;
    let k = roughness * vec4f(-1.0, -0.0275, -0.572, 0.022) + vec4f(1.0, 0.0425, 1.04, -0.04);
    let grazing = min(k.x * k.x, exp2(-9.28 * nv)) * k.x + k.y;
    let reflected = sky * max(f0 * (-1.04 * grazing + k.z) + 1.04 * grazing + k.w, vec3f(0.0));

    // Rolls off towards white over what the base leaves, so a strong highlight never clips to a flat patch.
    let shine = (1.0 - exp(-(sunlight * lobe * fresnel + reflected))) * gloss;
    return base + shine * (1.0 - min(base, vec3f(1.0)));
}
