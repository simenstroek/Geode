// The SDF interpreter: an interpreter for the flattened shape tree of `sdf_model::GpuScene`. Needs, from whoever includes
// it: `shapes` and `ops` (arrays of vec4f, see sdf_model.rs) and `fn sdf_op_count() -> u32`. The same text is embedded,
// with every name prefixed, into the Noise graph's shaders by the Load SDF node (see `sdf_cache.rs`).

const PI: f32 = 3.14159265359;
const TAU: f32 = 6.28318530718;
const STRIDE: u32 = 12u;

// ---- blends ----

fn union_smooth(a: f32, b: f32, k: f32) -> f32 {
    if (k <= 0.0) { return min(a, b); }
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return b * (1.0 - h) + a * h - k * h * (1.0 - h);
}

fn subtract_smooth(a: f32, b: f32, k: f32) -> f32 {
    if (k <= 0.0) { return max(b, -a); }
    let h = clamp(0.5 - 0.5 * (b + a) / k, 0.0, 1.0);
    return b * (1.0 - h) - a * h + k * h * (1.0 - h);
}

fn intersect_smooth(a: f32, b: f32, k: f32) -> f32 {
    if (k <= 0.0) { return max(a, b); }
    let h = clamp(0.5 - 0.5 * (b - a) / k, 0.0, 1.0);
    return b * (1.0 - h) + a * h + k * h * (1.0 - h);
}

fn union_chamfer(a: f32, b: f32, k: f32) -> f32 {
    return min(min(a, b), (a - 0.5 * k + b) * 0.5);
}

fn intersect_chamfer(a: f32, b: f32, k: f32) -> f32 {
    return max(max(a, b), (b + 0.5 * k + a) * 0.5);
}

fn uni(a: f32, b: f32, k: f32, chamfer: bool) -> f32 {
    if (chamfer) { return union_chamfer(a, b, k); }
    return union_smooth(a, b, k);
}

fn sub(a: f32, b: f32, k: f32, chamfer: bool) -> f32 {
    if (chamfer) { return intersect_chamfer(-a, b, k); }
    return subtract_smooth(a, b, k);
}

fn inter(a: f32, b: f32, k: f32, chamfer: bool) -> f32 {
    if (chamfer) { return intersect_chamfer(a, b, k); }
    return intersect_smooth(a, b, k);
}

// `b` with a groove along the surface of `a` (`seam` in sdf_model.rs).
fn seam(a: f32, b: f32, k: f32, chamfer: bool) -> f32 {
    let side = abs(a);
    var cut = max(b, (b + 0.5 * k - side) * 0.5);
    if (!chamfer) { cut = subtract_smooth(side, b, k); }
    return min(cut, b + max(k - side, 0.0));
}

fn combine(mode: u32, a: f32, b: f32, k: f32, r: f32, chamfer: bool) -> f32 {
    switch mode {
        case 0u: { return uni(a, b, k, chamfer); }
        case 1u: { return sub(a, b, k, chamfer); }
        case 2u: { return inter(a, b, k, chamfer); }
        case 3u, 9u: { return b; }
        case 4u: { return min(sub(a - r, b, k, chamfer), a); }
        case 5u: { return min(sub(b - r, a, k, chamfer), b); }
        case 6u: { return uni(b, inter(a, b - r, k, chamfer), k, chamfer); }
        case 7u: { return sub(sub(b + r, a, k, chamfer), b, k, chamfer); }
        case 10u: { return seam(a, b, k, chamfer); }
        default: {
            // SHELL_MIN_HALF in sdf_model.rs.
            let radius = r + 0.0005;
            return inter(a, abs(b + radius) - radius, k, chamfer);
        }
    }
}

// ---- primitives ----

fn smooth_abs(value: f32, width: f32) -> f32 {
    let a = abs(value);
    if (width <= 0.0 || a > width) { return a; }
    let n = width * 0.25;
    let k0 = 2.0 * n - width;
    let k1 = 2.0 * width - 3.0 * n;
    let t = a / width;
    return (k0 * t + k1) * t * t + n;
}

fn glsl_mod(x: f32, y: f32) -> f32 {
    return x - y * floor(x / y);
}

fn uber(p: vec3f, size: vec4f, radii: vec3f) -> f32 {
    var s = size;
    var r = radii;
    s.x -= r.x;
    s.z -= r.x;
    r.x -= s.w;
    s.w -= r.y;
    s.y -= r.y;
    let b = vec2f(r.z, -2.0 * s.y);
    let ba = b / max(dot(b, b), 1e-30);
    let d = abs(p) - s.xyz;
    var q = length(max(d.xz, vec2f(0.0))) + min(0.0, max(d.x, d.z)) - r.x;
    q = abs(q) - s.w;
    let pa = vec2f(q, p.y - s.y);
    let diagonal = pa - vec2f(r.z, b.y) * clamp(dot(pa, ba), 0.0, 1.0);
    let h0 = vec2f(max(q - r.z, 0.0), p.y + s.y);
    let h1 = vec2f(max(q, 0.0), p.y - s.y);
    let nearest = min(dot(diagonal, diagonal), min(dot(h0, h0), dot(h1, h1)));
    let side = sign(max(dot(pa, vec2f(-ba.y, ba.x)), d.y));
    return sqrt(nearest) * side - r.y;
}

fn ellipse_distance(point: vec2f, ab: vec2f) -> f32 {
    let p = abs(point);
    let q = ab * (p - ab);
    var cs = normalize(select(vec2f(1.0, 0.01), vec2f(0.01, 1.0), q.x < q.y));
    for (var i = 0; i < 5; i++) {
        let uu = ab * cs;
        let vv = ab * vec2f(-cs.y, cs.x);
        let a = dot(p - uu, vv);
        let c = dot(p - uu, uu) + dot(vv, vv);
        let b = sqrt(max(c * c - a * a, 0.0));
        cs = vec2f(cs.x * b - cs.y * a, cs.y * b + cs.x * a) / c;
    }
    let d = length(p - ab * cs);
    return select(-d, d, dot(p / ab, p / ab) > 1.0);
}

fn cylinder(p: vec3f, r: vec3f) -> f32 {
    let d = ellipse_distance(p.xz, r.xz);
    let w = vec2f(d, abs(p.y) - r.y);
    return min(max(w.x, w.y), 0.0) + length(max(w, vec2f(0.0)));
}

fn polygon(p: vec3f, r: vec2f, points: f32, star: f32, bevel: f32) -> f32 {
    let m = points + star * (2.0 - points);
    let an = PI / points;
    let en = PI / m;
    let racs = r.x * vec2f(cos(an), sin(an));
    let ecs = vec2f(cos(en), sin(en));
    let x = abs(p.x);
    let y = abs(p.y);
    let bn = glsl_mod(atan2(x, p.z), 2.0 * an) - an;
    let radius = length(vec2f(x, p.z));
    var q = vec2f(radius * cos(bn) - racs.x, radius * abs(sin(bn)) - racs.y);
    let t = clamp(-dot(q, ecs), 0.0, racs.y / ecs.y);
    q = q + ecs * t;
    let d1 = length(q) * sign(q.x) - bevel;
    let d2 = y - r.y;
    let d = vec2f(d1, d2);
    return min(max(d.x, d.y), 0.0) + length(max(d, vec2f(0.0)));
}

fn prism(p: vec3f, h: vec3f, bevel: f32) -> f32 {
    let x = abs(p.x) - h.x;
    let y = p.y + h.y;
    let e = vec2f(-h.x, h.y * 2.0);
    let t = clamp((x * e.x + y * e.y) / dot(e, e), 0.0, 1.0);
    let segment = vec2f(x, y) - e * t;
    var d1 = length(segment);
    if (max(segment.x, segment.y) < 0.0) { d1 = -min(d1, y); }
    d1 = d1 - bevel;
    let d2 = abs(p.z) - h.z - bevel;
    return length(max(vec2f(d1, d2), vec2f(0.0))) + min(max(d1, d2), 0.0);
}

fn brush_distance(kind: u32, hs: vec3f, b: vec4f, p: vec3f) -> f32 {
    switch kind {
        case 0u: {
            let length_scaled = length(p / hs);
            return (length_scaled - 1.0) * min(hs.x, min(hs.y, hs.z));
        }
        case 1u: { return uber(vec3f(p.x, -p.y, p.z), vec4f(hs, b.x), vec3f(b.y, b.z, b.w)); }
        case 2u: {
            // Rounding all the way would shrink the inner ellipse to a point, which the ellipse distance divides by.
            let r = min(b.x, 0.999 * min(hs.x, hs.z));
            return cylinder(p, hs - vec3f(r)) - r;
        }
        case 3u: { return prism(p, hs - vec3f(b.y), max(b.y - b.x, 0.0)) - b.x; }
        default: { return polygon(p, vec2f(hs.x - b.y, hs.y - b.x), b.z, b.w, max(b.y - b.x, 0.0)) - b.x; }
    }
}

// ---- splines ----
// A spline segment's record (kind 5): its bound sphere in record 3, its Bezier control rows (x, y, z, radius) in
// records 7 to 10. `sdf_model::segment_distance` is the same function on the CPU.

const SPLINE_COARSE: u32 = 16u;
const SPLINE_REFINE: u32 = 12u;

fn spline_sphere(base: u32, t: f32, p: vec3f) -> f32 {
    let u = 1.0 - t;
    let w = vec4f(u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    let c = shapes[base + 7u] * w.x + shapes[base + 8u] * w.y + shapes[base + 9u] * w.z + shapes[base + 10u] * w.w;
    return length(p - c.xyz) - max(c.w, 0.01);
}

fn spline_segment(base: u32, p: vec3f) -> f32 {
    let bound = shapes[base + 3u];
    let to_bound = length(p - bound.xyz) - bound.w;
    if (to_bound > bound.w) { return to_bound; }
    var best = 1e30;
    var best_t = 0.0;
    for (var i = 0u; i <= SPLINE_COARSE; i++) {
        let t = f32(i) / f32(SPLINE_COARSE);
        let d = spline_sphere(base, t, p);
        if (d < best) {
            best = d;
            best_t = t;
        }
    }
    let step = 1.0 / f32(SPLINE_COARSE);
    var lo = max(best_t - step, 0.0);
    var hi = min(best_t + step, 1.0);
    for (var i = 0u; i < SPLINE_REFINE; i++) {
        let a = lo + 0.381966 * (hi - lo);
        let b = lo + 0.618034 * (hi - lo);
        if (spline_sphere(base, a, p) < spline_sphere(base, b, p)) { hi = b; } else { lo = a; }
    }
    return min(best, spline_sphere(base, 0.5 * (lo + hi), p));
}

// ---- lathes ----
// A lathe's record (kind 6): its point count and a ball (centre height, radius) in record 8, its profile points
// (radius, height, tangent dr/dy, how far the span to the next strays from its chord) one a record in records 0 to 10 of the slots after its own, 11 points a slot. Between
// two points the radius is a monotone cubic of the height, which stays in the box of the two points.
// `sdf_model::lathe_distance` is the same function on the CPU: the distance in the (radius, height) half plane to that
// curve and its two flat ends.

const LATHE_SAMPLES: u32 = 16u;
const LATHE_NEWTON: u32 = 6u;

fn lathe_segment(q: vec2f, a: vec2f, b: vec2f) -> f32 {
    let e = b - a;
    let w = q - a;
    let d = w - e * clamp(dot(w, e) / max(dot(e, e), 1e-12), 0.0, 1.0);
    return dot(d, d);
}

fn lathe_point(data: u32, i: u32) -> vec4f {
    return shapes[data + (i / 11u) * STRIDE + i % 11u];
}

// The radius over a span from point a to b as a cubic in t (0 at a, 1 at b): coefficients of 1, t, t², t³.
fn lathe_cubic(a: vec3f, b: vec3f) -> vec4f {
    let h = b.y - a.y;
    return vec4f(a.x, h * a.z, 3.0 * (b.x - a.x) - h * (2.0 * a.z + b.z), 2.0 * (a.x - b.x) + h * (a.z + b.z));
}

fn lathe_at(c: vec4f, t: f32) -> f32 {
    return ((c.w * t + c.z) * t + c.y) * t + c.x;
}

// The squared distance from (x, y) (y from the span's start) to a span's curve at t, half its slope over t, and the
// slope's derivative.
fn lathe_probe(c: vec4f, h: f32, x: f32, y: f32, t: f32) -> vec3f {
    let r = lathe_at(c, t) - x;
    let w = t * h - y;
    let dr = (3.0 * c.w * t + 2.0 * c.z) * t + c.y;
    return vec3f(r * r + w * w, r * dr + w * h, dr * dr + r * (6.0 * c.w * t + 2.0 * c.z) + h * h);
}

// The minimum of the squared distance in a bracket whose slope goes from falling at lo to rising at hi: Newton steps
// that stay in the bracket, else halving it.
fn lathe_bracket(c: vec4f, h: f32, x: f32, y: f32, lo_start: f32, hi_start: f32) -> f32 {
    var lo = lo_start;
    var hi = hi_start;
    var t = 0.5 * (lo + hi);
    for (var k = 0u; k < LATHE_NEWTON; k++) {
        let s = lathe_probe(c, h, x, y, t);
        if (s.y < 0.0) { lo = t; } else { hi = t; }
        let newton = t - s.y / s.z;
        t = select(0.5 * (lo + hi), newton, s.z > 0.0 && newton >= lo && newton <= hi);
    }
    return lathe_probe(c, h, x, y, t).x;
}

// The squared distance to one span: where it is convex over the span, its one minimum; else the samples and every
// minimum two of them bracket (see `sdf_model::lathe_span_distance_squared`).
fn lathe_span(q: vec2f, a: vec3f, b: vec3f) -> f32 {
    let c = lathe_cubic(a, b);
    let h = b.y - a.y;
    let x = q.x;
    let y = q.y - a.y;
    let start = lathe_probe(c, h, x, y, 0.0);
    // (r - x) r'' at its lowest: r - x between its end values, r'' linear in t, so at a corner.
    let u = vec2f(a.x - x, b.x - x);
    let v = vec2f(2.0 * c.z, 2.0 * c.z + 6.0 * c.w);
    if (h * h + min(min(u.x * v.x, u.x * v.y), min(u.y * v.x, u.y * v.y)) > 0.0) {
        if (start.y >= 0.0) { return start.x; }
        let end = lathe_probe(c, h, x, y, 1.0);
        if (end.y <= 0.0) { return end.x; }
        return lathe_bracket(c, h, x, y, 0.0, 1.0);
    }
    var best = start.x;
    var falling = start.y < 0.0;
    for (var i = 1u; i <= LATHE_SAMPLES; i++) {
        let hi = f32(i) / f32(LATHE_SAMPLES);
        let s = lathe_probe(c, h, x, y, hi);
        best = min(best, s.x);
        if (falling && s.y >= 0.0) { best = min(best, lathe_bracket(c, h, x, y, f32(i - 1u) / f32(LATHE_SAMPLES), hi)); }
        falling = s.y < 0.0;
    }
    return best;
}

fn lathe(base: u32, p: vec3f) -> f32 {
    let head = shapes[base + 8u];
    let q = vec2f(length(p.xz), p.y);
    let to_bound = length(q - vec2f(0.0, head.y)) - head.z;
    if (to_bound > head.z) { return to_bound; }
    let n = u32(head.x);
    let data = base + STRIDE;
    let first = lathe_point(data, 0u);
    let last = lathe_point(data, n - 1u);
    var best = min(lathe_segment(q, vec2f(0.0, first.y), first.xy), lathe_segment(q, last.xy, vec2f(0.0, last.y)));
    var inside = false;
    // The chords (a span strays from its chord by at most its point's w) and the radius at q's height bound the
    // distance from above (and give the sign) ...
    var a = first;
    for (var i = 1u; i < n; i++) {
        let b = lathe_point(data, i);
        let far = sqrt(lathe_segment(q, a.xy, b.xy)) + a.w;
        best = min(best, far * far);
        if (a.y <= q.y && q.y < b.y) {
            let r = lathe_at(lathe_cubic(a.xyz, b.xyz), (q.y - a.y) / (b.y - a.y));
            inside = q.x < r;
            best = min(best, (q.x - r) * (q.x - r));
        }
        a = b;
    }
    // ... and from below, so only the spans that can be nearer are searched.
    a = first;
    for (var i = 1u; i < n; i++) {
        let b = lathe_point(data, i);
        let near = max(sqrt(lathe_segment(q, a.xy, b.xy)) - a.w, 0.0);
        if (near * near < best) { best = min(best, lathe_span(q, a.xyz, b.xyz)); }
        a = b;
    }
    return select(sqrt(best), -sqrt(best), inside);
}

// ---- shapes ----

fn affine(base: u32, p: vec3f) -> vec3f {
    let r0 = shapes[base];
    let r1 = shapes[base + 1u];
    let r2 = shapes[base + 2u];
    return vec3f(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
}

fn shape_distance(index: u32, point: vec3f) -> f32 {
    let base = index * STRIDE;
    var p = affine(base, point);
    let head = shapes[base + 6u];
    let mirror = u32(head.y);
    if ((mirror & 1u) != 0u) { p.x = smooth_abs(p.x, head.z); }
    if ((mirror & 2u) != 0u) { p.y = smooth_abs(p.y, head.z); }
    if ((mirror & 4u) != 0u) { p.z = smooth_abs(p.z, head.z); }
    let kind = u32(head.x);
    if (kind == 5u) { return spline_segment(base, p); }
    let local = affine(base + 3u, p);
    if (kind == 6u) { return lathe(base, local); }
    let hs = shapes[base + 7u].xyz;
    let b = shapes[base + 8u];
    let repeat = u32(head.w);
    if (repeat == 1u) {
        let steps = shapes[base + 9u].xyz;
        let counts = shapes[base + 10u].xyz;
        let last = counts - vec3f(1.0);
        let shifted = local + 0.5 * steps * last;
        let id = clamp(round(shifted / steps), vec3f(0.0), last);
        var cell = shifted - steps * id;
        let odd = vec3<i32>(id) & vec3<i32>(1);
        cell = select(cell, -cell, odd == vec3<i32>(1));
        return brush_distance(kind, hs, b, cell);
    }
    if (repeat == 2u) {
        let a = shapes[base + 9u];
        let radius = a.x;
        let count = a.y;
        let axis = u32(a.z);
        var r = local.zy;
        if (axis == 1u) { r = local.zx; }
        if (axis == 2u) { r = local.yx; }
        let angle_step = TAU / count;
        let id = floor(atan2(r.y, r.x) / angle_step);
        var best = 1e30;
        for (var k = 0; k < 2; k++) {
            let angle = angle_step * (id + f32(k));
            let s = sin(angle);
            let c = cos(angle);
            let turned = vec2f(c * r.x + s * r.y, -s * r.x + c * r.y);
            var q = vec3f(local.x, turned.y, turned.x - radius);
            if (axis == 1u) { q = vec3f(turned.y, local.y, turned.x - radius); }
            if (axis == 2u) { q = vec3f(turned.y, turned.x - radius, local.z); }
            best = min(best, brush_distance(kind, hs, b, q));
        }
        return best;
    }
    return brush_distance(kind, hs, b, local);
}

// Bounds tests (op kind 4: [4, ops of the node, blend + strength, 0], box low with the field's fit in w, box high, then the
// node's ops and the blend that combines it with what came before; never for an intersect or shell, which decide the
// result away from their shape). A node whose distance to its box, times the fit (how much of the true distance its field
// gives at least: an ellipsoid's is less), exceeds the accumulated distance's size by the blend and this margin is far:
// every blend leaves the accumulated distance as it is there, so the node and its blend are skipped and the result is the
// same. The zero surface is in the box. 1e30 turns it off.
var<private> sdf_cull: f32 = 1e30;

fn box_distance(op_index: u32, p: vec3f) -> f32 {
    let low = ops[op_index + 1u];
    let q = max(max(low.xyz - p, p - ops[op_index + 2u].xyz), vec3f(0.0));
    return length(q) * low.w;
}

// The value stack of `map` is eight registers (two vec4s), not a local array: indexed local arrays live in slow local
// memory, and the stack index is the same in every lane (the ops are the same for every point), so the selects below
// branch uniformly. Halved the viewport's frame time. A scene that nests deeper (`GpuScene::stack_depth` over
// `STACK_DEPTH`) sets `sdf_deep` and takes `map_deep`, the array version.
const STACK_DEPTH: u32 = 8u;
var<private> sdf_deep: bool = false;

struct Stack {
    a: vec4f,
    b: vec4f,
}

fn stack_get(s: Stack, i: i32) -> f32 {
    return select(s.a[i & 3], s.b[i & 3], i >= 4);
}

fn stack_set(s: ptr<function, Stack>, i: i32, v: f32) {
    if (i < 4) { (*s).a[i & 3] = v; } else { (*s).b[i & 3] = v; }
}

fn map(p: vec3f) -> f32 {
    let count = sdf_op_count();
    if (count == 0u) { return 1000.0; }
    if (sdf_deep) { return map_deep(p); }
    var stack = Stack(vec4f(0.0), vec4f(0.0));
    var top = 0;
    for (var i = 0u; i < count; i++) {
        let op = ops[i];
        let kind = u32(op.x);
        if (kind == 8u) {
            // A half-space gate (a group's mirror image): off its side, the ops give way to a far distance.
            let plane = ops[i + 1u];
            if (dot(plane.xyz, p) + plane.w < 0.0) { stack_set(&stack, top, 1e10); top++; i += 1u + u32(op.y); } else { i += 1u; }
        } else if (kind == 4u) {
            // Far: the node and the blend after it leave the accumulated distance as it is.
            if (box_distance(i, p) > abs(stack_get(stack, top - 1)) + sdf_cull + op.z) { i += 3u + u32(op.y); } else { i += 2u; }
        } else if (kind == 0u) {
            stack_set(&stack, top, shape_distance(u32(op.y), p));
            top++;
        } else if (kind == 3u) {
            stack_set(&stack, top - 1, stack_get(stack, top - 1) * op.y);
        } else {
            let a = stack_get(stack, top - 1);
            let b = stack_get(stack, top - 2);
            top--;
            stack_set(&stack, top - 1, combine(u32(op.y), a, b, op.z, op.w, kind == 2u));
        }
    }
    return stack.a.x;
}

fn map_deep(p: vec3f) -> f32 {
    let count = sdf_op_count();
    var stack: array<f32, 32>;
    var top = 0;
    for (var i = 0u; i < count; i++) {
        let op = ops[i];
        let kind = u32(op.x);
        if (kind == 8u) {
            let plane = ops[i + 1u];
            if (dot(plane.xyz, p) + plane.w < 0.0) { stack[top] = 1e10; top++; i += 1u + u32(op.y); } else { i += 1u; }
        } else if (kind == 4u) {
            if (box_distance(i, p) > abs(stack[top - 1]) + sdf_cull + op.z) { i += 3u + u32(op.y); } else { i += 2u; }
        } else if (kind == 0u) {
            stack[top] = shape_distance(u32(op.y), p);
            top++;
        } else if (kind == 3u) {
            stack[top - 1] = stack[top - 1] * op.y;
        } else {
            let a = stack[top - 1];
            let b = stack[top - 2];
            top--;
            stack[top - 1] = combine(u32(op.y), a, b, op.z, op.w, kind == 2u);
        }
    }
    return stack[0];
}

// The colour of the surface at a point. The operation list is walked like `map` does, with a colour next to every
// distance: an operation takes the colour of whichever operand the combined distance is closest to (so a cut shows the
// colour of the shape that cut it), and paint colours what is inside its brush. Bounds tests skip far nodes as in `map`
// (with the shading's wide `sdf_cull`, a skipped node's weight in the blend is too small to see). The stacks stay
// arrays: kept in registers like `map`'s, they made the whole view shader about twice as slow (register pressure).
// The colour an operation leaves, from its operands' distances and colours and the combined distance.
fn combined_color(mode: u32, soft: f32, a: f32, b: f32, d: f32, ca: vec3f, cb: vec3f) -> vec3f {
    if (mode == 9u) { return cb; }
    if (mode == 3u) { return mix(cb, ca, clamp(0.5 - 0.5 * a / max(soft, 0.01), 0.0, 1.0)); }
    var da = select(a, -a, mode == 1u);
    if (mode == 10u) { da = -abs(a); }
    let wa = 1.0 / ((d - da) * (d - da) + 1e-6);
    let wb = 1.0 / ((d - b) * (d - b) + 1e-6);
    return (ca * wa + cb * wb) / (wa + wb);
}

fn surface_color(p: vec3f) -> vec3f {
    let count = sdf_op_count();
    var stack: array<f32, 32>;
    var colors: array<vec3f, 32>;
    var top = 0;
    for (var i = 0u; i < count; i++) {
        let op = ops[i];
        let kind = u32(op.x);
        if (kind == 8u) {
            let plane = ops[i + 1u];
            if (dot(plane.xyz, p) + plane.w < 0.0) { stack[top] = 1e10; colors[top] = vec3f(0.5); top++; i += 1u + u32(op.y); } else { i += 1u; }
        } else if (kind == 4u) {
            if (box_distance(i, p) > abs(stack[top - 1]) + sdf_cull + op.z) { i += 3u + u32(op.y); } else { i += 2u; }
        } else if (kind == 0u) {
            let index = u32(op.y);
            stack[top] = shape_distance(index, p);
            colors[top] = shapes[index * STRIDE + 11u].yzw;
            top++;
        } else if (kind == 3u) {
            stack[top - 1] = stack[top - 1] * op.y;
        } else {
            let a = stack[top - 1];
            let b = stack[top - 2];
            let d = combine(u32(op.y), a, b, op.z, op.w, kind == 2u);
            let c = combined_color(u32(op.y), op.z, a, b, d, colors[top - 1], colors[top - 2]);
            top--;
            stack[top - 1] = d;
            colors[top - 1] = c;
        }
    }
    return colors[0];
}
