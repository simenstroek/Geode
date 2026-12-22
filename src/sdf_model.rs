//! The distance field of an SDF Modeler assembly: what a `.sdf` file (see `sdf_file`) describes, as a function from a
//! point to a signed distance. The rules were measured against meshes exported from SDF Modeler; they are written up in
//! `docs/sdf-modeler-notes.md`, and `tools/sdf_calibration` holds the scripts that check them.
//!
//! A spline is a chain of cubic Bezier segments swept by a sphere whose radius is blended along the curve like the
//! position (see `spline_segments`). Nodes of kinds this module does not know report `has_unsupported`.

#![allow(dead_code)] // until the SDF Composer and the Load SDF node use it

use crate::sdf_file::{Layer, Node, SdfFile};
use std::f64::consts::{PI, TAU};

pub type V3 = [f64; 3];
pub type M3 = [[f64; 3]; 3];

// ---- small maths ------------------------------------------------------------------------------------------------

/// Rotation matrix for Euler angles in radians: `Rz · Ry · Rx`.
pub fn euler_matrix(angles: V3) -> M3 {
    let (sx, cx) = angles[0].sin_cos();
    let (sy, cy) = angles[1].sin_cos();
    let (sz, cz) = angles[2].sin_cos();
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    multiply(&rz, &multiply(&ry, &rx))
}

/// A node's frame: its rotation with the signs of its scale folded in, `R · diag(sign(scale))`. A negative scale on an
/// axis mirrors the node along that axis of its own frame (the composer's Flip buttons store a flip that way, as a
/// negative Z scale plus a rotation). The matrix stays orthogonal, so its transpose is still its inverse; sizes come from
/// the scale's magnitude.
pub fn node_frame(rotation: V3, scale: V3) -> M3 {
    let mut m = euler_matrix(rotation);
    for (j, s) in scale.iter().enumerate() {
        if *s < 0.0 {
            for row in m.iter_mut() {
                row[j] = -row[j];
            }
        }
    }
    m
}

pub(crate) fn multiply(a: &M3, b: &M3) -> M3 {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    out
}

/// `Mᵀ · v`: a world vector into the frame the rotation `M` describes.
pub fn into_frame(m: &M3, v: V3) -> V3 {
    [
        m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
        m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
        m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
    ]
}

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// GLSL `sign`: 0 for 0 (Rust's `signum` gives 1).
fn sign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

fn glsl_mod(x: f64, y: f64) -> f64 {
    x - y * (x / y).floor()
}

fn smooth_abs(value: f64, width: f64) -> f64 {
    let a = value.abs();
    if width <= 0.0 || a > width {
        return a;
    }
    let n = width * 0.25;
    let k0 = 2.0 * n - width;
    let k1 = 2.0 * width - 3.0 * n;
    let t = a / width;
    (k0 * t + k1) * t * t + n
}

// ---- combining shapes -------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Add,
    Sub,
    Intersect,
    Paint,
    Push,
    Avoid,
    Emboss,
    Deboss,
    Shell,
    /// Subtract and intersect at once: the body stays whole, with a groove of the blend's shape where the shape's surface
    /// crosses it. Geode's own (SDF Modeler has no such mode).
    Seam,
    None,
}

impl Mode {
    /// The number the GPU interpreter switches on.
    fn code(self) -> f32 {
        match self {
            Mode::Add => 0.0,
            Mode::Sub => 1.0,
            Mode::Intersect => 2.0,
            Mode::Paint => 3.0,
            Mode::Push => 4.0,
            Mode::Avoid => 5.0,
            Mode::Emboss => 6.0,
            Mode::Deboss => 7.0,
            Mode::Shell => 8.0,
            Mode::None => 9.0,
            Mode::Seam => 10.0,
        }
    }

    fn parse(text: Option<&str>) -> Mode {
        match text {
            Some("sub") => Mode::Sub,
            Some("intersect") => Mode::Intersect,
            Some("paint") => Mode::Paint,
            Some("push") => Mode::Push,
            Some("avoid") => Mode::Avoid,
            Some("emboss") => Mode::Emboss,
            Some("deboss") => Mode::Deboss,
            Some("shell") => Mode::Shell,
            Some("seam") => Mode::Seam,
            Some("none") => Mode::None,
            _ => Mode::Add,
        }
    }
}

/// The step of the finite differences that judge which side of a join owns a point, in the units of the join's own
/// group. `owner_shape` in `composer_view.wgsl` uses the same step and the same comparison: keep the two identical, so
/// the Composer's patch view is what the patch builder cuts.
pub const OWNER_STEP: f64 = 1e-4;

/// How much more sensitive to a newly joined side the join must be for that side to take the point over. Without it,
/// exact ties (coincident faces) are decided by rounding, differently in the shader's f32 and here, and flicker.
pub const OWNER_MARGIN: f64 = 0.01;

/// `accumulate`, with the tree path of the node the result follows most: the one a blend of colours would show. It is
/// whichever side of each join the joined distance is more sensitive to, so it holds for every mode. Where both sides
/// count exactly alike (coincident faces of two shapes) the shape joined earlier keeps it.
fn accumulate_owner(items: &[Item], p: V3) -> Option<(f64, Vec<usize>)> {
    let mut total: Option<(f64, Vec<usize>)> = None;
    for (index, item) in items.iter().enumerate() {
        let found = match item {
            Item::Group(group) => {
                let mut best: Option<(f64, Vec<usize>)> = None;
                group.each_local(p, |c| {
                    if let Some(found) = accumulate_owner(&group.children, c)
                        && best.as_ref().is_none_or(|b| found.0 < b.0)
                    {
                        best = Some(found);
                    }
                });
                best.map(|(d, path)| (d * group.scale.abs(), path))
            }
            _ => item.distance(p).map(|d| (d, Vec::new())),
        };
        let Some((d, mut path)) = found else { continue };
        path.insert(0, index);
        let at = item.placement();
        total = Some(match total {
            None => (d, path),
            Some((so_far, owner)) => {
                let join = |a, b| combine(at.mode, a, b, at.blend, at.strength, at.chamfer);
                let e = OWNER_STEP;
                let by_new = (join(d + e, so_far) - join(d - e, so_far)).abs();
                let by_old = (join(d, so_far + e) - join(d, so_far - e)).abs();
                (join(d, so_far), if by_new > by_old * (1.0 + OWNER_MARGIN) { path } else { owner })
            }
        });
    }
    total
}

fn union_smooth(a: f64, b: f64, k: f64) -> f64 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b * (1.0 - h) + a * h - k * h * (1.0 - h)
}

/// `b` minus `a`.
fn subtract_smooth(a: f64, b: f64, k: f64) -> f64 {
    if k <= 0.0 {
        return b.max(-a);
    }
    let h = (0.5 - 0.5 * (b + a) / k).clamp(0.0, 1.0);
    b * (1.0 - h) - a * h + k * h * (1.0 - h)
}

fn intersect_smooth(a: f64, b: f64, k: f64) -> f64 {
    if k <= 0.0 {
        return a.max(b);
    }
    let h = (0.5 - 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b * (1.0 - h) + a * h + k * h * (1.0 - h)
}

fn union_chamfer(a: f64, b: f64, k: f64) -> f64 {
    let half = 0.5 * k;
    a.min(b).min((a - half + b) * 0.5)
}

fn intersect_chamfer(a: f64, b: f64, k: f64) -> f64 {
    let half = 0.5 * k;
    a.max(b).max((b + half + a) * 0.5)
}

fn subtract_chamfer(a: f64, b: f64, k: f64) -> f64 {
    intersect_chamfer(-a, b, k)
}

/// Half the thinnest Shell wall: at radius 0 a Shell is 1 mm thick (in metres; in the units of the group it is in). SDF Modeler
/// uses 0.01 (a 2 cm wall); Geode goes thinner on purpose, for printed parts and small details.
pub const SHELL_MIN_HALF: f64 = 0.0005;

/// `b` with a groove along the surface of `a`: the outline of `b` minus `a` united with `b` intersected with `a`, both blended.
/// That union alone is 0 on all of `a`'s surface inside `b`, a wall without thickness that meshing would find; here the
/// groove only raises `b` within `k` of `a`'s surface, so the inside stays solid and the rest of `b` is unchanged.
fn seam(a: f64, b: f64, k: f64, chamfer: bool) -> f64 {
    let side = a.abs();
    let cut = if chamfer { b.max((b + 0.5 * k - side) * 0.5) } else { subtract_smooth(side, b, k) };
    cut.min(b + (k - side).max(0.0))
}

/// One blend: `a` is the shape being added, `b` what is accumulated so far, `k` the blend width and `r` the radius of
/// the modes that have one.
fn combine(mode: Mode, a: f64, b: f64, k: f64, r: f64, chamfer: bool) -> f64 {
    let union = |x, y| if chamfer { union_chamfer(x, y, k) } else { union_smooth(x, y, k) };
    let subtract = |x, y| if chamfer { subtract_chamfer(x, y, k) } else { subtract_smooth(x, y, k) };
    let intersect = |x, y| if chamfer { intersect_chamfer(x, y, k) } else { intersect_smooth(x, y, k) };
    match mode {
        Mode::Add => union(a, b),
        Mode::Sub => subtract(a, b),
        Mode::Intersect => intersect(a, b),
        Mode::Paint | Mode::None => b,
        Mode::Push => subtract(a - r, b).min(a),
        Mode::Avoid => subtract(b - r, a).min(b),
        Mode::Emboss => union(b, intersect(a, b - r)),
        Mode::Deboss => subtract(subtract(b + r, a), b),
        Mode::Shell => {
            let radius = r + SHELL_MIN_HALF;
            intersect(a, (b + radius).abs() - radius)
        }
        Mode::Seam => seam(a, b, k, chamfer),
    }
}

// ---- primitives -------------------------------------------------------------------------------------------------

/// The shader's "uber primitive": a box with rounded vertical edges (`r.0`), rounded horizontal edges (`r.1`), a
/// taper (`r.2`) and an optional wall (`s.3`). `s` is the half size plus the wall, `r` the radii.
fn uber_primitive(p: V3, size: [f64; 4], radii: [f64; 3]) -> f64 {
    let (mut s, mut r) = (size, radii);
    s[0] -= r[0];
    s[2] -= r[0];
    r[0] -= s[3];
    s[3] -= r[1];
    s[1] -= r[1];
    let b = [r[2], -2.0 * s[1]];
    let length_squared = (b[0] * b[0] + b[1] * b[1]).max(1e-30);
    let ba = [b[0] / length_squared, b[1] / length_squared];
    let d = [p[0].abs() - s[0], p[1].abs() - s[1], p[2].abs() - s[2]];
    let mut q = d[0].max(0.0).hypot(d[2].max(0.0)) + d[0].max(d[2]).min(0.0) - r[0];
    q = q.abs() - s[3];
    let pa = [q, p[1] - s[1]];
    let t = (pa[0] * ba[0] + pa[1] * ba[1]).clamp(0.0, 1.0);
    let diagonal = [pa[0] - r[2] * t, pa[1] - b[1] * t];
    let h0 = [(q - r[2]).max(0.0), p[1] + s[1]];
    let h1 = [q.max(0.0), p[1] - s[1]];
    let squared = |v: [f64; 2]| v[0] * v[0] + v[1] * v[1];
    let nearest = squared(diagonal).min(squared(h0)).min(squared(h1));
    let side = sign((pa[0] * -ba[1] + pa[1] * ba[0]).max(d[1]));
    nearest.sqrt() * side - r[1]
}

fn ellipse_distance(p: [f64; 2], radii: [f64; 2]) -> f64 {
    let p = [p[0].abs(), p[1].abs()];
    let q = [radii[0] * (p[0] - radii[0]), radii[1] * (p[1] - radii[1])];
    let seed: [f64; 2] = if q[0] < q[1] { [0.01, 1.0] } else { [1.0, 0.01] };
    let length = seed[0].hypot(seed[1]);
    let mut cs = [seed[0] / length, seed[1] / length];
    for _ in 0..5 {
        let u = [radii[0] * cs[0], radii[1] * cs[1]];
        let v = [radii[0] * -cs[1], radii[1] * cs[0]];
        let a = (p[0] - u[0]) * v[0] + (p[1] - u[1]) * v[1];
        let c = (p[0] - u[0]) * u[0] + (p[1] - u[1]) * u[1] + v[0] * v[0] + v[1] * v[1];
        let b = (c * c - a * a).max(0.0).sqrt();
        cs = [(cs[0] * b - cs[1] * a) / c, (cs[1] * b + cs[0] * a) / c];
    }
    let d = (p[0] - radii[0] * cs[0]).hypot(p[1] - radii[1] * cs[1]);
    let scaled = (p[0] / radii[0]).powi(2) + (p[1] / radii[1]).powi(2);
    if scaled > 1.0 { d } else { -d }
}

fn cylinder_distance(p: V3, radii: V3) -> f64 {
    let d = ellipse_distance([p[0], p[2]], [radii[0], radii[2]]);
    let w = [d, p[1].abs() - radii[1]];
    w[0].max(w[1]).min(0.0) + w[0].max(0.0).hypot(w[1].max(0.0))
}

fn polygon_distance(p: V3, radii: [f64; 2], points: f64, star: f64, bevel: f64) -> f64 {
    let d1 = polygon_section(p, radii[0], points, star) - bevel;
    let d2 = p[1].abs() - radii[1];
    d1.max(d2).min(0.0) + d1.max(0.0).hypot(d2.max(0.0))
}

/// The distance to the sharp polygon outline in the x/z plane.
fn polygon_section(p: V3, radius_out: f64, points: f64, star: f64) -> f64 {
    let m = points + star * (2.0 - points);
    let an = PI / points;
    let en = PI / m;
    let racs = [radius_out * an.cos(), radius_out * an.sin()];
    let ecs = [en.cos(), en.sin()];
    let (x, z) = (p[0].abs(), p[2]);
    let bn = glsl_mod(x.atan2(z), 2.0 * an) - an;
    let radius = x.hypot(z);
    let mut px = radius * bn.cos() - racs[0];
    let mut pz = radius * bn.sin().abs() - racs[1];
    let t = (-(px * ecs[0] + pz * ecs[1])).clamp(0.0, racs[1] / ecs[1]);
    px += ecs[0] * t;
    pz += ecs[1] * t;
    px.hypot(pz) * sign(px)
}

fn prism_distance(p: V3, half: V3, bevel: f64) -> f64 {
    let x = p[0].abs() - half[0];
    let y = p[1] + half[1];
    let z = p[2];
    let end = [-half[0], half[1] * 2.0];
    let t = ((x * end[0] + y * end[1]) / (end[0] * end[0] + end[1] * end[1])).clamp(0.0, 1.0);
    let segment = [x - end[0] * t, y - end[1] * t];
    let mut d1 = segment[0].hypot(segment[1]);
    if segment[0].max(segment[1]) < 0.0 {
        d1 = -d1.min(y);
    }
    d1 -= bevel;
    let d2 = z.abs() - half[2] - bevel;
    d1.max(0.0).hypot(d2.max(0.0)) + d1.max(d2).min(0.0)
}

/// The brush of a shape with the inputs its distance function needs, worked out once.
#[derive(Clone, Debug)]
enum Brush {
    Sphere { radii: V3 },
    Cube { half: V3, wall: f64, vertical_radius: f64, edge_radius: f64, taper: f64 },
    Cylinder { half: V3, rounding: f64 },
    Prism { half: V3, rounding: f64, inset: f64 },
    Polygon { half: V3, rounding: f64, inset: f64, points: f64, star: f64 },
    /// A profile turned around Y: its points `(radius, height, tangent dr/dy, stray)` (see `lathe_curve`), heights increasing,
    /// and a ball round it in the (radius, height) half plane: its centre height and radius.
    Lathe { points: Vec<[f64; 4]>, middle: f64, reach: f64 },
}

/// The most points a lathe's profile has.
pub const LATHE_PROFILE_POINTS: usize = 22;

/// The profile points a GPU slot after a lathe's own holds, one a record in records 0 to 10.
const LATHE_SLOT_POINTS: usize = 11;

/// Coarse samples a span gets before Newton refines the best one (`composer_sdf_lib.wgsl` uses the same counts).
const LATHE_SAMPLES: usize = 16;
const LATHE_NEWTON: usize = 6;

/// A new lathe's profile `[radius, height]` (a dome), in the shape's size units.
pub const LATHE_DEFAULT: [[f64; 2]; 5] = [[0.5, -0.5], [0.5, -0.1], [0.36, 0.22], [0.14, 0.42], [0.0, 0.5]];

/// The profile `[radius, height]` points of a node (`LATHE_DEFAULT` when it has none), sorted by height, heights closer
/// than 1e-6 merged, radii at least 0.
pub fn lathe_profile(node: &Node) -> Vec<[f64; 2]> {
    let mut points: Vec<[f64; 2]> = node
        .params
        .get("profile")
        .and_then(|v| v.as_array())
        .map(|list| list.iter().filter_map(|p| Some([p.get(0)?.as_f64()?.max(0.0), p.get(1)?.as_f64()?])).collect())
        .unwrap_or_default();
    if points.len() < 2 {
        points = LATHE_DEFAULT.to_vec();
    }
    points.sort_by(|a, b| a[1].total_cmp(&b[1]));
    points.dedup_by(|b, a| b[1] - a[1] < 1e-6);
    points
}

/// The smooth profile as a polyline for drawing its outline in the viewport (the field itself uses the curve).
pub fn lathe_polyline(profile: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let curve = lathe_curve(profile);
    let mut out: Vec<[f64; 2]> = curve
        .windows(2)
        .flat_map(|w| {
            let c = lathe_cubic(w[0], w[1]);
            (0..12).map(move |s| {
                let t = s as f64 / 12.0;
                [lathe_at(c, t).max(0.0), w[0][1] + t * (w[1][1] - w[0][1])]
            })
        })
        .collect();
    out.extend(profile.last().copied());
    out
}

/// The profile's points with their tangents dr/dy for a monotone cubic of radius over height (Fritsch–Carlson tangents,
/// so it never overshoots: each span stays in the box of its two points and the radius never goes below 0 near a
/// pointed end). Two points make a straight line. The fourth number is how far the span to the next point strays from
/// its chord at most: the curve minus the chord is t(1-t)((h m0 - D)(1-t) - (h m1 - D)t) (D the change in radius), and
/// t(1-t)² and t²(1-t) are at most 4/27.
fn lathe_curve(profile: &[[f64; 2]]) -> Vec<[f64; 4]> {
    let n = profile.len();
    let slope: Vec<f64> = profile.windows(2).map(|w| (w[1][0] - w[0][0]) / (w[1][1] - w[0][1])).collect();
    let mut tangent = vec![0.0; n];
    if n >= 2 {
        tangent[0] = slope[0];
        tangent[n - 1] = slope[n - 2];
    }
    for k in 1..n.saturating_sub(1) {
        let (h0, h1) = (profile[k][1] - profile[k - 1][1], profile[k + 1][1] - profile[k][1]);
        let (d0, d1) = (slope[k - 1], slope[k]);
        if d0 * d1 > 0.0 {
            // PCHIP's weighted harmonic mean.
            let (w0, w1) = (2.0 * h1 + h0, h1 + 2.0 * h0);
            tangent[k] = (w0 + w1) / (w0 / d0 + w1 / d1);
        }
    }
    (0..n)
        .map(|k| {
            let stray = if k + 1 < n {
                let (h, d) = (profile[k + 1][1] - profile[k][1], profile[k + 1][0] - profile[k][0]);
                4.0 / 27.0 * ((h * tangent[k] - d).abs() + (h * tangent[k + 1] - d).abs())
            } else {
                0.0
            };
            [profile[k][0], profile[k][1], tangent[k], stray]
        })
        .collect()
}

/// The radius over a span from point `a` to `b` as a cubic in t (0 at `a`, 1 at `b`): its coefficients of 1, t, t², t³.
fn lathe_cubic(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let h = b[1] - a[1];
    [a[0], h * a[2], 3.0 * (b[0] - a[0]) - h * (2.0 * a[2] + b[2]), 2.0 * (a[0] - b[0]) + h * (a[2] + b[2])]
}

fn lathe_at(c: [f64; 4], t: f64) -> f64 {
    ((c[3] * t + c[2]) * t + c[1]) * t + c[0]
}

/// The squared distance from `q` (`y` from the span's start) to a span's curve at t, half its slope over t, and the
/// slope's derivative.
fn lathe_probe(c: [f64; 4], h: f64, x: f64, y: f64, t: f64) -> [f64; 3] {
    let (r, w) = (lathe_at(c, t) - x, t * h - y);
    let dr = (3.0 * c[3] * t + 2.0 * c[2]) * t + c[1];
    [r * r + w * w, r * dr + w * h, dr * dr + r * (6.0 * c[3] * t + 2.0 * c[2]) + h * h]
}

/// The minimum of the squared distance in a bracket whose slope goes from falling at `lo` to rising at `hi`: Newton
/// steps that stay in the bracket, else halving it (where the slope's derivative is not positive).
fn lathe_bracket(c: [f64; 4], h: f64, x: f64, y: f64, mut lo: f64, mut hi: f64) -> f64 {
    let mut t = 0.5 * (lo + hi);
    for _ in 0..LATHE_NEWTON {
        let [_, s, bend] = lathe_probe(c, h, x, y, t);
        if s < 0.0 { lo = t } else { hi = t }
        let newton = t - s / bend;
        t = if bend > 0.0 && newton >= lo && newton <= hi { newton } else { 0.5 * (lo + hi) };
    }
    lathe_probe(c, h, x, y, t)[0]
}

/// The squared distance from `q` to the curve of one span. Where the squared distance is convex over the whole span (q
/// not past the curve's centre of bending: its second derivative over two, r'² + h² + (r - x) r'', is positive, as r
/// stays between the span's end radii and r'' is linear in t), it has one minimum, at an end or in between. Else
/// the samples, and every minimum two of them bracket. A minimum moving from one bracket to the next passes through a
/// sample, so the result is continuous.
fn lathe_span_distance_squared(q: [f64; 2], a: [f64; 4], b: [f64; 4]) -> f64 {
    let c = lathe_cubic(a, b);
    let (h, x, y) = (b[1] - a[1], q[0], q[1] - a[1]);
    let [start, falling, _] = lathe_probe(c, h, x, y, 0.0);
    // (r - x) r'' at its lowest: r - x between its end values, r'' linear in t, so at a corner.
    let (u, v) = ([a[0] - x, b[0] - x], [2.0 * c[2], 2.0 * c[2] + 6.0 * c[3]]);
    let convex = h * h + (u[0] * v[0]).min(u[0] * v[1]).min(u[1] * v[0]).min(u[1] * v[1]) > 0.0;
    if convex {
        let [end, rising, _] = lathe_probe(c, h, x, y, 1.0);
        return if falling >= 0.0 { start } else if rising <= 0.0 { end } else { lathe_bracket(c, h, x, y, 0.0, 1.0) };
    }
    let (mut best, mut falling) = (start, falling < 0.0);
    for i in 1..=LATHE_SAMPLES {
        let hi = i as f64 / LATHE_SAMPLES as f64;
        let [d, s, _] = lathe_probe(c, h, x, y, hi);
        best = best.min(d);
        if falling && s >= 0.0 {
            best = best.min(lathe_bracket(c, h, x, y, (i - 1) as f64 / LATHE_SAMPLES as f64, hi));
        }
        falling = s < 0.0;
    }
    best
}

/// The squared distance from `q` to the segment from `a` to `b`.
fn segment_distance_squared(q: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let e = [b[0] - a[0], b[1] - a[1]];
    let w = [q[0] - a[0], q[1] - a[1]];
    let t = ((w[0] * e[0] + w[1] * e[1]) / (e[0] * e[0] + e[1] * e[1]).max(1e-12)).clamp(0.0, 1.0);
    (w[0] - e[0] * t).powi(2) + (w[1] - e[1] * t).powi(2)
}

/// The distance to the solid the profile curve (see `lathe_curve`) makes turned around Y: the distance in the half plane
/// (radius, height) to the curve and the two flat ends (the axis is inside, not a surface), negative inside.
fn lathe_distance(points: &[[f64; 4]], p: V3) -> f64 {
    let q = [p[0].hypot(p[2]), p[1]];
    let (first, last) = (points[0], points[points.len() - 1]);
    let mut best = segment_distance_squared(q, [0.0, first[1]], [first[0], first[1]]).min(segment_distance_squared(q, [last[0], last[1]], [0.0, last[1]]));
    let mut inside = false;
    // The chords (a span strays from its chord by at most its stray) and the radius at q's height bound the distance
    // from above (and give the sign) ...
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        best = best.min((segment_distance_squared(q, [a[0], a[1]], [b[0], b[1]]).sqrt() + a[3]).powi(2));
        if a[1] <= q[1] && q[1] < b[1] {
            let r = lathe_at(lathe_cubic(a, b), (q[1] - a[1]) / (b[1] - a[1]));
            inside = q[0] < r;
            best = best.min((q[0] - r).powi(2));
        }
    }
    // ... and from below, so only the spans that can be nearer are searched.
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let near = (segment_distance_squared(q, [a[0], a[1]], [b[0], b[1]]).sqrt() - a[3]).max(0.0);
        if near * near < best {
            best = best.min(lathe_span_distance_squared(q, a, b));
        }
    }
    if inside { -best.sqrt() } else { best.sqrt() }
}

impl Brush {
    fn from_node(node: &Node) -> Option<Brush> {
        // A negative scale is a mirror (see `node_frame`); the size is its magnitude.
        let half = node.scale.map(|s| s.abs() * 0.5);
        let smallest = half[0].min(half[1]).min(half[2]);
        let round = node.number("round").unwrap_or(0.0);
        let bevel = node.number("bevel").unwrap_or(0.0);
        let rounding = smallest * (0.01 + 0.99 * round);
        let inset = rounding.max(bevel * smallest);
        Some(match node.text("brush")? {
            "sphere" => Brush::Sphere { radii: half },
            "cube" => {
                let thickness = node.number("thickness").unwrap_or(1.0);
                let cone = node.number("cone").unwrap_or(0.0);
                let hxz = half[0].min(half[2]);
                let hollow = thickness < 0.999;
                let wall = 0.5 * hxz * (0.05 + 0.95 * thickness);
                let mut edge_radius = round * smallest;
                if hollow {
                    edge_radius = edge_radius.min(wall);
                }
                let vertical_radius = edge_radius.max(bevel * hxz);
                let taper = -cone * (hxz - edge_radius).max(0.0);
                let wall = if hollow { wall + taper.abs() } else { 1e3 };
                Brush::Cube { half, wall, vertical_radius, edge_radius, taper }
            }
            "cylinder" => Brush::Cylinder { half, rounding },
            "prism" => Brush::Prism { half, rounding, inset },
            "polygon" => Brush::Polygon {
                half,
                rounding,
                inset,
                points: node.number("points").unwrap_or(6.0).max(3.0),
                star: 1.0 - node.number("star").unwrap_or(0.0),
            },
            // The size scales the profile: X the radius, Y the height (Z is ignored, as for a polygon).
            "lathe" => {
                let points = lathe_curve(&lathe_profile(node).iter().map(|p| [p[0] * 2.0 * half[0], p[1] * 2.0 * half[1]]).collect::<Vec<_>>());
                let middle = 0.5 * (points[0][1] + points[points.len() - 1][1]);
                // Round each span's box (the curve stays in it), not only the points.
                let reach = points
                    .windows(2)
                    .map(|w| w[0][0].max(w[1][0]).hypot((w[0][1] - middle).abs().max((w[1][1] - middle).abs())))
                    .fold(points[0][0].hypot(points[0][1] - middle), f64::max);
                Brush::Lathe { points, middle, reach }
            }
            _ => return None,
        })
    }

    /// `(kind, half size, parameters)` as the GPU interpreter reads them. A solid cube's wall is a smaller number than
    /// the CPU's, which keeps single precision accurate.
    fn gpu(&self) -> (f32, V3, [f32; 4]) {
        match self {
            Brush::Sphere { radii } => (0.0, *radii, [0.0; 4]),
            Brush::Cube { half, wall, vertical_radius, edge_radius, taper } => {
                let wall = if *wall >= 1e2 { 4.0 * half[0].max(half[1]).max(half[2]).max(1.0) } else { *wall };
                (1.0, *half, [wall as f32, *vertical_radius as f32, *edge_radius as f32, *taper as f32])
            }
            Brush::Cylinder { half, rounding } => (2.0, *half, [*rounding as f32, 0.0, 0.0, 0.0]),
            Brush::Prism { half, rounding, inset } => (3.0, *half, [*rounding as f32, *inset as f32, 0.0, 0.0]),
            Brush::Polygon { half, rounding, inset, points, star } => (4.0, *half, [*rounding as f32, *inset as f32, *points as f32, *star as f32]),
            // The point count and a ball (centre height, radius) round the profile; the points follow in the next slot.
            Brush::Lathe { points, middle, reach } => (LATHE_GPU_KIND, self.half_extents(), [points.len() as f32, *middle as f32, *reach as f32, 0.0]),
        }
    }

    /// A lathe's points as the GPU slots after the shape's own hold them: `(r, y, tangent, stray)` per record, 11
    /// points a slot, each slot's record 11 zero (it is read as the slot's selection mark).
    fn gpu_data(&self) -> Vec<[f32; 4]> {
        let Brush::Lathe { points, .. } = self else { return Vec::new() };
        let mut slots = vec![[0.0f32; 4]; points.len().div_ceil(LATHE_SLOT_POINTS) * GPU_SHAPE_STRIDE];
        for (k, p) in points.iter().enumerate() {
            slots[k / LATHE_SLOT_POINTS * GPU_SHAPE_STRIDE + k % LATHE_SLOT_POINTS] = p.map(|v| v as f32);
        }
        slots
    }

    /// Half sizes of a box around the shape along its own axes.
    fn half_extents(&self) -> V3 {
        match self {
            Brush::Sphere { radii } => *radii,
            Brush::Cube { half, .. } | Brush::Prism { half, .. } | Brush::Cylinder { half, .. } => *half,
            // A polygon is round about Y: its X size is its radius.
            Brush::Polygon { half, .. } => [half[0].max(half[2]), half[1], half[0].max(half[2])],
            Brush::Lathe { points, .. } => {
                let r = points.iter().map(|p| p[0]).fold(0.0, f64::max);
                [r, points[0][1].abs().max(points[points.len() - 1][1].abs()), r]
            }
        }
    }

    /// The least and greatest `row · p` over the shape.
    fn span(&self, row: V3) -> (f64, f64) {
        let both = |r: f64| (-r, r);
        // Over circles about Y, each `[radius, height]`.
        let circles = |points: &mut dyn Iterator<Item = [f64; 2]>| {
            let across = row[0].hypot(row[2]);
            points.fold((f64::MAX, f64::MIN), |(lo, hi), [r, y]| (lo.min(row[1] * y - across * r), hi.max(row[1] * y + across * r)))
        };
        match self {
            Brush::Sphere { radii } => both((0..3).map(|k| (row[k] * radii[k]).powi(2)).sum::<f64>().sqrt()),
            Brush::Cube { half, .. } | Brush::Prism { half, .. } => both((0..3).map(|k| (row[k] * half[k]).abs()).sum()),
            Brush::Cylinder { half, .. } => both((row[1] * half[1]).abs() + (row[0] * half[0]).hypot(row[2] * half[2])),
            // Its corners, the first on +Z (`polygon_section`).
            Brush::Polygon { half, points, .. } => {
                let height = (row[1] * half[1]).abs();
                let (lo, hi) = (0..=(points / 2.0) as usize).map(|k| (TAU * k as f64 / points).sin_cos()).fold((f64::MAX, f64::MIN), |(lo, hi), (x, z)| {
                    let (x, z) = ((row[0] * x * half[0]).abs(), row[2] * z * half[0]);
                    (lo.min(z - x), hi.max(z + x))
                });
                (lo - height, hi + height)
            }
            Brush::Lathe { points, .. } => circles(&mut points.iter().map(|p| [p[0], p[1]])),
        }
    }

    /// How far the shape reaches from its centre.
    fn extent(&self) -> f64 {
        match self {
            // An ellipsoid fits in a ball as big as its longest radius.
            Brush::Sphere { radii } => radii[0].max(radii[1]).max(radii[2]),
            // A cylinder is round around its Y axis.
            Brush::Cylinder { half, .. } => {
                let across = half[0].max(half[2]);
                (across * across + half[1] * half[1]).sqrt()
            }
            Brush::Cube { half, .. } | Brush::Prism { half, .. } | Brush::Polygon { half, .. } => (half[0] * half[0] + half[1] * half[1] + half[2] * half[2]).sqrt(),
            // Round the ball its distance falls back to far away, which holds the profile.
            Brush::Lathe { middle, reach, .. } => middle.abs() + reach,
        }
    }

    fn distance(&self, p: V3) -> f64 {
        match self {
            Brush::Sphere { radii } => {
                let length = ((p[0] / radii[0]).powi(2) + (p[1] / radii[1]).powi(2) + (p[2] / radii[2]).powi(2)).sqrt();
                (length - 1.0) * radii[0].min(radii[1]).min(radii[2])
            }
            Brush::Cube { half, wall, vertical_radius, edge_radius, taper } => {
                uber_primitive([p[0], -p[1], p[2]], [half[0], half[1], half[2], *wall], [*vertical_radius, *edge_radius, *taper])
            }
            Brush::Cylinder { half, rounding } => {
                // Rounding all the way would shrink the inner ellipse to a point, which the ellipse distance divides by.
                let r = rounding.min(0.999 * half[0].min(half[2]));
                cylinder_distance(p, [half[0] - r, half[1] - r, half[2] - r]) - r
            }
            Brush::Prism { half, rounding, inset } => {
                prism_distance(p, [half[0] - inset, half[1] - inset, half[2] - inset], (inset - rounding).max(0.0)) - rounding
            }
            Brush::Polygon { half, rounding, inset, points, star } => {
                polygon_distance(p, [half[0] - inset, half[1] - rounding], *points, *star, (inset - rounding).max(0.0)) - rounding
            }
            Brush::Lathe { points, middle, reach } => {
                // Far from its ball, the distance to the ball (as the GPU's `lathe` does).
                let to_bound = p[0].hypot(p[2]).hypot(p[1] - middle) - reach;
                if to_bound > *reach { to_bound } else { lathe_distance(points, p) }
            }
        }
    }
}

// ---- repeats and shapes -----------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Repeat {
    None,
    Linear { steps: V3, counts: V3 },
    Radial { radius: f64, count: f64, axis: usize },
}

impl Repeat {
    fn from_node(node: &Node) -> Repeat {
        match node.text("repeat_mode") {
            Some("radial") => {
                let count = node.number("radial_repeats").unwrap_or(1.0);
                if count <= 1.0 {
                    return Repeat::None;
                }
                let axis = match node.text("repeat_axis") {
                    Some("y") => 1,
                    Some("z") => 2,
                    _ => 0,
                };
                Repeat::Radial { radius: node.number("radius").unwrap_or(1.5), count, axis }
            }
            _ => {
                let counts = node.numbers::<3>("linear_repeats").unwrap_or([1.0; 3]);
                if counts.iter().all(|c| *c <= 1.0) {
                    return Repeat::None;
                }
                Repeat::Linear { steps: node.numbers::<3>("steps").unwrap_or([1.5; 3]), counts }
            }
        }
    }

    /// `(kind, a, b)` for the GPU interpreter: linear steps and counts, or radius, count and axis.
    fn gpu(&self) -> (f32, [f32; 3], [f32; 3]) {
        match self {
            Repeat::None => (0.0, [0.0; 3], [0.0; 3]),
            Repeat::Linear { steps, counts } => (1.0, steps.map(|v| v as f32), counts.map(|v| v as f32)),
            Repeat::Radial { radius, count, axis } => (2.0, [*radius as f32, *count as f32, *axis as f32], [0.0; 3]),
        }
    }

    /// How far the copies spread from the shape's own place.
    fn spread(&self) -> f64 {
        match self {
            Repeat::None => 0.0,
            Repeat::Linear { steps, counts } => (0..3).map(|i| ((counts[i] - 1.0) * steps[i]).abs()).fold(0.0, f64::max),
            Repeat::Radial { radius, .. } => radius.abs(),
        }
    }

    fn distance(&self, brush: &Brush, p: V3) -> f64 {
        match self {
            Repeat::None => brush.distance(p),
            Repeat::Linear { steps, counts } => {
                let mut cell = [0.0; 3];
                for axis in 0..3 {
                    let last = counts[axis] - 1.0;
                    let shifted = p[axis] + 0.5 * steps[axis] * last;
                    let id = (shifted / steps[axis]).round().clamp(0.0, last);
                    let local = shifted - steps[axis] * id;
                    cell[axis] = if (id as i64) & 1 == 0 { local } else { -local };
                }
                brush.distance(cell)
            }
            Repeat::Radial { radius, count, axis } => {
                let r = match axis {
                    0 => [p[2], p[1]],
                    1 => [p[2], p[0]],
                    _ => [p[1], p[0]],
                };
                let step = TAU / count;
                let id = (r[1].atan2(r[0]) / step).floor();
                [step * id, step * (id + 1.0)]
                    .iter()
                    .map(|angle| {
                        let (s, c) = angle.sin_cos();
                        let turned = [c * r[0] + s * r[1], -s * r[0] + c * r[1]];
                        let q = match axis {
                            0 => [p[0], turned[1], turned[0] - radius],
                            1 => [turned[1], p[1], turned[0] - radius],
                            _ => [turned[1], turned[0] - radius, p[2]],
                        };
                        brush.distance(q)
                    })
                    .fold(f64::INFINITY, f64::min)
            }
        }
    }
}

#[derive(Clone, Debug)]
struct Placement {
    mode: Mode,
    blend: f64,
    strength: f64,
    chamfer: bool,
    /// A lower bound of the node's own distance, when one is known (see `Bound`).
    bound: Option<Bound>,
}

/// A ball the node's surface lies in, in its parent's frame: its distance at `p` is at least `lower(p)`. It lets
/// `accumulate` skip a node far enough away that blending it in would give back exactly what was there before.
/// It holds for brushes whose field is never smaller than the true distance outside their ball (`brush_bounds_hold`
/// checks each), and an ellipsoid's, which is at least `fit` of it.
#[derive(Clone, Copy, Debug)]
struct Bound {
    centre: V3,
    radius: f64,
    /// The smallest share of the distance the field gives (an ellipsoid's), 1 for the rest.
    fit: f64,
    /// How far a group's smooth unions can reach below its children's bounds.
    slack: f64,
}

impl Bound {
    fn lower(&self, p: V3) -> f64 {
        let x = ((p[0] - self.centre[0]).powi(2) + (p[1] - self.centre[1]).powi(2) + (p[2] - self.centre[2]).powi(2)).sqrt() - self.radius;
        (if x > 0.0 { x * self.fit } else { x }) - self.slack
    }

    /// The ball of a shape at `centre` (the rotation keeps lengths); a hair larger than the brush reaches, for rounding.
    /// A repeat's copies lie within its radius (radial) or half its span (linear, per axis) of the centre. With a
    /// mirror, see `mirrored`.
    fn of_shape(shape: &Shape) -> Bound {
        let brush = &shape.brush;
        let fit = match brush {
            Brush::Sphere { radii } => radii[0].min(radii[1]).min(radii[2]) / radii[0].max(radii[1]).max(radii[2]),
            _ => 1.0,
        };
        let reach = match brush {
            // A cone can make one end wider than the box.
            Brush::Cube { half, taper, .. } => ((half[0] + taper.abs()).powi(2) + half[1].powi(2) + (half[2] + taper.abs()).powi(2)).sqrt(),
            _ => brush.extent(),
        } + match &shape.repeat {
            Repeat::None => 0.0,
            Repeat::Linear { steps, counts } => (0..3).map(|a| (0.5 * (counts[a] - 1.0) * steps[a]).powi(2)).sum::<f64>().sqrt(),
            Repeat::Radial { radius, .. } => radius.abs(),
        };
        Bound { centre: shape.position, radius: reach, fit, slack: 0.0 }.mirrored(shape.mirror, shape.mirror_blend)
    }

    /// A ball reached through a mirror (the point folded by `smooth_abs` first): the folded point is no nearer the
    /// centre than the point is to the centre moved onto the mirror planes, less the centre's offset from them and the
    /// fold's rounding (a quarter of the blend at most, per axis). Also the hair for rounding.
    fn mirrored(self, mirror: [bool; 3], blend: f64) -> Bound {
        let mut b = self;
        for a in (0..3).filter(|&a| mirror[a]) {
            b.radius += b.centre[a].abs() + 0.25 * blend.max(0.0);
            b.centre[a] = 0.0;
        }
        b.radius += 1e-9 * (b.radius + b.centre.iter().map(|c| c.abs()).sum::<f64>());
        b
    }

    /// A group's ball: around its children's (each node's value is at least the smaller of its own and what came before,
    /// less a quarter of its blend for a union), placed by the group's frame and scale. None if a child has none.
    fn of_group(group: &Group) -> Option<Bound> {
        let shown: Vec<&Item> = group.children.iter().filter(|c| !matches!(c, Item::Skipped)).collect();
        let bounds: Vec<Bound> = shown.iter().map(|c| c.placement().bound).collect::<Option<_>>()?;
        if bounds.is_empty() {
            return None;
        }
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for b in &bounds {
            (0..3).for_each(|k| {
                lo[k] = lo[k].min(b.centre[k] - b.radius);
                hi[k] = hi[k].max(b.centre[k] + b.radius);
            });
        }
        let centre: V3 = std::array::from_fn(|k| 0.5 * (lo[k] + hi[k]));
        let radius = bounds.iter().map(|b| ((b.centre[0] - centre[0]).powi(2) + (b.centre[1] - centre[1]).powi(2) + (b.centre[2] - centre[2]).powi(2)).sqrt() + b.radius).fold(0.0, f64::max);
        let fit = bounds.iter().map(|b| b.fit).fold(1.0, f64::min);
        let slack = bounds.iter().map(|b| b.slack).fold(0.0, f64::max) + shown.iter().skip(1).map(|c| 0.25 * c.placement().blend.max(0.0)).sum::<f64>();
        let s = group.scale.abs();
        let radius = s * radius;
        // One ball per copy of the group, in the parent's frame, then a ball around them.
        let mut balls: Vec<V3> = Vec::new();
        for flip in 0..group.flips.len() {
            for placement in 0..group.placements.len() {
                let (position, frame) = group.copy_frame(flip, placement);
                balls.push(std::array::from_fn(|i| position[i] + s * (frame[i][0] * centre[0] + frame[i][1] * centre[1] + frame[i][2] * centre[2])));
            }
        }
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for b in &balls {
            (0..3).for_each(|k| {
                lo[k] = lo[k].min(b[k]);
                hi[k] = hi[k].max(b[k]);
            });
        }
        let turned: V3 = std::array::from_fn(|k| 0.5 * (lo[k] + hi[k]));
        let radius = balls.iter().map(|b| ((b[0] - turned[0]).powi(2) + (b[1] - turned[1]).powi(2) + (b[2] - turned[2]).powi(2)).sqrt() + radius).fold(0.0, f64::max);
        Some(Bound { centre: turned, radius: radius + 1e-9 * (radius + turned.iter().map(|c| c.abs()).sum::<f64>()), fit, slack: s * slack })
    }
}

impl Placement {
    /// Whether blending in a node whose distance at `p` is at least its bound leaves `so_far` exactly as it is: far
    /// enough outside the blend that the formulas in `combine` give back `so_far` to the bit.
    fn leaves(&self, so_far: f64, p: V3) -> bool {
        if matches!(self.mode, Mode::Paint | Mode::None) {
            return true;
        }
        // A zero could come back as the other zero.
        if so_far == 0.0 || !so_far.is_finite() {
            return false;
        }
        let Some(bound) = &self.bound else { return false };
        let k = self.blend.max(0.0);
        let r = (-self.strength).max(0.0);
        let margin = 1e-7 * (1.0 + so_far.abs() + k);
        let least = match self.mode {
            Mode::Add => so_far + k,
            Mode::Emboss => so_far + k + r,
            Mode::Sub => k - so_far,
            Mode::Seam => k + (-so_far).max(0.0),
            Mode::Deboss => k - so_far + r,
            _ => return false,
        };
        bound.lower(p) >= least + margin
    }
}

impl Placement {
    fn from_node(node: &Node) -> Placement {
        Placement {
            mode: Mode::parse(node.text("mode")),
            blend: node.number("blend").unwrap_or(0.0),
            strength: node.number("blend_strength").unwrap_or(0.0),
            chamfer: node.flag("chamfer").unwrap_or(false),
            bound: None,
        }
    }
}

#[derive(Clone, Debug)]
struct Shape {
    placement: Placement,
    position: V3,
    rotation: M3,
    brush: Brush,
    repeat: Repeat,
    mirror: [bool; 3],
    mirror_blend: f64,
    color: [f32; 3],
}

impl Repeat {
    /// Where the copies lie, `(offset, turn, copy id)`, in the repeating thing's own frame (`parent = offset + turn · local`),
    /// numbered as `Shape::local` numbers them. `flip_odd`: odd linear cells are mirrored (a shape's repeat does that, so
    /// its cells join without a seam; a group's copies are not).
    fn placements(&self, flip_odd: bool) -> Vec<(V3, M3, u32)> {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        // In the brush's frame before the repeat: the offset and turn of each copy.
        let mut copies: Vec<(V3, M3, u32)> = Vec::new();
        match self {
            Repeat::None => copies.push(([0.0; 3], identity, 0)),
            Repeat::Linear { steps, counts } => {
                let ids = |axis: usize| 0..(counts[axis].max(1.0) as u32);
                for z in ids(2) {
                    for y in ids(1) {
                        for x in ids(0) {
                            let id = [x, y, z];
                            let offset = [0, 1, 2].map(|a| steps[a] * id[a] as f64 - 0.5 * steps[a] * (counts[a] - 1.0));
                            let mut turn = identity;
                            for a in 0..3 {
                                if flip_odd && id[a] & 1 == 1 {
                                    turn[a][a] = -1.0;
                                }
                            }
                            copies.push((offset, turn, 8 * (x + 31 * y + 961 * z)));
                        }
                    }
                }
            }
            Repeat::Radial { radius, count, axis } => {
                for k in 0..(*count as usize).max(1) {
                    let (sin, cos) = (TAU * k as f64 / count).sin_cos();
                    let turn = match axis {
                        0 => [[1.0, 0.0, 0.0], [0.0, cos, sin], [0.0, -sin, cos]],
                        1 => [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
                        _ => [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]],
                    };
                    let off = if *axis == 2 { [0.0, *radius, 0.0] } else { [0.0, 0.0, *radius] };
                    let at = [0, 1, 2].map(|i| (0..3).map(|j| turn[i][j] * off[j]).sum::<f64>());
                    copies.push((at, turn, 8 * k as u32));
                }
            }
        }
        copies
    }
}

impl Shape {
    fn distance(&self, p: V3) -> f64 {
        let mut p = p;
        for axis in 0..3 {
            if self.mirror[axis] {
                p[axis] = smooth_abs(p[axis], self.mirror_blend);
            }
        }
        let local = into_frame(&self.rotation, sub(p, self.position));
        self.repeat.distance(&self.brush, local)
    }

    /// The brush's own coordinates at `p` (the parent's frame), after the mirror and repeat folding, and the number of
    /// the copy `p` is in: the mirror bits (1, 2, 4 for X, Y, Z: `p` on the negative side), plus 8 times the repeat
    /// cell (`x + 31 y + 961 z` for a linear repeat, the copy index for a radial one). `shape_local` in
    /// `composer_view.wgsl` is the same function: keep the two identical.
    fn local(&self, p: V3) -> (V3, u32) {
        let mut p = p;
        let mut copy = 0;
        for axis in 0..3 {
            if self.mirror[axis] {
                if p[axis] < 0.0 {
                    copy |= 1 << axis;
                }
                p[axis] = smooth_abs(p[axis], self.mirror_blend);
            }
        }
        let local = into_frame(&self.rotation, sub(p, self.position));
        match &self.repeat {
            Repeat::None => (local, copy),
            Repeat::Linear { steps, counts } => {
                let mut cell = [0.0; 3];
                let mut id = [0.0; 3];
                for axis in 0..3 {
                    let last = counts[axis] - 1.0;
                    let shifted = local[axis] + 0.5 * steps[axis] * last;
                    id[axis] = (shifted / steps[axis]).round().clamp(0.0, last);
                    let at = shifted - steps[axis] * id[axis];
                    cell[axis] = if (id[axis] as i64) & 1 == 0 { at } else { -at };
                }
                (cell, copy + 8 * (id[0] + 31.0 * id[1] + 961.0 * id[2]) as u32)
            }
            Repeat::Radial { radius, count, axis } => {
                let r = match axis {
                    0 => [local[2], local[1]],
                    1 => [local[2], local[0]],
                    _ => [local[1], local[0]],
                };
                let step = TAU / count;
                let id = (r[1].atan2(r[0]) / step).floor();
                let mut best = (f64::INFINITY, [0.0; 3], 0);
                for k in 0..2 {
                    let angle = step * (id + k as f64);
                    let (s, c) = angle.sin_cos();
                    let turned = [c * r[0] + s * r[1], -s * r[0] + c * r[1]];
                    let q = match axis {
                        0 => [local[0], turned[1], turned[0] - radius],
                        1 => [turned[1], local[1], turned[0] - radius],
                        _ => [turned[1], turned[0] - radius, local[2]],
                    };
                    let d = self.brush.distance(q);
                    if d < best.0 {
                        best = (d, q, copy + 8 * (id + k as f64 + 2.0 * count).rem_euclid(*count) as u32);
                    }
                }
                (best.1, best.2)
            }
        }
    }

    /// Where the copies of the shape lie, in its parent's frame, numbered as `local` numbers them: each copy's
    /// `(centre, frame, copy)` with `parent = centre + frame · brush` (outside a mirror's blend band).
    fn copies(&self) -> Vec<(V3, M3, u32)> {
        let copies = self.repeat.placements(true);
        // Into the parent's frame: `parent = position + rotation · (offset + turn · brush)`.
        let mut placed: Vec<(V3, M3, u32)> = copies
            .into_iter()
            .map(|(offset, turn, copy)| {
                let moved = [0, 1, 2].map(|i| self.position[i] + (0..3).map(|j| self.rotation[i][j] * offset[j]).sum::<f64>());
                (moved, multiply(&self.rotation, &turn), copy)
            })
            .collect();
        // A mirror reflects everything so far about the parent's plane through its origin.
        for axis in (0..3).filter(|&a| self.mirror[a]) {
            let reflected: Vec<(V3, M3, u32)> = placed
                .iter()
                .map(|(c, f, copy)| {
                    let mut c = *c;
                    c[axis] = -c[axis];
                    let mut f = *f;
                    f[axis] = f[axis].map(|v| -v);
                    (c, f, copy | 1 << axis)
                })
                .collect();
            placed.extend(reflected);
        }
        placed
    }
}

// ---- splines ----------------------------------------------------------------------------------------------------

/// One Bezier segment of a spline: four control rows (x, y, z, radius) in the spline's parent frame.
pub type Segment = [[f64; 4]; 4];

/// Samples along a segment before the closest one is refined (the GPU's `SPLINE_COARSE`).
const SPLINE_COARSE: usize = 16;
/// Golden-section steps that refine the closest sample (the GPU's `SPLINE_REFINE`).
const SPLINE_REFINE: usize = 12;
/// A segment's smallest radius, as in SDF Modeler.
const SPLINE_MIN_RADIUS: f64 = 0.01;

/// A spline's control points as rows (x, y, z, radius) in its parent's frame: a point's position is in the spline's
/// frame (scaled per axis by the spline's scale), and its radius is half its X scale times the spline's X scale.
/// A point's rotation and its Y and Z scale change nothing, as in SDF Modeler.
pub fn spline_rows(spline: &Node) -> Vec<[f64; 4]> {
    let r = euler_matrix(spline.rotation);
    spline
        .children()
        .iter()
        .filter(|c| c.kind == "control_point" && !c.hidden)
        .map(|c| {
            let q: V3 = std::array::from_fn(|a| c.position[a] * spline.scale[a]);
            let p: V3 = std::array::from_fn(|a| spline.position[a] + r[a][0] * q[0] + r[a][1] * q[1] + r[a][2] * q[2]);
            [p[0], p[1], p[2], 0.5 * c.scale[0].abs() * spline.scale[0].abs()]
        })
        .collect()
}

/// The Bezier segments of a spline node, from its control points. Measured against SDF Modeler's exports
/// (`tools/sdf_calibration/sdftree.py`, `bezier_segments`):
/// - "smooth": a clamped uniform cubic B-spline (the end points repeated three times); it passes through the ends only.
/// - "precise": through every point. An inner point's tangent is the Catmull-Rom one, `(next − previous) / 2`, for the
///   radius too. An end point's handle blends the one-sided tangent and the natural end (halfway to the next handle,
///   so the curve does not bend there; position only) by the curvature, and every handle is scaled by the curvature:
///   curvature 0 gives straight pieces.
pub fn spline_segments(spline: &Node) -> Vec<Segment> {
    let rows = spline_rows(spline);
    let curvature = spline.number("curvature").unwrap_or(1.0).clamp(0.0, 1.0);
    bezier_segments(&rows, spline.text("spline_behavior") == Some("smooth"), curvature)
}

pub(crate) fn bezier_segments(p: &[[f64; 4]], smooth: bool, c: f64) -> Vec<Segment> {
    let n = p.len();
    if n < 2 {
        return Vec::new();
    }
    let lerp = |a: [f64; 4], b: [f64; 4], t: f64| -> [f64; 4] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) };
    if smooth && n > 2 {
        let mut q = vec![p[0], p[0]];
        q.extend_from_slice(p);
        q.extend([p[n - 1], p[n - 1]]);
        let mut segments = Vec::new();
        for w in q.windows(4) {
            let [a, b, cc, d] = [w[0], w[1], w[2], w[3]];
            let start: [f64; 4] = std::array::from_fn(|i| (a[i] + 4.0 * b[i] + cc[i]) / 6.0);
            let end: [f64; 4] = std::array::from_fn(|i| (b[i] + 4.0 * cc[i] + d[i]) / 6.0);
            if (0..4).all(|i| (start[i] - end[i]).abs() < 1e-12) {
                continue;
            }
            segments.push([start, lerp(b, cc, 1.0 / 3.0), lerp(b, cc, 2.0 / 3.0), end]);
        }
        return segments;
    }
    let mut tangent = vec![[0.0; 4]; n];
    for i in 0..n {
        let (before, after) = (p[i.saturating_sub(1)], p[(i + 1).min(n - 1)]);
        let half = if i == 0 || i == n - 1 { 1.0 } else { 0.5 };
        tangent[i] = std::array::from_fn(|k| half * (after[k] - before[k]));
    }
    let mut out: Vec<[f64; 4]> = tangent.iter().map(|t| t.map(|v| v / 3.0)).collect();
    let mut inward = out.clone();
    if n > 2 {
        for k in 0..3 {
            let natural_start = 0.5 * ((p[1][k] - tangent[1][k] / 3.0) - p[0][k]);
            let natural_end = 0.5 * (p[n - 1][k] - (p[n - 2][k] + tangent[n - 2][k] / 3.0));
            out[0][k] = (1.0 - c) * out[0][k] + c * natural_start;
            inward[n - 1][k] = (1.0 - c) * inward[n - 1][k] + c * natural_end;
        }
    }
    (0..n - 1)
        .map(|i| {
            let (a, b) = (p[i], p[i + 1]);
            [a, std::array::from_fn(|k| a[k] + c * out[i][k]), std::array::from_fn(|k| b[k] - c * inward[i + 1][k]), b]
        })
        .collect()
}

pub(crate) fn bezier_row(s: &Segment, t: f64) -> [f64; 4] {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    std::array::from_fn(|k| w[0] * s[0][k] + w[1] * s[1][k] + w[2] * s[2][k] + w[3] * s[3][k])
}

/// The sphere around a segment (its control rows' hull holds the curve and the radius): (centre, reach).
pub fn segment_bound(s: &Segment) -> (V3, f64) {
    let centre: V3 = std::array::from_fn(|k| (s[0][k] + s[1][k] + s[2][k] + s[3][k]) / 4.0);
    let spread = s.iter().map(|r| ((r[0] - centre[0]).powi(2) + (r[1] - centre[1]).powi(2) + (r[2] - centre[2]).powi(2)).sqrt()).fold(0.0, f64::max);
    let radius = s.iter().map(|r| r[3].max(SPLINE_MIN_RADIUS)).fold(0.0, f64::max);
    (centre, spread + radius)
}

/// The distance to the spheres swept along a segment: the closest of `SPLINE_COARSE` samples, refined by golden
/// sections. Far from the segment (beyond its reach again) it gives the bound sphere's distance instead, a lower bound.
/// `composer_sdf_lib.wgsl` (`spline_segment`) does exactly the same.
pub fn segment_distance(s: &Segment, p: V3) -> f64 {
    let (centre, reach) = segment_bound(s);
    let to_bound = ((p[0] - centre[0]).powi(2) + (p[1] - centre[1]).powi(2) + (p[2] - centre[2]).powi(2)).sqrt() - reach;
    if to_bound > reach {
        return to_bound;
    }
    segment_closest(s, p).0
}

/// The distance to the spheres swept along a segment and the curve parameter of the closest one, without the far-away
/// shortcut of `segment_distance` (same sampling).
pub(crate) fn segment_closest(s: &Segment, p: V3) -> (f64, f64) {
    let sphere = |t: f64| {
        let c = bezier_row(s, t);
        ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt() - c[3].max(SPLINE_MIN_RADIUS)
    };
    let (mut best, mut best_t) = (f64::MAX, 0.0);
    for i in 0..=SPLINE_COARSE {
        let t = i as f64 / SPLINE_COARSE as f64;
        let d = sphere(t);
        if d < best {
            (best, best_t) = (d, t);
        }
    }
    let step = 1.0 / SPLINE_COARSE as f64;
    let (mut lo, mut hi) = ((best_t - step).max(0.0), (best_t + step).min(1.0));
    for _ in 0..SPLINE_REFINE {
        let (a, b) = (lo + 0.381966 * (hi - lo), lo + 0.618034 * (hi - lo));
        if sphere(a) < sphere(b) {
            hi = b;
        } else {
            lo = a;
        }
    }
    let t = 0.5 * (lo + hi);
    let d = sphere(t);
    if d < best { (d, t) } else { (best, best_t) }
}

#[derive(Clone, Debug)]
struct Spline {
    placement: Placement,
    segments: Vec<Segment>,
    mirror: [bool; 3],
    mirror_blend: f64,
    color: [f32; 3],
}

impl Spline {
    fn distance(&self, p: V3) -> f64 {
        let mut p = p;
        for axis in 0..3 {
            if self.mirror[axis] {
                p[axis] = smooth_abs(p[axis], self.mirror_blend);
            }
        }
        self.segments.iter().map(|s| segment_distance(s, p)).fold(f64::MAX, f64::min)
    }
}

#[derive(Clone, Debug)]
struct Group {
    placement: Placement,
    position: V3,
    rotation: M3,
    scale: f64,
    children: Vec<Item>,
    /// The mirror image(s) of the whole group about the parent's planes through its origin: one sign per axis for each
    /// image (the group itself first). The images are united, each counting only on its own side of the planes.
    flips: Vec<[f64; 3]>,
    /// Which axes are mirrored. An image is the group's side of the plane folded over, like a shape's mirror: each image
    /// counts only on its own side, so what the group has past the plane is dropped and its mirror image stands in.
    mirrored: [bool; 3],
    /// The repeat's copies in the group's own frame, `(offset, turn, copy)` (a single identity when there is no repeat).
    /// Unlike a shape's, odd linear cells are not flipped.
    placements: Vec<(V3, M3, u32)>,
}

/// The box around a shape or around what a group holds, in the node's own frame: before its position, rotation, mirror and
/// repeat, and for a group before its scale. `None` for other nodes and for an empty group. A group's is measured on its
/// surface, so what its cuts and mirrors take away does not count.
pub fn size_box(node: &Node) -> Option<(V3, V3)> {
    let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    match node.kind.as_str() {
        "shape" => {
            let brush = Brush::from_node(node)?;
            let spans = identity.map(|row| brush.span(row));
            Some((spans.map(|s| s.0), spans.map(|s| s.1)))
        }
        "group" => {
            let items = compile_nodes(node.children(), &mut false);
            let mut out = None;
            content_box(&items, &Up { t: [0.0; 3], r: identity, s: 1.0 }, &mut out);
            out.map(|loose| surface_box(&items, loose))
        }
        _ => None,
    }
}

/// The box around the body `items` make, given a box around the items themselves. Each side is searched from outside: the
/// farthest cell is dropped when the distance shows it empty, else split, until none is farther out than the farthest
/// point found on the surface, but for `MISSED` of the largest side (what sticks out by less may be passed over).
fn surface_box(items: &[Item], loose: (V3, V3)) -> (V3, V3) {
    const MISSED: f64 = 0.02;
    // Blends may swell past the items.
    let room = 0.1 * (0..3).map(|a| loose.1[a] - loose.0[a]).fold(0.0, f64::max);
    let half: V3 = std::array::from_fn(|a| 0.5 * (loose.1[a] - loose.0[a]) + room);
    let whole: (V3, V3) = (std::array::from_fn(|a| 0.5 * (loose.0[a] + loose.1[a])), half);
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    let mut sides = [[0.0; 2]; 3];
    for (axis, ends) in sides.iter_mut().enumerate() {
        for (end, out) in ends.iter_mut().zip([-1.0, 1.0]) {
            let reach = |(c, h): &(V3, V3)| out * c[axis] + h[axis];
            let order = |cell: &(V3, V3)| (reach(cell) / half[axis] * 1e9) as i64;
            let mut cells = vec![whole];
            let mut queue = std::collections::BinaryHeap::from([(order(&whole), 0)]);
            while let Some((_, k)) = queue.pop() {
                let (c, h) = cells[k];
                let solid = if out < 0.0 { -lo[axis] } else { hi[axis] };
                *end = solid;
                // Nothing is farther out. (Or the search takes too long, and the box stays a little loose.)
                if lo[axis] <= hi[axis] && reach(&(c, h)) <= solid + MISSED * (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) {
                    break;
                }
                if cells.len() > 10_000 {
                    *end = reach(&(c, h));
                    break;
                }
                let Some(d) = accumulate(items, c) else { continue };
                // From a solid point, straight out to the surface: the ball around each point on the way is solid too.
                let (mut at, mut depth) = (c, -d);
                for _ in 0..40 {
                    if depth < 0.0 {
                        break;
                    }
                    for a in 0..3 {
                        (lo[a], hi[a]) = (lo[a].min(at[a] - depth), hi[a].max(at[a] + depth));
                    }
                    at[axis] += out * depth.max(1e-5 * half[axis]);
                    depth = accumulate(items, at).map_or(-1.0, |d| -d);
                }
                if d > 1.2 * (h[0] * h[0] + h[1] * h[1] + h[2] * h[2]).sqrt() {
                    continue;
                }
                let widest = (0..3).max_by(|a, b| h[*a].total_cmp(&h[*b])).unwrap();
                for sign in [-0.5, 0.5] {
                    let mut part = (c, h);
                    part.0[widest] += sign * h[widest];
                    part.1[widest] *= 0.5;
                    queue.push((order(&part), cells.len()));
                    cells.push(part);
                }
            }
        }
    }
    if lo[0] > hi[0] { loose } else { (sides.map(|s| -s[0]), sides.map(|s| s[1])) }
}

/// Grows `out` around the items, placed by `up`, whatever they do to the body.
fn content_box(items: &[Item], up: &Up, out: &mut Option<(V3, V3)>) {
    let mut grow = |lo: V3, hi: V3| {
        let (l, h) = out.get_or_insert((lo, hi));
        for a in 0..3 {
            (l[a], h[a]) = (l[a].min(lo[a]), h[a].max(hi[a]));
        }
    };
    let flips = |mirror: [bool; 3]| (0..8usize).filter(move |f| (0..3).all(|a| f >> a & 1 == 0 || mirror[a])).map(|f| [0, 1, 2].map(|a| if f >> a & 1 == 1 { -1.0 } else { 1.0 }));
    for item in items {
        match item {
            Item::Shape(shape) => {
                // Of a linear array, the copies at its corners are enough.
                let copies = match &shape.repeat {
                    Repeat::Linear { steps, counts } => flips([true; 3]).map(|f| ([0, 1, 2].map(|a| f[a] * 0.5 * steps[a] * (counts[a] - 1.0)), [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], 0)).collect(),
                    other => other.placements(false),
                };
                for flip in flips(shape.mirror) {
                    for (offset, turn, _) in &copies {
                        let at: V3 = std::array::from_fn(|i| flip[i] * (shape.position[i] + (0..3).map(|j| shape.rotation[i][j] * offset[j]).sum::<f64>()));
                        let mut frame = multiply(&shape.rotation, turn);
                        for (row, f) in frame.iter_mut().zip(flip) {
                            *row = row.map(|v| v * f);
                        }
                        let (centre, frame) = (apply_up(up, at), multiply(&up.r, &frame));
                        let spans = frame.map(|row| shape.brush.span(row.map(|v| v * up.s)));
                        grow([0, 1, 2].map(|a| centre[a] + spans[a].0), [0, 1, 2].map(|a| centre[a] + spans[a].1));
                    }
                }
            }
            Item::Spline(spline) => {
                for flip in flips(spline.mirror) {
                    for (segment, k) in spline.segments.iter().flat_map(|s| (0..=16).map(move |k| (s, k))) {
                        let [x, y, z, r] = bezier_row(segment, k as f64 / 16.0);
                        let (at, r) = (apply_up(up, [x * flip[0], y * flip[1], z * flip[2]]), r.max(SPLINE_MIN_RADIUS) * up.s.abs());
                        grow(at.map(|v| v - r), at.map(|v| v + r));
                    }
                }
            }
            Item::Group(group) => {
                for flip in 0..group.flips.len() {
                    for placement in 0..group.placements.len() {
                        let (at, frame) = group.copy_frame(flip, placement);
                        let inner = Up { t: apply_up(up, at), r: multiply(&up.r, &frame), s: up.s * group.scale };
                        let mut held = None;
                        content_box(&group.children, &inner, &mut held);
                        if let Some((lo, hi)) = held {
                            grow(lo, hi);
                        }
                    }
                }
            }
            Item::Skipped => {}
        }
    }
}

/// Most copies a group's mirror and repeat make together.
pub const GROUP_COPY_LIMIT: usize = 4096;

impl Group {
    fn from_node(node: &Node, children: Vec<Item>) -> Group {
        let mut mirror = [node.flag("mirror_x").unwrap_or(false), node.flag("mirror_y").unwrap_or(false), node.flag("mirror_z").unwrap_or(false)];
        let mut repeat = Repeat::from_node(node);
        let mut placements = repeat.placements(false);
        if placements.len() * (1 << mirror.iter().filter(|m| **m).count()) > GROUP_COPY_LIMIT {
            (mirror, repeat) = ([false; 3], Repeat::None);
            placements = repeat.placements(false);
        }
        let mut flips = vec![[1.0; 3]];
        for axis in (0..3).filter(|a| mirror[*a]) {
            for k in 0..flips.len() {
                let mut f = flips[k];
                f[axis] = -1.0;
                flips.push(f);
            }
        }
        Group {
            placement: Placement::from_node(node),
            position: node.position,
            rotation: node_frame(node.rotation, node.scale),
            scale: if node.scale[0] == 0.0 { 1.0 } else { node.scale[0].abs() },
            children,
            flips,
            mirrored: mirror,
            placements,
        }
    }

    /// The children's coordinates for every copy at `p` (the parent's frame): reflect, into the group's frame, into the copy.
    fn each_local(&self, p: V3, mut f: impl FnMut(V3)) {
        for flip in &self.flips {
            if (0..3).any(|a| self.mirrored[a] && flip[a] * p[a] < 0.0) {
                continue;
            }
            let q = [p[0] * flip[0], p[1] * flip[1], p[2] * flip[2]];
            let g = into_frame(&self.rotation, sub(q, self.position)).map(|v| v / self.scale);
            for (offset, turn, _) in &self.placements {
                f(into_frame(turn, sub(g, *offset)));
            }
        }
    }

    /// `(position, frame)` of copy `(flip, placement)` in the parent's frame: `parent = position + frame · (scale · child)`.
    fn copy_frame(&self, flip: usize, placement: usize) -> (V3, M3) {
        let (offset, turn, _) = &self.placements[placement];
        let f = self.flips[flip];
        let moved: V3 = std::array::from_fn(|i| f[i] * (self.position[i] + (0..3).map(|j| self.rotation[i][j] * self.scale * offset[j]).sum::<f64>()));
        let mut frame = multiply(&self.rotation, turn);
        for (i, row) in frame.iter_mut().enumerate() {
            *row = row.map(|v| v * f[i]);
        }
        (moved, frame)
    }

    /// The distance of the children, in the group's units (before its scale), the nearest copy's.
    fn children_distance(&self, p: V3) -> Option<f64> {
        let mut best: Option<f64> = None;
        self.each_local(p, |c| {
            if let Some(d) = accumulate(&self.children, c) {
                best = Some(best.map_or(d, |b| b.min(d)));
            }
        });
        best
    }
}

#[derive(Clone, Debug)]
enum Item {
    Shape(Shape),
    Group(Group),
    Spline(Spline),
    /// A hidden or unsupported node: it keeps its place so indices match the file's tree.
    Skipped,
}

static SKIPPED_PLACEMENT: Placement = Placement { mode: Mode::None, blend: 0.0, strength: 0.0, chamfer: false, bound: None };

impl Item {
    fn placement(&self) -> &Placement {
        match self {
            Item::Shape(shape) => &shape.placement,
            Item::Group(group) => &group.placement,
            Item::Spline(spline) => &spline.placement,
            Item::Skipped => &SKIPPED_PLACEMENT,
        }
    }

    fn distance(&self, p: V3) -> Option<f64> {
        match self {
            Item::Skipped => None,
            Item::Shape(shape) => Some(shape.distance(p)),
            Item::Spline(spline) => Some(spline.distance(p)),
            Item::Group(group) => group.children_distance(p).map(|d| d * group.scale.abs()),
        }
    }
}

/// The siblings combined front to back; `None` when there is nothing to show.
fn accumulate(items: &[Item], p: V3) -> Option<f64> {
    let mut total: Option<f64> = None;
    for item in items {
        if total.is_some_and(|so_far| item.placement().leaves(so_far, p)) {
            continue;
        }
        let Some(d) = item.distance(p) else { continue };
        let placement = item.placement();
        total = Some(match total {
            None => d,
            Some(so_far) => combine(placement.mode, d, so_far, placement.blend, placement.strength, placement.chamfer),
        });
    }
    total
}

fn compile_nodes(nodes: &[Node], has_unsupported: &mut bool) -> Vec<Item> {
    let mut items = Vec::new();
    for node in nodes {
        if node.hidden {
            items.push(Item::Skipped);
            continue;
        }
        match node.kind.as_str() {
            "shape" => {
                let Some(brush) = Brush::from_node(node) else {
                    *has_unsupported = true;
                    items.push(Item::Skipped);
                    continue;
                };
                items.push(Item::Shape(Shape {
                    placement: Placement::from_node(node),
                    position: node.position,
                    rotation: node_frame(node.rotation, node.scale),
                    // A lathe is not repeated (the GPU reads its points where a repeat's settings would be used).
                    repeat: if matches!(brush, Brush::Lathe { .. }) { Repeat::None } else { Repeat::from_node(node) },
                    brush,
                    mirror: [
                        node.flag("mirror_x").unwrap_or(false),
                        node.flag("mirror_y").unwrap_or(false),
                        node.flag("mirror_z").unwrap_or(false),
                    ],
                    mirror_blend: node.number("mirror_blend").unwrap_or(0.0),
                    color: node.color.map(|c| c.clamp(0.0, 1.0) as f32),
                }));
            }
            "group" => items.push(Item::Group(Group::from_node(node, compile_nodes(node.children(), has_unsupported)))),
            "spline" => {
                let segments = spline_segments(node);
                if segments.is_empty() {
                    items.push(Item::Skipped);
                    continue;
                }
                items.push(Item::Spline(Spline {
                    placement: Placement::from_node(node),
                    segments,
                    mirror: [
                        node.flag("mirror_x").unwrap_or(false),
                        node.flag("mirror_y").unwrap_or(false),
                        node.flag("mirror_z").unwrap_or(false),
                    ],
                    mirror_blend: node.number("mirror_blend").unwrap_or(0.0),
                    color: node.color.map(|c| c.clamp(0.0, 1.0) as f32),
                }));
            }
            _ => {
                *has_unsupported = true;
                items.push(Item::Skipped);
            }
        }
    }
    // Children first (`compile_nodes` of a group has set theirs), so a group's ball can be made from them.
    for item in &mut items {
        let bound = match &*item {
            Item::Shape(shape) => Some(Bound::of_shape(shape)),
            Item::Spline(spline) => {
                let balls: Vec<(V3, f64)> = spline.segments.iter().map(segment_bound).collect();
                let centre: V3 = std::array::from_fn(|k| balls.iter().map(|b| b.0[k]).sum::<f64>() / balls.len() as f64);
                let radius = balls.iter().map(|b| ((b.0[0] - centre[0]).powi(2) + (b.0[1] - centre[1]).powi(2) + (b.0[2] - centre[2]).powi(2)).sqrt() + b.1).fold(0.0, f64::max);
                Some(Bound { centre, radius, fit: 1.0, slack: 0.0 }.mirrored(spline.mirror, spline.mirror_blend))
            }
            Item::Group(group) => Bound::of_group(group),
            _ => None,
        };
        match item {
            Item::Shape(x) => x.placement.bound = bound,
            Item::Spline(x) => x.placement.bound = bound,
            Item::Group(x) => x.placement.bound = bound,
            Item::Skipped => {}
        }
    }
    items
}

// ---- layers -----------------------------------------------------------------------------------------------------

/// One layer of a file: its assembly's shape tree and the layer's placement of it.
#[derive(Clone, Debug)]
pub struct LayerField {
    pub name: String,
    pub hidden: bool,
    pub has_unsupported: bool,
    position: V3,
    rotation: M3,
    scale: V3,
    items: Vec<Item>,
}

impl LayerField {
    /// The signed distance at `p` in the file's own coordinates (the layer's position, rotation and scale applied);
    /// `None` for a layer with nothing to draw.
    pub fn distance(&self, p: V3) -> Option<f64> {
        let local = into_frame(&self.rotation, sub(p, self.position));
        let local = [local[0] / self.scale[0], local[1] / self.scale[1], local[2] / self.scale[2]];
        accumulate(&self.items, local).map(|d| d * self.scale[0].abs())
    }

    /// Turns every chamfer blend into a hard join. Inside a chamfer both sides count exactly alike, so which of them owns
    /// a point there is down to rounding. A hard Seam would be none at all: it becomes a smooth one
    /// of half the blend, whose groove is as wide and as deep and has sides of its own.
    pub fn without_chamfers(mut self) -> Self {
        fn walk(items: &mut [Item]) {
            for item in items {
                let placement = match item {
                    Item::Shape(shape) => &mut shape.placement,
                    Item::Spline(spline) => &mut spline.placement,
                    Item::Group(group) => {
                        walk(&mut group.children);
                        &mut group.placement
                    }
                    Item::Skipped => continue,
                };
                if placement.chamfer {
                    let blend = if placement.mode == Mode::Seam { 0.5 * placement.blend } else { 0.0 };
                    (placement.blend, placement.chamfer) = (blend, false);
                }
            }
        }
        walk(&mut self.items);
        self
    }

    /// The tree path of the node that shapes the surface at `p`, in the assembly's frame.
    pub fn owner(&self, p: V3) -> Option<Vec<usize>> {
        accumulate_owner(&self.items, p).map(|(_, path)| path)
    }

    /// `owner` at `p` in the file's own coordinates (the layer's placement applied, as `distance` does).
    pub fn owner_in_file(&self, p: V3) -> Option<Vec<usize>> {
        let local = into_frame(&self.rotation, sub(p, self.position));
        self.owner([local[0] / self.scale[0], local[1] / self.scale[1], local[2] / self.scale[2]])
    }

    /// The distance of one node alone (its subtree, for a group) at `p` in the assembly's frame, group frames along
    /// `path` applied. `path` indexes the file's tree; `None` for a hidden or unsupported node.
    pub fn node_distance(&self, path: &[usize], p: V3) -> Option<f64> {
        fn walk(items: &[Item], path: &[usize], p: V3) -> Option<f64> {
            let item = items.get(*path.first()?)?;
            // A control point stands for its spline.
            if path.len() == 1 || matches!(item, Item::Spline(_)) {
                return item.distance(p);
            }
            let Item::Group(group) = item else { return None };
            let mut best: Option<f64> = None;
            group.each_local(p, |c| {
                if let Some(d) = walk(&group.children, &path[1..], c) {
                    best = Some(best.map_or(d, |b| b.min(d)));
                }
            });
            best.map(|d| d * group.scale.abs())
        }
        walk(&self.items, path, p)
    }

    /// A shape's own coordinates at `p` (the assembly's frame) and the copy of its mirrors and repeats `p` is in (see
    /// `Shape::local`); the coordinates are in the shape's brush units (times `Primitive::scale` for the assembly's).
    /// `None` when `path` is not a shape.
    pub fn shape_copy(&self, path: &[usize], p: V3) -> Option<(V3, u32)> {
        self.shape_copy_and_distance(path, p).map(|(q, copy, _)| (q, copy))
    }

    /// `shape_copy` and the distance of the copy's own brush at its coordinates (in brush units; negative inside).
    pub fn shape_copy_and_distance(&self, path: &[usize], p: V3) -> Option<(V3, u32, f64)> {
        fn walk(items: &[Item], path: &[usize], p: V3) -> Option<(V3, u32, f64)> {
            match items.get(*path.first()?)? {
                Item::Shape(shape) if path.len() == 1 => {
                    let (q, copy) = shape.local(p);
                    Some((q, copy, shape.brush.distance(q)))
                }
                Item::Group(group) => {
                    // The nearest group copy's.
                    let mut best: Option<(V3, u32, f64)> = None;
                    group.each_local(p, |c| {
                        if let Some(found) = walk(&group.children, &path[1..], c)
                            && best.is_none_or(|b| found.2 < b.2)
                        {
                            best = Some(found);
                        }
                    });
                    best
                }
                _ => None,
            }
        }
        walk(&self.items, path, p)
    }

    /// A point of the file's coordinates in the assembly's own frame (the reverse of `to_file`).
    pub fn to_assembly(&self, p: V3) -> V3 {
        let local = into_frame(&self.rotation, sub(p, self.position));
        [local[0] / self.scale[0], local[1] / self.scale[1], local[2] / self.scale[2]]
    }

    /// A point in the assembly's own frame, in the file's coordinates (the layer's scale, rotation and position applied).
    pub fn to_file(&self, p: V3) -> V3 {
        let s = [p[0] * self.scale[0], p[1] * self.scale[1], p[2] * self.scale[2]];
        let m = &self.rotation;
        [0, 1, 2].map(|i| self.position[i] + m[i][0] * s[0] + m[i][1] * s[1] + m[i][2] * s[2])
    }

    /// The layer's scale (the factor from the assembly's units to the file's).
    pub fn layer_scale(&self) -> f64 {
        self.scale[0].abs()
    }

    /// How thick every Shell wall (of a shape, spline or group) is, in world units: `2 (radius + SHELL_MIN_HALF)` in the
    /// frame the Shell is joined in, times that frame's scale and the layer's.
    pub fn shell_walls(&self) -> Vec<f64> {
        fn walk(items: &[Item], scale: f64, out: &mut Vec<f64>) {
            for item in items {
                let at = item.placement();
                if at.mode == Mode::Shell {
                    out.push(2.0 * (at.strength + SHELL_MIN_HALF) * scale);
                }
                if let Item::Group(group) = item {
                    walk(&group.children, scale * group.scale.abs(), out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.items, self.layer_scale(), &mut out);
        out
    }

    /// Thickens every Shell wall thinner than `least` (world units) to `least`, for a mesher that cannot resolve a thinner
    /// sheet. How many walls changed.
    pub fn thicken_shells(&mut self, least: f64) -> usize {
        fn walk(items: &mut [Item], scale: f64, least: f64) -> usize {
            let mut changed = 0;
            for item in items {
                let child_scale = match item {
                    Item::Group(group) => Some(scale * group.scale.abs()),
                    _ => None,
                };
                let at = match item {
                    Item::Shape(shape) => &mut shape.placement,
                    Item::Group(group) => &mut group.placement,
                    Item::Spline(spline) => &mut spline.placement,
                    Item::Skipped => continue,
                };
                if at.mode == Mode::Shell && 2.0 * (at.strength + SHELL_MIN_HALF) * scale < least {
                    at.strength = least / (2.0 * scale) - SHELL_MIN_HALF;
                    changed += 1;
                }
                if let (Item::Group(group), Some(child_scale)) = (item, child_scale) {
                    changed += walk(&mut group.children, child_scale, least);
                }
            }
            changed
        }
        let scale = self.layer_scale();
        walk(&mut self.items, scale, least)
    }

    /// The path and mode of every node of the tree, groups included (hidden and unsupported nodes are left out).
    pub fn node_modes(&self) -> Vec<(Vec<usize>, Mode)> {
        fn walk(items: &[Item], prefix: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, Mode)>) {
            for (index, item) in items.iter().enumerate() {
                prefix.push(index);
                match item {
                    Item::Shape(_) | Item::Spline(_) => out.push((prefix.clone(), item.placement().mode)),
                    Item::Group(group) => {
                        out.push((prefix.clone(), group.placement.mode));
                        walk(&group.children, prefix, out);
                    }
                    Item::Skipped => {}
                }
                prefix.pop();
            }
        }
        let mut out = Vec::new();
        walk(&self.items, &mut Vec::new(), &mut out);
        out
    }

    /// The tree paths of every drawable shape.
    pub fn leaf_paths(&self) -> Vec<Vec<usize>> {
        fn walk(items: &[Item], prefix: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
            for (index, item) in items.iter().enumerate() {
                prefix.push(index);
                match item {
                    Item::Shape(_) | Item::Spline(_) => out.push(prefix.clone()),
                    Item::Group(group) => walk(&group.children, prefix, out),
                    Item::Skipped => {}
                }
                prefix.pop();
            }
        }
        let mut out = Vec::new();
        walk(&self.items, &mut Vec::new(), &mut out);
        out
    }

    /// The box around the layer's added shapes in the file's coordinates (the layer's placement applied).
    pub fn world_bounds(&self) -> Option<(V3, V3)> {
        let (lo, hi) = self.gpu_scene(None).bounds?;
        let mut out: Option<(V3, V3)> = None;
        for corner in 0..8 {
            let local = [0, 1, 2].map(|a| if corner >> a & 1 == 0 { lo[a] * self.scale[a] } else { hi[a] * self.scale[a] });
            let r = &self.rotation;
            let p = [
                self.position[0] + r[0][0] * local[0] + r[0][1] * local[1] + r[0][2] * local[2],
                self.position[1] + r[1][0] * local[0] + r[1][1] * local[1] + r[1][2] * local[2],
                self.position[2] + r[2][0] * local[0] + r[2][1] * local[1] + r[2][2] * local[2],
            ];
            let (min, max) = out.get_or_insert((p, p));
            for a in 0..3 {
                min[a] = min[a].min(p[a]);
                max[a] = max[a].max(p[a]);
            }
        }
        out
    }

    /// The distance in the assembly's own frame, without the layer's placement.
    pub fn assembly_distance(&self, p: V3) -> Option<f64> {
        accumulate(&self.items, p)
    }

    /// An assembly on its own, without any layer's placement.
    pub fn for_assembly(file: &SdfFile, assembly: usize) -> Option<LayerField> {
        let assembly = file.assemblies.get(assembly)?;
        let mut has_unsupported = false;
        let items = compile_nodes(&assembly.shapes, &mut has_unsupported);
        Some(LayerField {
            name: String::new(),
            hidden: false,
            has_unsupported,
            position: [0.0; 3],
            rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            scale: [1.0; 3],
            items,
        })
    }

    fn new(file: &SdfFile, layer: &Layer) -> Option<LayerField> {
        let assembly = file.assemblies.get(layer.assembly)?;
        let mut has_unsupported = false;
        let items = compile_nodes(&assembly.shapes, &mut has_unsupported);
        let scale = [layer.scale[0], layer.scale[1], layer.scale[2]].map(|s| if s == 0.0 { 1.0 } else { s });
        Some(LayerField {
            name: layer.name.clone(),
            hidden: layer.hidden,
            has_unsupported,
            position: layer.position,
            rotation: euler_matrix(layer.rotation),
            scale,
            items,
        })
    }
}

/// The kind of a primitive the quad mesher knows how to cover with a grid of quads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimitiveKind {
    Box,
    Cylinder,
    Sphere,
    /// A polygon or star prism along its Y axis (`Primitive::polygon`); only `primitives_with_polygons` lists it.
    Polygon,
    /// A triangular prism: the triangle in X and Y (apex up), extruded along Z; only `primitives_with_polygons` lists it.
    Prism,
    /// A spline: a sphere swept along Bezier segments (`Primitive::segments`).
    Tube,
}

/// A shape of the assembly as the quad mesher sees it: a box, cylinder or ellipsoid in the assembly's frame.
#[derive(Clone, Debug)]
pub struct Primitive {
    /// The shape's place in the file's tree (see `LayerField::node_distance`).
    pub path: Vec<usize>,
    /// Which copy of the shape's mirrors and repeats this is, numbered as `LayerField::shape_copy` numbers them.
    pub copy: u32,
    pub kind: PrimitiveKind,
    pub mode: Mode,
    pub centre: V3,
    /// `world = frame * local` (the columns are the primitive's own axes).
    pub frame: M3,
    /// Half sizes along the primitive's own axes, group scales applied.
    pub half: V3,
    /// The blend width of the shape's own join, in the assembly's units.
    pub blend: f64,
    /// The depth of an emboss or deboss (the mode's radius), in the assembly's units.
    pub strength: f64,
    /// The Bezier segments of a tube (rows of x, y, z and radius), in the assembly's frame; empty for the other kinds.
    pub segments: Vec<Segment>,
    /// Repeats, mirrors, hollow walls or a taper: the grid of plain faces does not describe this shape.
    pub complicated: bool,
    /// A polygon's `[points, star, rounding, inset]` as `Brush::Polygon` has them; zero for the other kinds.
    pub polygon: [f64; 4],
    /// The width of the rounded or chamfered edges around the flat faces, in the assembly's units (zero for a sphere).
    pub round: f64,
    /// A box's round width on every edge (`round` is the larger of it and the bevel of its vertical edges); zero for the
    /// other kinds.
    pub edge_round: f64,
    /// The group scale the shape sits under: one unit of the shape's own brush is this many assembly units.
    pub scale: f64,
}

/// The least distance between a cap face and the plane that cuts it off, in the shape's own brush units.
pub const CAP_MARGIN: f64 = 0.01;

/// A box's round edges fill an axis when the round width is at least this share of its half extent along it
/// (`fully_rounded_at`; `FULL_ROUND` in composer_view.wgsl is the same).
pub const FULL_ROUND: f64 = 0.9;

/// The most times longer than wide that a stretched shape is taken to be.
const MOST_STRETCH: u32 = 32;

/// How many equal tiles the long axis of a shape `n` times as long as it is wide is cut into: `n`, and one more when `n` is
/// odd so that the middle plane (the cut every shape has) stays one of the cuts. 2 where `n` is 1 or 2: just the middle.
pub fn stretch_tiles(n: u32) -> u32 {
    (n + (n & 1)).max(2)
}

/// The axis of the longest extent and how many times it is longer than the second longest, rounded to the nearest whole
/// number (at least 1). Written so the Composer's shader (`stretch_of` in `composer_view.wgsl`) gives the same answer.
pub fn stretch_of(extents: V3) -> (usize, u32) {
    let mut axis = 0;
    if extents[1] > extents[0] {
        axis = 1;
    }
    if extents[2] > extents[0].max(extents[1]) {
        axis = 2;
    }
    let second = (0..3).filter(|&k| k != axis).map(|k| extents[k]).fold(0.0, f64::max);
    if second < 1e-6 {
        return (axis, 1);
    }
    let ratio = (extents[axis] / second + 0.5 + 1e-3).floor();
    (axis, (ratio as u32).clamp(1, MOST_STRETCH))
}

impl Primitive {
    /// A polygon's surface distance at `q` (its own frame): to the sides, and to the flat ends.
    pub fn polygon_distances(&self, q: V3) -> (f64, f64) {
        let [points, star, rounding, inset] = self.polygon;
        let bevel = (inset - rounding).max(0.0);
        let side = polygon_section(q, self.half[0] - inset, points, star) - bevel - rounding;
        (side, q[1].abs() - self.half[1])
    }

    /// The half extents the stretch rule compares: a polygon is the same size across X and Z, a spline has none.
    pub fn extents(&self) -> V3 {
        match self.kind {
            PrimitiveKind::Polygon => [self.half[0], self.half[1], self.half[0]],
            PrimitiveKind::Tube => [0.0; 3],
            _ => self.half,
        }
    }

    /// The long axis and `n`: the shape is about `n` times as long as it is wide. Its long axis is cut into
    /// `stretch_tiles(n)` equal tiles, each about as long as the shape is wide.
    pub fn stretch(&self) -> (usize, u32) {
        stretch_of(self.extents())
    }

    /// The axis the flat end faces are perpendicular to: Y for a cylinder or polygon, Z for a prism, and for a box its
    /// long axis when it is stretched (`n` of 2 or more).
    pub fn cap_axis(&self) -> Option<usize> {
        match self.kind {
            PrimitiveKind::Cylinder | PrimitiveKind::Polygon => Some(1),
            PrimitiveKind::Prism => Some(2),
            PrimitiveKind::Box => Some(self.stretch()).filter(|&(_, n)| n >= 2).map(|(axis, _)| axis),
            PrimitiveKind::Sphere | PrimitiveKind::Tube => None,
        }
    }

    /// How far inside the cap face (along `axis`) the plane runs that cuts the cap off: half the round width, but at
    /// least `CAP_MARGIN` (in brush units), and never more than half the extent.
    pub fn cap_offset(&self, axis: usize) -> f64 {
        self.cap_offset_at(axis, 0.0)
    }

    /// `cap_offset` of the shape shrunk by `depth`: its round edges are that much narrower.
    pub fn cap_offset_at(&self, axis: usize, depth: f64) -> f64 {
        (0.5 * (self.round - depth).max(0.0)).max(CAP_MARGIN * self.scale).min(0.5 * self.half[axis])
    }

    /// The cap axis if `q` (the shape's own frame) is on a cap: beyond the cap plane along it.
    pub fn is_on_cap(&self, q: V3) -> Option<usize> {
        self.is_on_cap_at(q, 0.0)
    }

    /// `is_on_cap` for a point `depth` inside the shape's own surface, as on the shape shrunk by `depth`: the floor of a
    /// deboss (the host's surface moved in by the mode's depth) has its cap where the host's own cap is.
    pub fn is_on_cap_at(&self, q: V3, depth: f64) -> Option<usize> {
        let axis = self.cap_axis()?;
        (q[axis].abs() > self.half[axis] - depth - self.cap_offset_at(axis, depth)).then_some(axis)
    }

    /// The axes (one bit each, the cap axis left out) a box's round edges fill: its half extent along them is under
    /// `1 / FULL_ROUND` times the round width, so the faces across them have no flat part left. Measured on the box
    /// shrunk by `depth` (see `is_on_cap_at`). Zero for the other kinds.
    pub fn fully_rounded_at(&self, depth: f64) -> u32 {
        if self.kind != PrimitiveKind::Box {
            return 0;
        }
        let round = (self.edge_round - depth).max(0.0);
        (0..3).filter(|&k| Some(k) != self.cap_axis() && round > 0.0 && round >= FULL_ROUND * (self.half[k] - depth)).fold(0, |m, k| m | 1 << k)
    }

    /// The long axis and the tile of it at `q`, when the shape is stretched (`n` of 2 or more): 0 to `stretch_tiles(n) - 1`.
    pub fn stretch_tile(&self, q: V3) -> Option<(usize, u32)> {
        let (axis, n) = self.stretch();
        if n < 2 {
            return None;
        }
        let tiles = stretch_tiles(n);
        let at = ((q[axis] + self.half[axis]) / (2.0 * self.half[axis]) * tiles as f64).floor();
        Some((axis, (at.max(0.0) as u32).min(tiles - 1)))
    }

    /// How far out of its triangle's three sides a prism's point `q` is: the bottom, then the slanted sides (+X, -X).
    pub fn prism_planes(&self, q: V3) -> [f64; 3] {
        let h = self.half;
        let norm = (4.0 * h[1] * h[1] + h[0] * h[0]).sqrt().max(1e-12);
        let (nx, ny) = (2.0 * h[1] / norm, h[0] / norm);
        let up = q[1] + h[1];
        [-up, nx * (q[0] - h[0]) + ny * up, nx * (-q[0] - h[0]) + ny * up]
    }

    /// The side of a prism at `q`: 3 the bottom, 4 and 5 the slanted sides (+X, -X), whichever is furthest out.
    pub fn prism_wall(&self, q: V3) -> u8 {
        let [bottom, right, left] = self.prism_planes(q);
        if bottom >= right && bottom >= left {
            3
        } else if right >= left {
            4
        } else {
            5
        }
    }

    /// The face of a polygon at `q` (its own frame): 1 and 2 are the ends (-Y, +Y: beyond the cap plane), 3 onwards the
    /// sides between neighbouring corners.
    pub fn polygon_face(&self, q: V3) -> u8 {
        self.polygon_face_at(q, 0.0)
    }

    /// `polygon_face` for a point `depth` inside the shape's own surface (see `is_on_cap_at`).
    pub fn polygon_face_at(&self, q: V3, depth: f64) -> u8 {
        if self.is_on_cap_at(q, depth).is_some() {
            return 1 + (q[1] > 0.0) as u8;
        }
        let [points, star, ..] = self.polygon;
        // Corners sit at whole steps from +Z; a star has a second, inner corner halfway between.
        let faces = points.round() * if star < 0.999 { 2.0 } else { 1.0 };
        let k = (q[0].atan2(q[2]).rem_euclid(TAU) / TAU * faces).floor().min(faces - 1.0);
        3 + k.min(250.0) as u8
    }
}

impl LayerField {
    /// The boxes, cylinders and ellipsoids of the assembly, in the assembly's frame. Splines and the other brushes
    /// (prism, polygon) are left out.
    pub fn primitives(&self) -> Vec<Primitive> {
        self.primitives_with_polygons().into_iter().filter(|p| !matches!(p.kind, PrimitiveKind::Polygon | PrimitiveKind::Prism)).collect()
    }

    /// `primitives` and the polygons, for Shape patches: the other quad methods cannot grid a polygon.
    pub fn primitives_with_polygons(&self) -> Vec<Primitive> {
        fn walk(items: &[Item], prefix: &mut Vec<usize>, group: (&M3, V3, f64), out: &mut Vec<Primitive>) {
            let (g_rotation, g_position, g_scale) = group;
            for (index, item) in items.iter().enumerate() {
                prefix.push(index);
                match item {
                    // A lathe has no plain faces to grid.
                    Item::Shape(shape) if matches!(shape.brush, Brush::Lathe { .. }) => {}
                    Item::Shape(shape) => {
                        let mut polygon = [0.0; 4];
                        let mut round = 0.0;
                        let mut edge_round = 0.0;
                        let (kind, half, extra) = match &shape.brush {
                            Brush::Sphere { radii } => (PrimitiveKind::Sphere, *radii, false),
                            Brush::Cube { half, wall, taper, vertical_radius, edge_radius } => {
                                round = vertical_radius.max(*edge_radius);
                                edge_round = *edge_radius;
                                (PrimitiveKind::Box, *half, *wall < 1e2 || *taper != 0.0)
                            }
                            Brush::Cylinder { half, rounding } => {
                                // As the distance function clamps it.
                                round = rounding.min(0.999 * half[0].min(half[2]));
                                (PrimitiveKind::Cylinder, *half, false)
                            }
                            Brush::Polygon { half, rounding, inset, points, star } => {
                                polygon = [*points, *star, rounding * g_scale, inset * g_scale];
                                round = *rounding;
                                // The distance ignores the Z scale: the radius is the same all round.
                                (PrimitiveKind::Polygon, [half[0], half[1], half[0]], false)
                            }
                            Brush::Prism { half, rounding, .. } => {
                                round = *rounding;
                                (PrimitiveKind::Prism, *half, false)
                            }
                            Brush::Lathe { .. } => unreachable!("lathes are skipped above"),
                        };
                        let at_top = g_scale == 1.0 && g_position == [0.0; 3] && *g_rotation == [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
                        // The other quad methods grid plain faces: linear repeats, and mirrors inside groups, they leave alone.
                        let complicated = extra || matches!(shape.repeat, Repeat::Linear { .. }) || (shape.mirror.iter().any(|m| *m) && !at_top);
                        for (parent_centre, parent_frame, copy) in shape.copies() {
                            let scaled = parent_centre.map(|v| v * g_scale);
                            let copy_centre = [0, 1, 2].map(|i| g_position[i] + (0..3).map(|k| g_rotation[i][k] * scaled[k]).sum::<f64>());
                            out.push(Primitive {
                                path: prefix.clone(),
                                copy,
                                kind,
                                mode: shape.placement.mode,
                                centre: copy_centre,
                                frame: multiply(g_rotation, &parent_frame),
                                half: half.map(|v| v * g_scale),
                                blend: shape.placement.blend * g_scale,
                                strength: shape.placement.strength * g_scale,
                                segments: Vec::new(),
                                complicated,
                                polygon,
                                round: round * g_scale,
                                edge_round: edge_round * g_scale,
                                scale: g_scale,
                            });
                        }
                    }
                    Item::Group(group) => {
                        for flip in 0..group.flips.len() {
                            for placement in 0..group.placements.len() {
                                let (scaled, frame) = group.copy_frame(flip, placement);
                                let rotation = multiply(g_rotation, &frame);
                                let position = [0, 1, 2].map(|i| g_position[i] + (0..3).map(|k| g_rotation[i][k] * scaled[k] * g_scale).sum::<f64>());
                                let first = out.len();
                                walk(&group.children, prefix, (&rotation, position, g_scale * group.scale.abs()), out);
                                // Copies of the group number their shapes' copies apart.
                                let number = (flip * group.placements.len() + placement) as u32;
                                out[first..].iter_mut().for_each(|p| p.copy = p.copy.wrapping_add(number << 24));
                            }
                        }
                    }
                    Item::Spline(spline) => {
                        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
                        let top = g_scale == 1.0 && g_position == [0.0; 3] && *g_rotation == identity && !spline.mirror.iter().any(|m| *m);
                        if top {
                            out.push(Primitive {
                                path: prefix.clone(),
                                copy: 0,
                                kind: PrimitiveKind::Tube,
                                mode: spline.placement.mode,
                                centre: [0.0; 3],
                                frame: identity,
                                half: [0.0; 3],
                                blend: spline.placement.blend,
                                strength: spline.placement.strength,
                                segments: spline.segments.clone(),
                                complicated: false,
                                polygon: [0.0; 4],
                                round: 0.0,
                                edge_round: 0.0,
                                scale: 1.0,
                            });
                        }
                    }
                    Item::Skipped => {}
                }
                prefix.pop();
            }
        }
        let mut out = Vec::new();
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        walk(&self.items, &mut Vec::new(), (&identity, [0.0; 3], 1.0), &mut out);
        out
    }
}

/// Every layer of a file as a distance field.
pub fn layer_fields(file: &SdfFile) -> Vec<LayerField> {
    file.layers.iter().filter_map(|layer| LayerField::new(file, layer)).collect()
}


// ---- the GPU interpreter's input -------------------------------------------------------------------------------

/// Vec4s per shape in `GpuScene::shapes`.
pub const GPU_SHAPE_STRIDE: usize = 12;

/// The op type of a bounds test (see `Flattener::cull`); it takes three entries, then the node's ops.
const CULL_OP: f32 = 4.0;

/// The op type of a half-space gate: `[GATE_OP, n, 0, 0]`, a plane `[nx, ny, nz, c]`, then `n` ops. Where `n . p + c` is
/// below 0 the ops are skipped and a far distance stands in. It holds a group's mirror image to its own side of the plane.
const GATE_OP: f32 = 8.0;

/// The record kind of a spline segment (`brush_distance` kinds are 0 to 4).
const SPLINE_GPU_KIND: f32 = 5.0;

/// The record kind of a lathe (`composer_sdf_lib.wgsl`'s `lathe`): its points fill the slot after its own.
const LATHE_GPU_KIND: f32 = 6.0;

impl GpuScene {
    /// The most values the interpreter's stack holds at once (`composer_sdf_lib.wgsl`'s `STACK_DEPTH` registers, then an array
    /// of 32).
    pub fn stack_depth(&self) -> usize {
        let (mut top, mut deepest) = (0usize, 0usize);
        let mut i = 0;
        while i < self.ops.len() {
            match self.ops[i][0] as u32 {
                // A bounds test: two entries holding its box follow.
                4 => i += 2,
                8 => i += 1,
                0 => {
                    top += 1;
                    deepest = deepest.max(top);
                }
                1 | 2 => top = top.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
        deepest
    }
}

/// A shape tree flattened for the GPU: one record per shape and a postfix list of operations. The interpreter in
/// `composer_view.wgsl` reads exactly this layout.
#[derive(Clone, Debug, Default)]
pub struct GpuScene {
    pub shapes: Vec<[f32; 4]>,
    /// `[type, a, b, c]`: type 0 pushes shape `a`, 1 blends (mode a, width b, radius c), 2 blends with a chamfer,
    /// 3 multiplies the top by `a`.
    pub ops: Vec<[f32; 4]>,
    /// The box around the added shapes (spheres around each shape), when there are any.
    pub bounds: Option<(V3, V3)>,
    pub shape_count: usize,
}

/// Group frames from the world down: `p_local = rows · p + offset`.
#[derive(Clone, Copy)]
struct Down {
    m: M3,
    c: V3,
}

/// Group frames from the inside out: `p_world = t + r · (s · p_local)`.
#[derive(Clone, Copy)]
struct Up {
    t: V3,
    r: M3,
    s: f64,
}

fn apply_up(up: &Up, p: V3) -> V3 {
    let q = [p[0] * up.s, p[1] * up.s, p[2] * up.s];
    let r = [
        up.r[0][0] * q[0] + up.r[0][1] * q[1] + up.r[0][2] * q[2],
        up.r[1][0] * q[0] + up.r[1][1] * q[1] + up.r[1][2] * q[2],
        up.r[2][0] * q[0] + up.r[2][1] * q[1] + up.r[2][2] * q[2],
    ];
    [up.t[0] + r[0], up.t[1] + r[1], up.t[2] + r[2]]
}

fn transpose(m: &M3) -> M3 {
    [[m[0][0], m[1][0], m[2][0]], [m[0][1], m[1][1], m[2][1]], [m[0][2], m[1][2], m[2][2]]]
}

fn row_vec4(row: V3, offset: f64) -> [f32; 4] {
    [row[0] as f32, row[1] as f32, row[2] as f32, offset as f32]
}

struct Flattener<'a> {
    scene: GpuScene,
    /// The marked tree paths (a spline is also marked through one of its points). With more than one, the first is the
    /// active one: its shapes get mark 2 (drawn green), the others 1.
    selected: &'a [Vec<usize>],
    added: Vec<(V3, f64)>,
    everything: Vec<(V3, f64)>,
    /// A box (low, high) around each shape, mirror image and spline segment, tighter than the spheres; for the bounds tests.
    boxes: Vec<(V3, V3)>,
    /// Emit a bounds test (`[4, ops to skip, blend + strength, 0]`, box low with the field's fit in its fourth value, box high) before every node that is united to what
    /// came before, so the interpreter can skip a node that is far from its box (see `composer_sdf_lib.wgsl::map`).
    cull: bool,
    /// The largest blend, mirror blend or strength under the node being emitted: how far its surface can reach past its spheres.
    slack: f64,
    /// The smallest share of the true distance that a shape's field under the node gives (an ellipsoid's field is
    /// `(length - 1) * shortest radius`, at least `shortest / longest` of the distance), 1 for the others.
    fit: f64,
}

impl Flattener<'_> {
    /// A bounds test in front of the ops from `before` (one node, whose value it can replace by the distance to its box),
    /// when the node is united with what came before.
    /// `scale` is the world size of one unit of the list the node is in (the stack holds distances in those units, the
    /// boxes are in world units): a group's scale op only brings its values to the parent's units at its end.
    fn cull_node(&mut self, before: usize, spheres_from: usize, slack: f64, fit: f64, mode: Mode, reach: f64, scale: f64) {
        // An intersection or shell is large away from its shape and so decides the result there: it is never skipped.
        if matches!(mode, Mode::Intersect | Mode::Shell) {
            return;
        }
        let boxes = &self.boxes[spheres_from..];
        if boxes.is_empty() {
            return;
        }
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for (l, h) in boxes {
            for a in 0..3 {
                lo[a] = lo[a].min(l[a]);
                hi[a] = hi[a].max(h[a]);
            }
        }
        let scale = scale.abs().max(1e-9);
        let grow = 1.5 * slack * scale;
        let count = (self.scene.ops.len() - before) as f32;
        let v = |b: V3, sign: f64| [(b[0] + sign * grow) as f32, (b[1] + sign * grow) as f32, (b[2] + sign * grow) as f32, 0.0];
        let mut low = v(lo, -1.0);
        low[3] = (fit / scale) as f32;
        self.scene.ops.splice(before..before, [[CULL_OP, count, reach as f32, 0.0], low, v(hi, 1.0)]);
    }

    /// How `path` is marked: 2 for the active one of several, 1 for the others, 0 when not selected. `through_points`:
    /// a spline is marked through its control points too.
    fn mark_of(&self, path: &[usize], through_points: bool) -> f32 {
        let hit = |s: &Vec<usize>| s == path || (through_points && s.starts_with(path));
        match self.selected.iter().position(hit) {
            Some(0) if self.selected.len() > 1 => 2.0,
            Some(_) => 1.0,
            None => 0.0,
        }
    }

    fn emit(&mut self, items: &[Item], down: Down, up: Up, path: &mut Vec<usize>, inside_selected: f32) -> bool {
        let mut emitted_any = false;
        for (index, item) in items.iter().enumerate() {
            path.push(index);
            let spheres_from = self.boxes.len();
            let outer_slack = std::mem::take(&mut self.slack);
            let outer_fit = std::mem::replace(&mut self.fit, 1.0);
            let selected_here = inside_selected.max(self.mark_of(path, false));
            let before = self.scene.ops.len();
            let placement = match item {
                Item::Skipped => None,
                Item::Shape(shape) => {
                    self.emit_shape(shape, down, up, selected_here);
                    Some(&shape.placement)
                }
                Item::Spline(spline) => {
                    // Selecting one of its control points marks the spline too.
                    let marked = inside_selected.max(self.mark_of(path, true));
                    self.emit_spline(spline, down, up, marked);
                    Some(&spline.placement)
                }
                Item::Group(group) => {
                    let mut any = false;
                    // One pass over the children for each copy (mirror image and repeat), united with the earlier ones.
                    for flip in 0..group.flips.len() {
                        for placement in 0..group.placements.len() {
                            let (position, frame) = group.copy_frame(flip, placement);
                            let inverse = transpose(&frame);
                            let mut m = [[0.0; 3]; 3];
                            for (i, row) in m.iter_mut().enumerate() {
                                for (j, cell) in row.iter_mut().enumerate() {
                                    *cell = inverse[i][j] / group.scale;
                                }
                            }
                            // The child's point is `M_g · (parent point − copy position)`, and the parent's point is itself
                            // `down.m · world + down.c`.
                            let mut combined = [[0.0; 3]; 3];
                            for i in 0..3 {
                                for j in 0..3 {
                                    combined[i][j] = (0..3).map(|k| m[i][k] * down.m[k][j]).sum();
                                }
                            }
                            let offset_in_parent = [down.c[0] - position[0], down.c[1] - position[1], down.c[2] - position[2]];
                            let c = [
                                m[0][0] * offset_in_parent[0] + m[0][1] * offset_in_parent[1] + m[0][2] * offset_in_parent[2],
                                m[1][0] * offset_in_parent[0] + m[1][1] * offset_in_parent[1] + m[1][2] * offset_in_parent[2],
                                m[2][0] * offset_in_parent[0] + m[2][1] * offset_in_parent[1] + m[2][2] * offset_in_parent[2],
                            ];
                            let inner_down = Down { m: combined, c };
                            let inner_up = Up { t: apply_up(&up, position), r: multiply(&up.r, &frame), s: up.s * group.scale };
                            let copy_before = self.scene.ops.len();
                            let copy_spheres = self.boxes.len();
                            let outer = std::mem::take(&mut self.slack);
                            let outer_fit = std::mem::replace(&mut self.fit, 1.0);
                            let emitted = self.emit(&group.children, inner_down, inner_up, path, selected_here);
                            let (copy_slack, copy_fit) = (self.slack, self.fit);
                            (self.slack, self.fit) = (outer.max(copy_slack), outer_fit.min(copy_fit));
                            if emitted {
                                if any && self.cull {
                                    self.cull_node(copy_before, copy_spheres, copy_slack, copy_fit, Mode::Add, 0.0, inner_up.s);
                                }
                                // The plane in the parent's frame is `parent = down.m · world + down.c`; keep the side the image is on.
                                for axis in (0..3).filter(|a| group.mirrored[*a]) {
                                    let f = group.flips[flip][axis];
                                    let count = (self.scene.ops.len() - copy_before) as f32;
                                    let plane = [(f * down.m[axis][0]) as f32, (f * down.m[axis][1]) as f32, (f * down.m[axis][2]) as f32, (f * down.c[axis]) as f32];
                                    self.scene.ops.splice(copy_before..copy_before, [[GATE_OP, count, 0.0, 0.0], plane]);
                                }
                                if any {
                                    self.scene.ops.push([1.0, Mode::Add.code(), 0.0, 0.0]);
                                }
                                any = true;
                            }
                        }
                    }
                    if any && (group.scale.abs() - 1.0).abs() > 1e-9 {
                        self.scene.ops.push([3.0, group.scale.abs() as f32, 0.0, 0.0]);
                    }
                    // What the children's blends reach is in the group's units; from here on it is in the parent's.
                    self.slack *= group.scale.abs();
                    any.then_some(&group.placement)
                }
            };
            let (inner, inner_fit) = (self.slack, self.fit);
            self.slack = outer_slack.max(inner);
            self.fit = outer_fit.min(inner_fit);
            if let Some(placement) = placement
                && self.scene.ops.len() > before
            {
                self.slack = self.slack.max(placement.blend).max(placement.strength);
                if emitted_any {
                    if self.cull {
                        self.cull_node(before, spheres_from, inner, inner_fit, placement.mode, placement.blend + placement.strength, up.s);
                    }
                    self.scene.ops.push([if placement.chamfer { 2.0 } else { 1.0 }, placement.mode.code(), placement.blend as f32, placement.strength as f32]);
                }
                emitted_any = true;
            }
            path.pop();
        }
        emitted_any
    }

    /// One record per Bezier segment (kind 5: the bound sphere in record 3, the control rows in records 7 to 10), the
    /// segments joined by plain unions.
    fn emit_spline(&mut self, spline: &Spline, down: Down, up: Up, selected: f32) {
        let mirror_bits = (spline.mirror[0] as u32) | ((spline.mirror[1] as u32) << 1) | ((spline.mirror[2] as u32) << 2);
        let first = self.scene.shape_count as f32;
        self.slack = self.slack.max(spline.mirror_blend);
        for (k, segment) in spline.segments.iter().enumerate() {
            let index = self.scene.shape_count;
            self.scene.shape_count += 1;
            let (centre, reach) = segment_bound(segment);
            let row = |r: [f64; 4]| r.map(|v| v as f32);
            let records = [
                row_vec4(down.m[0], down.c[0]),
                row_vec4(down.m[1], down.c[1]),
                row_vec4(down.m[2], down.c[2]),
                [centre[0] as f32, centre[1] as f32, centre[2] as f32, reach as f32],
                // The spline's first record, so its segments can be told to be one shape.
                [first, 0.0, 0.0, 0.0],
                [0.0; 4],
                [SPLINE_GPU_KIND, mirror_bits as f32, spline.mirror_blend as f32, 0.0],
                row(segment[0]),
                row(segment[1]),
                row(segment[2]),
                row(segment[3]),
                [selected, spline.color[0], spline.color[1], spline.color[2]],
            ];
            self.scene.shapes.extend(records);
            self.scene.ops.push([0.0, index as f32, 0.0, 0.0]);
            if k > 0 {
                self.scene.ops.push([1.0, Mode::Add.code(), 0.0, 0.0]);
            }
            let reach = reach * up.s.abs() * 1.05;
            let mut locals = vec![centre];
            for axis in 0..3 {
                if spline.mirror[axis] {
                    let flipped: Vec<V3> = locals
                        .iter()
                        .map(|l| {
                            let mut m = *l;
                            m[axis] = -m[axis];
                            m
                        })
                        .collect();
                    locals.extend(flipped);
                }
            }
            for local in locals {
                let at = apply_up(&up, local);
                self.boxes.push((at.map(|v| v - reach), at.map(|v| v + reach)));
                self.everything.push((at, reach));
                if spline.placement.mode == Mode::Add {
                    self.added.push((at, reach));
                }
            }
        }
    }

    fn emit_shape(&mut self, shape: &Shape, down: Down, up: Up, selected: f32) {
        let index = self.scene.shape_count;
        self.scene.shape_count += 1;
        self.slack = self.slack.max(shape.mirror_blend);
        if let Brush::Sphere { radii } = &shape.brush {
            self.fit = self.fit.min(radii[0].min(radii[1]).min(radii[2]) / radii[0].max(radii[1]).max(radii[2]).max(1e-9));
        }
        let (kind, half, b) = shape.brush.gpu();
        let (repeat, a_rep, b_rep) = shape.repeat.gpu();
        let rt = transpose(&shape.rotation);
        let offset = [
            -(rt[0][0] * shape.position[0] + rt[0][1] * shape.position[1] + rt[0][2] * shape.position[2]),
            -(rt[1][0] * shape.position[0] + rt[1][1] * shape.position[1] + rt[1][2] * shape.position[2]),
            -(rt[2][0] * shape.position[0] + rt[2][1] * shape.position[1] + rt[2][2] * shape.position[2]),
        ];
        let mirror_bits = (shape.mirror[0] as u32) | ((shape.mirror[1] as u32) << 1) | ((shape.mirror[2] as u32) << 2);
        let records = [
            row_vec4(down.m[0], down.c[0]),
            row_vec4(down.m[1], down.c[1]),
            row_vec4(down.m[2], down.c[2]),
            row_vec4(rt[0], offset[0]),
            row_vec4(rt[1], offset[1]),
            row_vec4(rt[2], offset[2]),
            [kind, mirror_bits as f32, shape.mirror_blend as f32, repeat],
            [half[0] as f32, half[1] as f32, half[2] as f32, 0.0],
            b,
            [a_rep[0], a_rep[1], a_rep[2], 0.0],
            [b_rep[0], b_rep[1], b_rep[2], 0.0],
            [selected, shape.color[0], shape.color[1], shape.color[2]],
        ];
        self.scene.shapes.extend(records);
        // A lathe's points: slots of their own (no op pushes them), so every shape still starts at a multiple of the stride.
        let data = shape.brush.gpu_data();
        self.scene.shape_count += data.len() / GPU_SHAPE_STRIDE;
        self.scene.shapes.extend(data);
        self.scene.ops.push([0.0, index as f32, 0.0, 0.0]);

        // Bounds: a sphere around the shape (and its mirror image, and its copies).
        let reach = (shape.brush.extent() + shape.repeat.spread()) * up.s.abs() * 1.05;
        // Mirroring happens in the group's own frame.
        let mut locals = vec![shape.position];
        for axis in 0..3 {
            if shape.mirror[axis] {
                let flipped: Vec<V3> = locals
                    .iter()
                    .map(|l| {
                        let mut m = *l;
                        m[axis] = -m[axis];
                        m
                    })
                    .collect();
                locals.extend(flipped);
            }
        }
        // The box around the shape and each mirror image: its half sizes (and the repeats' spread) turned by the frames.
        let mut half = shape.brush.half_extents();
        match &shape.repeat {
            Repeat::None => {}
            Repeat::Linear { steps, counts } => (0..3).for_each(|k| half[k] += 0.5 * ((counts[k] - 1.0) * steps[k]).abs()),
            Repeat::Radial { .. } => half = [shape.brush.extent() + shape.repeat.spread(); 3],
        }
        for flips in 0..8usize {
            if (0..3).any(|a| flips >> a & 1 == 1 && !shape.mirror[a]) {
                continue;
            }
            let sign = |a: usize| if flips >> a & 1 == 1 { -1.0 } else { 1.0 };
            let at = apply_up(&up, [0, 1, 2].map(|a| sign(a) * shape.position[a]));
            // The mirror acts on the group's axes, before the shape's own rotation: `up.r · F · R` (rows are world axes).
            let m = multiply(&up.r, &multiply(&[[sign(0), 0.0, 0.0], [0.0, sign(1), 0.0], [0.0, 0.0, sign(2)]], &shape.rotation));
            let reach_a = |a: usize| 1.05 * up.s.abs() * (0..3).map(|k| m[a][k].abs() * half[k]).sum::<f64>();
            self.boxes.push(([0, 1, 2].map(|a| at[a] - reach_a(a)), [0, 1, 2].map(|a| at[a] + reach_a(a))));
        }
        for local in locals {
            let center = apply_up(&up, local);
            self.everything.push((center, reach));
            if shape.placement.mode == Mode::Add {
                self.added.push((center, reach));
            }
        }
    }
}

fn down_apply(down: &Down, p: V3) -> V3 {
    [
        down.m[0][0] * p[0] + down.m[0][1] * p[1] + down.m[0][2] * p[2] + down.c[0],
        down.m[1][0] * p[0] + down.m[1][1] * p[1] + down.m[1][2] * p[2] + down.c[1],
        down.m[2][0] * p[0] + down.m[2][1] * p[1] + down.m[2][2] * p[2] + down.c[2],
    ]
}

/// Every visible layer of a file as one scene, each with its placement and the layers combined by union. The shapes
/// under `selected` (a layer index and a tree path) are marked.
pub fn file_scene(fields: &[LayerField], selected: Option<(usize, &[usize])>) -> GpuScene {
    match selected {
        Some((layer, path)) => file_scene_marked(fields, layer, &[path.to_vec()]),
        None => file_scene_marked(fields, usize::MAX, &[]),
    }
}

/// `file_scene` with every node at `paths` (tree paths in layer `layer`) marked.
pub fn file_scene_marked(fields: &[LayerField], layer: usize, paths: &[Vec<usize>]) -> GpuScene {
    flatten_file(fields, layer, paths, false)
}

/// `file_scene_marked` with a bounds test in front of every node united to what came before, for the viewport's ray marcher:
/// where a node is far from its box the interpreter uses the distance to the box and skips the node's ops. The surface and
/// the distances near it are the same; far from every node they are smaller.
pub fn file_scene_marked_culled(fields: &[LayerField], layer: usize, paths: &[Vec<usize>]) -> GpuScene {
    flatten_file(fields, layer, paths, true)
}

fn flatten_file(fields: &[LayerField], layer: usize, paths: &[Vec<usize>], cull: bool) -> GpuScene {
    let mut flattener = Flattener { scene: GpuScene::default(), selected: &[], added: Vec::new(), everything: Vec::new(), boxes: Vec::new(), cull, slack: 0.0, fit: 1.0 };
    let mut any = false;
    for (index, field) in fields.iter().enumerate() {
        if field.hidden {
            continue;
        }
        flattener.selected = if index == layer { paths } else { &[] };
        // Entering the layer: `p_local = (Rᵀ (p − position)) ⊘ scale`, and back out: `p = position + R · (scale ⊙ p_local)`.
        let rt = transpose(&field.rotation);
        let mut m = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] = rt[i][j] / field.scale[i];
            }
        }
        let c = [
            -(m[0][0] * field.position[0] + m[0][1] * field.position[1] + m[0][2] * field.position[2]),
            -(m[1][0] * field.position[0] + m[1][1] * field.position[1] + m[1][2] * field.position[2]),
            -(m[2][0] * field.position[0] + m[2][1] * field.position[1] + m[2][2] * field.position[2]),
        ];
        let down = Down { m, c };
        let up = Up { t: field.position, r: field.rotation, s: field.scale[0] };
        let before = flattener.scene.ops.len();
        let spheres_from = flattener.boxes.len();
        flattener.slack = 0.0;
        flattener.fit = 1.0;
        let emitted = flattener.emit(&field.items, down, up, &mut Vec::new(), 0.0);
        if emitted && flattener.scene.ops.len() > before {
            if (field.scale[0].abs() - 1.0).abs() > 1e-9 {
                flattener.scene.ops.push([3.0, field.scale[0].abs() as f32, 0.0, 0.0]);
            }
            if any {
                if cull {
                    let (slack, fit) = (flattener.slack, flattener.fit);
                    flattener.cull_node(before, spheres_from, slack * field.scale[0].abs(), fit, Mode::Add, 0.0, 1.0);
                }
                flattener.scene.ops.push([1.0, Mode::Add.code(), 0.0, 0.0]);
            }
            any = true;
        }
    }
    flattener.finish()
}

impl Flattener<'_> {
    fn finish(mut self) -> GpuScene {
        let spheres = if self.added.is_empty() { &self.everything } else { &self.added };
        let mut bounds: Option<(V3, V3)> = None;
        for (center, radius) in spheres {
            let (lo, hi) = bounds.get_or_insert(([f64::MAX; 3], [f64::MIN; 3]));
            for axis in 0..3 {
                lo[axis] = lo[axis].min(center[axis] - radius);
                hi[axis] = hi[axis].max(center[axis] + radius);
            }
        }
        self.scene.bounds = bounds;
        self.scene
    }
}

impl LayerField {
    /// The distance of one node alone at `p` in the file's coordinates (this layer's placement applied).
    pub fn node_distance_in_file(&self, path: &[usize], p: V3) -> Option<f64> {
        let local = into_frame(&self.rotation, sub(p, self.position));
        let local = [local[0] / self.scale[0], local[1] / self.scale[1], local[2] / self.scale[2]];
        self.node_distance(path, local).map(|d| d * self.scale[0].abs())
    }

    /// The tree flattened for the GPU, with the shapes under `selected` marked. The layer's own placement is not
    /// applied: the scene is in the assembly's frame.
    pub fn gpu_scene(&self, selected: Option<&[usize]>) -> GpuScene {
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let marked: Vec<Vec<usize>> = selected.map(|p| p.to_vec()).into_iter().collect();
        let mut flattener = Flattener { scene: GpuScene::default(), selected: &marked, added: Vec::new(), everything: Vec::new(), boxes: Vec::new(), cull: false, slack: 0.0, fit: 1.0 };
        flattener.emit(&self.items, Down { m: identity, c: [0.0; 3] }, Up { t: [0.0; 3], r: identity, s: 1.0 }, &mut Vec::new(), 0.0);
        let spheres = if flattener.added.is_empty() { &flattener.everything } else { &flattener.added };
        let mut bounds: Option<(V3, V3)> = None;
        for (center, radius) in spheres {
            let (lo, hi) = bounds.get_or_insert(([f64::MAX; 3], [f64::MIN; 3]));
            for axis in 0..3 {
                lo[axis] = lo[axis].min(center[axis] - radius);
                hi[axis] = hi[axis].max(center[axis] + radius);
            }
        }
        flattener.scene.bounds = bounds;
        flattener.scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};

    fn node(brush: &str, extra: &str) -> String {
        format!(
            r#"{{"name":"","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0,0,0],"scale":[2,2,2],"color":[1,1,1],
            "mode":"add","chamfer":false,"blend":0.0,"blend_strength":0.0,"mirror_x":false,"mirror_y":false,"mirror_z":false,
            "mirror_blend":0,"brush":"{brush}","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,
            "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,
            "repeat_axis":"x"{extra}}}"#
        )
    }

    /// The box touches the shape on every side: nothing is outside it, and something is just inside each face.
    #[test]
    fn a_size_box_is_tight() {
        let read = |json: String| serde_json::from_str::<serde_json::Value>(&json).unwrap();
        let sized = |brush: &str, points: usize| {
            let mut n = read(node(brush, ""));
            (n["scale"], n["points"]) = (serde_json::json!([1.0, 1.6, 0.7]), points.into());
            n
        };
        let mut cases: Vec<serde_json::Value> = vec![sized("sphere", 6), sized("cube", 6), sized("cylinder", 6), sized("prism", 6), sized("polygon", 5), sized("polygon", 6), sized("lathe", 6)];
        // A group of all kinds of copies, one of them turned.
        let mut turned = sized("sphere", 6);
        (turned["position"], turned["rotation"], turned["mirror_x"]) = (serde_json::json!([1.5, 0.3, 0.0]), serde_json::json!([0.4, 0.2, 0.7]), true.into());
        let mut row = sized("cylinder", 6);
        (row["linear_repeats"], row["position"]) = (serde_json::json!([1, 3, 2]), serde_json::json!([0.0, 1.0, 0.0]));
        let mut ring = sized("cube", 6);
        (ring["repeat_mode"], ring["radial_repeats"], ring["repeat_axis"]) = ("radial".into(), 5.into(), "y".into());
        let mut cut = sized("cube", 6);
        (cut["mode"], cut["position"]) = ("sub".into(), serde_json::json!([9.0, 0.0, 0.0]));
        let inner = serde_json::json!({"name": "", "hidden": false, "type": "group", "position": [0.0, -1.0, 0.5], "rotation": [0.0, 0.3, 0.0], "scale": [0.5, 0.5, 0.5], "color": [1, 1, 1], "mode": "add",
            "chamfer": false, "blend": 0, "blend_strength": 0, "repeat_mode": "linear", "linear_repeats": [2, 1, 1], "steps": [3, 1, 1], "children": [turned.clone(), ring]});
        cases.push(serde_json::json!({"name": "", "hidden": false, "type": "group", "position": [0, 0, 0], "rotation": [0, 0, 0], "scale": [1, 1, 1], "color": [1, 1, 1], "mode": "add",
            "chamfer": false, "blend": 0, "blend_strength": 0, "children": [turned, row, cut, inner]}));
        // A pointed arch: half a disc mirrored, its foot cut off, its top trimmed by an intersection.
        let shape = |brush: &str, mode: &str, position: V3, scale: V3| {
            let mut n = read(node(brush, ""));
            (n["mode"], n["position"], n["scale"]) = (mode.into(), serde_json::json!(position), serde_json::json!(scale));
            n
        };
        let mut arc = shape("cylinder", "add", [-0.95, 0.0, 0.0], [2.93, 0.24, 2.93]);
        arc["mirror_x"] = true.into();
        let mut arch = cases.last().unwrap().clone();
        arch["children"] = serde_json::json!([arc, shape("cube", "sub", [0.0, 0.0, 1.0], [3.0, 1.0, 1.4]), shape("cube", "intersect", [0.0, 0.0, 0.0], [5.0, 5.0, 2.0])]);
        cases.push(arch);
        for case in cases {
            let what = format!("{} {} {}", case["type"], case["brush"], case["points"]);
            let file = SdfFile::from_json(&format!(r#"{{"version":[0,6,1],"environment":{{"use_lightmap":false,"lightmap":"","lightmap_rotation":0,"luminance":1,"color":[0,0,0]}},"assemblies":[{{"resolution":5,"shapes":[{case}]}}],"layers":[{{"name":"","hidden":false,"assembly":0,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#)).unwrap();
            let (lo, hi) = size_box(&file.assemblies[0].shapes[0]).unwrap();
            let field = LayerField::for_assembly(&file, 0).unwrap();
            for axis in 0..3 {
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let size = hi[axis] - lo[axis];
                for (side, out) in [(lo[axis], -1.0), (hi[axis], 1.0)] {
                    // The least distance over the plane `off` outside the face.
                    let least = |off: f64| {
                        let mut least = f64::MAX;
                        for i in 0..=120 {
                            for j in 0..=120 {
                                let mut p = [0.0; 3];
                                p[axis] = side + out * off;
                                p[u] = lo[u] + (hi[u] - lo[u]) * i as f64 / 120.0;
                                p[v] = lo[v] + (hi[v] - lo[v]) * j as f64 / 120.0;
                                least = least.min(field.assembly_distance(p).unwrap());
                            }
                        }
                        least
                    };
                    assert!(least(if case["type"] == "group" { 0.02 * (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) } else { 0.002 * size }) > 0.0, "{what}: something is outside, axis {axis} side {out}");
                    assert!(least(-0.03 * size) < 0.0, "{what}: room inside, axis {axis} side {out}: {}", least(-0.03 * size));
                }
            }
        }
    }

    /// A seam has the outline of the body minus the shape united with the body inside the shape, nothing else: no wall inside
    /// where the shape's surface runs through the body, the body to the bit away from it, and nothing at all at blend 0.
    #[test]
    fn a_seam_cuts_the_grooves_of_subtract_and_intersect_and_leaves_the_inside_whole() {
        for chamfer in [false, true] {
            let k = 0.2;
            let depth = if chamfer { 0.5 * k } else { k };
            for i in -100..=100 {
                for j in -100..=100 {
                    let (a, b) = (i as f64 * 0.00503, j as f64 * 0.00497);
                    let seam = combine(Mode::Seam, a, b, k, 0.0, chamfer);
                    let both = combine(Mode::Sub, a, b, k, 0.0, chamfer).min(combine(Mode::Intersect, a, b, k, 0.0, chamfer));
                    if a.abs() > 1e-9 && both.abs() > 1e-9 {
                        assert_eq!(seam > 0.0, both > 0.0, "chamfer {chamfer}, a {a}, b {b}: {seam} and {both}");
                    }
                    if a.abs() >= k + b.min(0.0).abs() {
                        assert_eq!(seam, b, "chamfer {chamfer}, a {a}");
                    }
                    assert_eq!(combine(Mode::Seam, a, b, 0.0, 0.0, chamfer), b);
                }
            }
            assert!(combine(Mode::Seam, 0.0, -depth - 0.01, k, 0.0, chamfer) < -0.004, "solid under the groove");
            assert!(combine(Mode::Seam, 0.0, -depth + 0.01, k, 0.0, chamfer) > 0.0, "open down to its depth");
        }
    }

    #[test]
    fn the_active_one_of_several_marked_shapes_is_marked_2() {
        let f = field(&[node("sphere", ""), node("cube", ""), node("cylinder", "")]);
        let mark = |scene: &GpuScene, shape: usize| scene.shapes[shape * GPU_SHAPE_STRIDE + 11][0];
        let several = file_scene_marked(std::slice::from_ref(&f), 0, &[vec![1], vec![0]]);
        assert_eq!([mark(&several, 0), mark(&several, 1), mark(&several, 2)], [1.0, 2.0, 0.0], "the first path is the active one");
        let one = file_scene_marked(std::slice::from_ref(&f), 0, &[vec![1]]);
        assert_eq!(mark(&one, 1), 1.0, "one alone is plainly selected");
    }

    fn field(shapes: &[String]) -> LayerField {
        let json = format!(
            r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{}]}}],
            "layers":[{{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#,
            shapes.join(",")
        );
        layer_fields(&SdfFile::from_json(&json).unwrap()).remove(0)
    }

    /// Each copy the primitives list for a mirror or repeat has the frame `shape_copy` measures in: at any point, the copy
    /// `shape_copy` names, seen from that primitive's centre and frame, is at `shape_copy`'s coordinates.
    #[test]
    fn every_copy_has_the_frame_its_points_are_measured_in() {
        let turned = r#""rotation":[0.3,0.7,-0.2]"#;
        let linear = node("cube", "").replace(r#""rotation":[0,0,0]"#, turned).replace(r#""linear_repeats":[1,1,1]"#, r#""linear_repeats":[3,2,2]"#)
            .replace(r#""position":[0,0,0]"#, r#""position":[0.5,1,-0.4]"#).replace(r#""mirror_y":false"#, r#""mirror_y":true"#);
        let radial = node("cylinder", "").replace(r#""rotation":[0,0,0]"#, turned).replace(r#""repeat_mode":"linear""#, r#""repeat_mode":"radial""#)
            .replace(r#""radial_repeats":1"#, r#""radial_repeats":5"#).replace(r#""repeat_axis":"x""#, r#""repeat_axis":"z""#)
            .replace(r#""mirror_x":false"#, r#""mirror_x":true"#).replace(r#""position":[0,0,0]"#, r#""position":[2,0.5,0]"#);
        let group = format!(
            r#"{{"name":"","hidden":false,"type":"group","position":[1,-2,3],"rotation":[0.4,-0.5,0.9],"scale":[0.7,0.7,0.7],"color":[1,1,1],
            "mode":"add","chamfer":false,"blend":0.0,"blend_strength":0.0,"children":[{linear},{radial}]}}"#
        );
        let field = field(&[linear.clone(), radial.clone(), group]);
        let primitives = field.primitives_with_polygons();
        let mut state = 0x9E3779B97F4A7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut seen = std::collections::BTreeSet::new();
        for path in [vec![0], vec![1], vec![2, 0], vec![2, 1]] {
            for _ in 0..3000 {
                let p = [0, 1, 2].map(|_| 12.0 * next() - 6.0);
                let (q, copy) = field.shape_copy(&path, p).unwrap();
                let s = primitives.iter().find(|s| s.path == path && s.copy == copy).unwrap_or_else(|| panic!("{path:?}: no copy {copy}"));
                let from_frame = into_frame(&s.frame, sub(p, s.centre));
                let error = (0..3).map(|k| (from_frame[k] - q[k] * s.scale).abs()).fold(0.0, f64::max);
                assert!(error < 1e-9, "{path:?} copy {copy} at {p:?}: frame gives {from_frame:?}, shape_copy {q:?}");
                seen.insert((path.clone(), copy));
            }
        }
        // 12 linear copies and 5 radial ones, each mirrored, at the top and in the group.
        assert_eq!(seen.len(), 2 * (24 + 10), "{seen:?}");
    }

    #[test]
    fn a_sphere_is_an_ellipsoid_of_half_its_scale() {
        let sphere = field(&[node("sphere", "")]);
        assert!((sphere.distance([2.0, 0.0, 0.0]).unwrap() - 1.0).abs() < 1e-12);
        assert!(sphere.distance([0.0, 0.0, 0.0]).unwrap() < 0.0);
        assert!(sphere.distance([1.0, 0.0, 0.0]).unwrap().abs() < 1e-12);
    }

    #[test]
    fn a_sharp_cube_reaches_half_its_scale() {
        let cube = field(&[node("cube", "")]);
        assert!(cube.distance([1.0, 0.0, 0.0]).unwrap().abs() < 1e-9);
        assert!(cube.distance([0.0, 1.0, 0.0]).unwrap().abs() < 1e-9);
        assert!((cube.distance([3.0, 0.0, 0.0]).unwrap() - 2.0).abs() < 1e-9);
        assert!(cube.distance([0.5, 0.5, 0.5]).unwrap() < 0.0);
    }

    #[test]
    fn a_fully_rounded_cylinder_stays_round() {
        let round = field(&[node("cylinder", "").replace(r#""round":0"#, r#""round":1"#)]);
        // The side and the caps stay where they were, and a box corner is outside.
        assert!(round.distance([1.0, 0.0, 0.0]).unwrap().abs() < 1e-6);
        assert!(round.distance([0.0, 1.0, 0.0]).unwrap().abs() < 1e-6);
        let corner = round.distance([0.9, 0.0, 0.9]).unwrap();
        assert!(corner.is_finite() && corner > 0.0, "corner distance {corner}");
    }

    #[test]
    fn subtracting_a_sphere_hollows_a_cube() {
        let cut = node("sphere", "").replace(r#""mode":"add""#, r#""mode":"sub""#).replace(r#""scale":[2,2,2]"#, r#""scale":[1,1,1]"#);
        let carved = field(&[node("cube", ""), cut]);
        assert!(carved.distance([0.0, 0.0, 0.0]).unwrap() > 0.0);
        assert!(carved.distance([0.9, 0.0, 0.0]).unwrap() < 0.0);
    }

    #[test]
    fn a_mirrored_shape_appears_on_both_sides() {
        let moved = node("sphere", "").replace(r#""position":[0,0,0]"#, r#""position":[3,0,0]"#).replace(r#""mirror_x":false"#, r#""mirror_x":true"#);
        let mirrored = field(&[moved]);
        assert!(mirrored.distance([3.0, 0.0, 0.0]).unwrap() < 0.0);
        assert!(mirrored.distance([-3.0, 0.0, 0.0]).unwrap() < 0.0);
    }

    #[test]
    fn linear_repeats_make_copies() {
        let repeated = node("sphere", "").replace(r#""scale":[2,2,2]"#, r#""scale":[1,1,1]"#).replace(r#""linear_repeats":[1,1,1]"#, r#""linear_repeats":[3,1,1]"#);
        let row = field(&[repeated]);
        for x in [-1.5, 0.0, 1.5] {
            assert!(row.distance([x, 0.0, 0.0]).unwrap() < 0.0, "copy at {x}");
        }
        assert!(row.distance([4.0, 0.0, 0.0]).unwrap() > 0.0);
    }

    #[test]
    fn unknown_node_kinds_are_reported_and_left_out() {
        let odd = node("sphere", "").replace(r#""type":"shape""#, r#""type":"sculpt""#);
        let layer = field(&[odd, node("sphere", "")]);
        assert!(layer.has_unsupported);
        assert!(layer.distance([0.0, 0.0, 0.0]).unwrap() < 0.0);
    }

    /// A spline node in a moved, turned and unevenly scaled frame, with points (x, y, z, size).
    fn spline_node(points: &[[f64; 4]], behaviour: &str, curvature: f64) -> String {
        let children: Vec<String> = points
            .iter()
            .map(|[x, y, z, s]| format!(r#"{{"name":"","hidden":false,"type":"control_point","position":[{x},{y},{z}],"rotation":[0,0,0.4],"scale":[{s},{s},{s}],"smooth":false,"color":[1,1,1],"tint":false}}"#))
            .collect();
        format!(
            r#"{{"name":"","hidden":false,"type":"spline","position":[0.3,-0.2,0.1],"rotation":[0.2,-0.4,0.7],"scale":[1.2,0.9,1.1],
            "color":[1,1,1],"mode":"add","chamfer":false,"blend":0.02,"blend_strength":0.04,"mirror_x":false,"mirror_y":false,
            "mirror_z":false,"mirror_blend":0,"brush":"sphere","curvature":{curvature},"spline_behavior":"{behaviour}",
            "children":[{}]}}"#,
            children.join(",")
        )
    }

    /// The distances of `tools/sdf_calibration/sdftree.py` (densely sampled), which match SDF Modeler's exports.
    #[test]
    fn splines_match_the_calibrated_reference() {
        let bent = [[-1.2, -0.4, 0.0, 0.30], [-0.4, 0.6, 0.3, 0.60], [0.5, 0.2, -0.3, 0.20], [1.2, 0.9, 0.2, 0.45]];
        let five = [[-1.4, 0.0, 0.0, 0.30], [-0.7, 0.9, 0.2, 0.50], [0.0, -0.2, -0.2, 0.25], [0.7, 0.8, 0.3, 0.55], [1.4, 0.1, 0.0, 0.35]];
        let probes = [[0.0, 0.0, 0.0], [-0.8, 0.3, 0.2], [0.9, 0.5, 0.0], [0.1, 0.9, 0.4], [-1.3, -0.5, 0.1], [0.3, -0.4, -0.2]];
        let cases: [(&str, String, [f64; 6]); 4] = [
            ("precise c1", spline_node(&bent, "precise", 1.0), [-0.03616, 0.27051, 0.10334, 0.50034, 0.40046, 0.42864]),
            ("precise c0.5", spline_node(&bent, "precise", 0.5), [-0.04372, 0.27792, 0.12435, 0.45854, 0.45967, 0.41862]),
            ("precise c0", spline_node(&bent, "precise", 0.0), [-0.04876, 0.28333, 0.14713, 0.41984, 0.51189, 0.40698]),
            ("smooth", spline_node(&five, "smooth", 1.0), [-0.03755, 0.45526, 0.43316, 0.33770, 0.29808, 0.19087]),
        ];
        for (name, json, expected) in cases {
            let layer = field(&[json]);
            assert!(!layer.has_unsupported, "{name}");
            for (p, want) in probes.iter().zip(expected) {
                let got = layer.distance(*p).unwrap();
                assert!((got - want).abs() < 3e-4, "{name} at {p:?}: {got} against {want}");
            }
        }
    }

    /// Far from a segment its distance is a lower bound that never exceeds the true one.
    #[test]
    fn a_far_spline_gives_a_lower_bound() {
        let segment: Segment = [[0.0, 0.0, 0.0, 0.2], [1.0, 1.0, 0.0, 0.2], [2.0, -1.0, 0.0, 0.2], [3.0, 0.0, 0.0, 0.2]];
        for p in [[20.0, 3.0, -4.0], [-9.0, 0.0, 0.0], [1.5, 30.0, 2.0]] {
            let exact = (0..=20000).map(|i| bezier_row(&segment, i as f64 / 20000.0)).map(|c| ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt() - c[3]).fold(f64::MAX, f64::min);
            let got = segment_distance(&segment, p);
            assert!(got <= exact + 1e-9 && got > 0.5 * exact, "{p:?}: {got} against {exact}");
        }
    }

    /// A spline counts toward the bounds, so meshing and framing find it.
    #[test]
    fn a_spline_lies_inside_its_bounds() {
        let layer = field(&[spline_node(&[[-1.2, -0.4, 0.0, 0.30], [-0.4, 0.6, 0.3, 0.60], [0.5, 0.2, -0.3, 0.20]], "precise", 1.0)]);
        let (lo, hi) = layer.world_bounds().unwrap();
        for i in 0..2000 {
            let p: V3 = std::array::from_fn(|a| lo[a] - 1.0 + (hi[a] - lo[a] + 2.0) * (((i * (a + 3) * 7919) % 1000) as f64 / 1000.0));
            if layer.distance(p).unwrap() < 0.0 {
                assert!((0..3).all(|a| p[a] >= lo[a] && p[a] <= hi[a]), "{p:?} is inside the spline but outside {lo:?}..{hi:?}");
            }
        }
    }

    // ---- comparison with meshes exported from SDF Modeler -----------------------------------------------------

    fn sample_folders() -> Vec<PathBuf> {
        let mut folders = vec![];
        if let Ok(dir) = std::env::var("GEODE_SDF_DIR") {
            folders.push(PathBuf::from(dir));
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            folders.push(Path::new(&home).join("Documents").join("SDF Modeler").join("sdfs"));
        }
        folders
    }

    /// About `count` vertices of an ASCII PLY, in the file's coordinates (SDF Modeler exports `(x, -z, y)`).
    fn read_vertices(path: &Path, count: usize) -> Vec<V3> {
        let mut lines = BufReader::new(std::fs::File::open(path).unwrap()).lines().map(|l| l.unwrap());
        let mut total = 0;
        for line in lines.by_ref() {
            if let Some(rest) = line.strip_prefix("element vertex ") {
                total = rest.trim().parse::<usize>().unwrap();
            }
            if line.starts_with("end_header") {
                break;
            }
        }
        let stride = (total / count).max(1);
        lines
            .take(total)
            .enumerate()
            .filter(|(i, _)| i % stride == 0)
            .map(|(_, line)| {
                let v: Vec<f64> = line.split_whitespace().take(3).map(|n| n.parse().unwrap()).collect();
                [v[0], v[2], -v[1]]
            })
            .collect()
    }

    fn percentile(values: &mut [f64], fraction: f64) -> f64 {
        values.sort_by(|a, b| a.partial_cmp(b).unwrap());
        values[((values.len() - 1) as f64 * fraction) as usize]
    }

    /// Every layer of SDF Modeler's sample files (splines included) agrees with its own export: the exported
    /// vertices lie on the zero set of the field. The exports are marching-cubes meshes, hence the tolerance.
    #[test]
    fn layers_match_the_meshes_sdf_modeler_exports() {
        let mut checked = 0;
        for folder in sample_folders() {
            for name in ["robot", "fried_egg", "icon", "bricks", "mech", "headphones", "mouse", "horse"] {
                let Ok(mut file) = SdfFile::load(&folder.join(format!("{name}.sdf"))) else { continue };
                // SDF Modeler's thinnest Shell wall is 0.02, Geode's 0.001: its radii, as Geode reads them, are larger.
                fn as_sdf_modeler(nodes: &mut [crate::sdf_file::Node]) {
                    for node in nodes {
                        if node.text("mode") == Some("shell") {
                            let radius = node.number("blend_strength").unwrap_or(0.0);
                            node.set("blend_strength", serde_json::Value::from(radius + 0.01 - SHELL_MIN_HALF));
                        }
                        if let Some(children) = node.children.as_mut() {
                            as_sdf_modeler(children);
                        }
                    }
                }
                file.assemblies.iter_mut().for_each(|a| as_sdf_modeler(&mut a.shapes));
                for (index, layer) in layer_fields(&file).iter().enumerate() {
                    let ply = folder.join(if index == 0 { format!("{name}.ply") } else { format!("{name} - {index}.ply") });
                    if layer.has_unsupported || !ply.exists() {
                        continue;
                    }
                    let mut errors: Vec<f64> = read_vertices(&ply, 3000)
                        .into_iter()
                        .filter_map(|p| layer.distance(p))
                        .map(f64::abs)
                        .collect();
                    if errors.is_empty() {
                        continue;
                    }
                    let p95 = percentile(&mut errors, 0.95);
                    assert!(p95 < 0.012, "{name} layer {} {:?}: p95 {p95}", index + 1, layer.name);
                    checked += 1;
                }
            }
        }
        eprintln!("compared {checked} layer(s) with SDF Modeler's exports");
    }

    /// Every point inside the surface lies in the box the viewport marches and the Mesh graph looks in.
    fn assert_inside_bounds(name: &str, shapes: &[String]) {
        let layer = field(shapes);
        let fields = vec![layer];
        let scene = file_scene(&fields, None);
        let (lo, hi) = scene.bounds.expect("something is drawn");
        // The box as the viewport grows it (see Uniforms::new).
        let grow = [0, 1, 2].map(|a| (hi[a] - lo[a]) * 0.08 + 0.05);
        let (lo, hi) = ([0, 1, 2].map(|a| lo[a] - grow[a]), [0, 1, 2].map(|a| hi[a] + grow[a]));
        let steps = 48;
        let (span_lo, span_hi) = ([-6.0, -6.0, -6.0], [6.0, 6.0, 6.0]);
        let mut checked = 0;
        for i in 0..=steps {
            for j in 0..=steps {
                for k in 0..=steps {
                    let t = [i, j, k].map(|n| n as f64 / steps as f64);
                    let p = [0, 1, 2].map(|a| span_lo[a] + (span_hi[a] - span_lo[a]) * t[a]);
                    if fields[0].distance(p).is_some_and(|d| d < 0.0) {
                        checked += 1;
                        for a in 0..3 {
                            assert!(p[a] >= lo[a] && p[a] <= hi[a], "{name}: the point {p:?} is inside the shape but outside the bounds {lo:?} {hi:?}");
                        }
                    }
                }
            }
        }
        assert!(checked > 100, "{name}: the shape has some volume ({checked} samples)");
    }

    #[test]
    fn without_chamfers_the_join_is_hard() {
        let ball = node("sphere", "");
        let at = |x: &str| ball.replace(r#""position":[0,0,0]"#, x);
        let second = at(r#""position":[1.2,0,0]"#);
        let chamfered = second.replace(r#""chamfer":false"#, r#""chamfer":true"#).replace(r#""blend":0.0"#, r#""blend":0.8"#);
        let first = at(r#""position":[-1.2,0,0]"#);
        let hard = field(&[first.clone(), second]);
        let cut = field(&[first, chamfered]);
        let p = [0.0, 0.5, 0.0];
        assert!((cut.distance(p).unwrap() - hard.distance(p).unwrap()).abs() > 1e-3);
        assert_eq!(cut.without_chamfers().distance(p), hard.distance(p));
        // A chamfered seam's groove and the smooth one of half its blend: as deep, and as wide at the surface.
        for (a, b) in [(0.0, -0.099), (0.099, 0.0)] {
            assert!(seam(a, b, 0.2, true) > 0.0 && seam(a, b, 0.1, false) > 0.0, "open at {a}, {b}");
        }
        for (a, b) in [(0.0, -0.101), (0.101, -1e-6)] {
            assert!(seam(a, b, 0.2, true) < 0.0 && seam(a, b, 0.1, false) < 0.0, "solid at {a}, {b}");
        }
    }

    #[test]
    fn the_bounds_hold_every_point_inside_the_surface() {
        let ball = node("sphere", "");
        let moved = |text: &str, position: &str| text.replace(r#""position":[0,0,0]"#, position);
        // Two balls joined by a wide smooth blend.
        let blended = |text: String| text.replace(r#""blend":0.0"#, r#""blend":0.8"#);
        assert_inside_bounds("blended balls", &[blended(moved(&ball, r#""position":[-1.2,0,0]"#)), blended(moved(&ball, r#""position":[1.2,0,0]"#))]);
        // A ball with a push that raises a bump out of its top.
        let bump = moved(&ball, r#""position":[0,1.0,0]"#).replace(r#""mode":"add""#, r#""mode":"push""#).replace(r#""scale":[2,2,2]"#, r#""scale":[1,1,1]"#).replace(r#""blend_strength":0.0"#, r#""blend_strength":0.6"#);
        assert_inside_bounds("pushed ball", &[ball.clone(), bump]);
        // A ball with a shell-shaped emboss.
        let emboss = moved(&ball, r#""position":[0,0.8,0]"#).replace(r#""mode":"add""#, r#""mode":"emboss""#).replace(r#""blend_strength":0.0"#, r#""blend_strength":0.5"#);
        assert_inside_bounds("embossed ball", &[ball.clone(), emboss]);
        // A cube moved off to one side, mirrored and repeated three times.
        let copies = node("cube", "").replace(r#""position":[0,0,0]"#, r#""position":[2,0,0]"#).replace(r#""mirror_x":false"#, r#""mirror_x":true"#).replace(r#""linear_repeats":[1,1,1]"#, r#""linear_repeats":[3,1,1]"#);
        assert_inside_bounds("mirrored copies", &[copies]);
    }
}

#[cfg(test)]
mod polygon_face_tests {
    use super::*;

    #[test]
    fn polygon_faces_end_at_its_corners() {
        let hexagon = Primitive {
            path: vec![0], copy: 0, kind: PrimitiveKind::Polygon, mode: Mode::Add, centre: [0.0; 3],
            frame: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], half: [1.0, 0.5, 1.0], blend: 0.0,
            strength: 0.0, segments: Vec::new(), complicated: false, polygon: [6.0, 1.0, 0.0, 0.0],
            round: 0.0, edge_round: 0.0, scale: 1.0,
        };
        let at = |degrees: f64, r: f64, y: f64| {
            let t = degrees.to_radians();
            [r * t.sin(), y, r * t.cos()]
        };
        for k in 0..6 {
            let corner = 60.0 * k as f64;
            assert!(hexagon.polygon_distances(at(corner, 1.0, 0.0)).0.abs() < 1e-9, "corner {k} is off the outline");
            let (before, after) = (hexagon.polygon_face(at(corner - 1.0, 0.99, 0.0)), hexagon.polygon_face(at(corner + 1.0, 0.99, 0.0)));
            assert_ne!(before, after);
            assert_eq!(after, 3 + k);
            assert_eq!(hexagon.polygon_face(at(corner + 59.0, 0.87, 0.0)), 3 + k);
        }
        assert_eq!(hexagon.polygon_face([0.1, 0.5, 0.1]), 2);
        assert_eq!(hexagon.polygon_face([0.1, -0.5, 0.1]), 1);
    }
}

#[cfg(test)]
mod speed_tests {
    use super::*;

    /// Every brush's field is at least its `Bound` everywhere (inside the ball too: a subtraction is skipped there when
    /// what came before is far outside), for random sizes and settings: what lets `accumulate` skip it.
    #[test]
    fn brush_bounds_hold() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for case in 0..3000 {
            let kind = ["sphere", "cube", "cylinder", "prism", "polygon"][case % 5];
            let scale: V3 = std::array::from_fn(|_| 0.05 + 3.0 * random());
            let text = format!(
                r#"{{"name":"","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0,0,0],"scale":[{},{},{}],"color":[1,1,1],"brush":"{kind}","round":{},"bevel":{},"thickness":{},"cone":{},"points":{},"star":{}}}"#,
                scale[0], scale[1], scale[2], random(), random(), if random() < 0.5 { 1.0 } else { random() }, 2.0 * random() - 1.0, 3.0 + (random() * 6.0).floor(), random()
            );
            let mut node: Node = serde_json::from_str(&text).unwrap();
            // Half of them placed, turned and mirrored, as whole shapes.
            let placed = case % 2 == 1;
            if placed {
                node.position = std::array::from_fn(|_| 4.0 * random() - 2.0);
                node.rotation = std::array::from_fn(|_| 7.0 * random());
                for a in ["x", "y", "z"] {
                    node.params.insert(format!("mirror_{a}"), serde_json::Value::Bool(random() < 0.5));
                }
                node.params.insert("mirror_blend".into(), serde_json::json!(if random() < 0.5 { 0.0 } else { random() }));
                match case % 6 {
                    1 => {
                        node.params.insert("repeat_mode".into(), serde_json::json!("linear"));
                        node.params.insert("linear_repeats".into(), serde_json::json!([1.0 + (4.0 * random()).floor(), 1.0 + (3.0 * random()).floor(), 1.0 + (3.0 * random()).floor()]));
                        node.params.insert("steps".into(), serde_json::json!([3.0 * random() - 0.5, 3.0 * random(), 3.0 * random() - 1.5]));
                    }
                    3 => {
                        node.params.insert("repeat_mode".into(), serde_json::json!("radial"));
                        node.params.insert("radial_repeats".into(), serde_json::json!(2.0 + (6.0 * random()).floor()));
                        node.params.insert("radius".into(), serde_json::json!(3.0 * random() - 0.5));
                        node.params.insert("repeat_axis".into(), serde_json::json!(["x", "y", "z"][(case / 6) % 3]));
                    }
                    _ => {}
                }
            }
            let items = compile_nodes(std::slice::from_ref(&node), &mut false);
            let Item::Shape(shape) = &items[0] else { panic!("a shape") };
            let bound = shape.placement.bound.unwrap();
            for k in 0..4000 {
                // Half of them near the ball's edge, where a wrong bound would show first.
                let reach = if k % 2 == 0 { 3.0 * bound.radius } else { 1.3 * bound.radius };
                let p: V3 = std::array::from_fn(|a| bound.centre[a] + reach * (2.0 * random() - 1.0));
                let (d, low) = (shape.distance(p), bound.lower(p));
                assert!(d >= low, "{kind} {text}: field {d} under its bound {low} at {p:?}");
            }
        }
    }

    /// The mosque's onion dome as a lathe: `[radius, height]` about its middle.
    const ONION: [[f64; 2]; 10] = [[1.9, -2.3], [2.1, -1.9], [2.65, -1.3], [2.7, -0.7], [2.3, -0.1], [1.6, 0.4], [0.9, 0.8], [0.45, 1.2], [0.2, 1.7], [0.0, 2.3]];

    fn lathe_node(profile: &[[f64; 2]], extra: &str) -> Node {
        let profile = serde_json::to_string(profile).unwrap();
        serde_json::from_str(&format!(
            r#"{{"name":"","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1],"color":[1,1,1],"brush":"lathe","profile":{profile}{extra}}}"#
        ))
        .unwrap()
    }

    /// A lathe's field is a true distance bound (gradient at most 1, checked by finite differences), holds to its ball,
    /// keeps the profile's points and ends in a point where the profile's radius is 0.
    #[test]
    fn lathe_is_a_distance_bound_with_a_pointed_tip() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut profiles = vec![ONION.to_vec(), vec![[0.5, -0.5], [0.5, 0.5]], LATHE_DEFAULT.to_vec()];
        for _ in 0..20 {
            let n = 2 + (random() * 12.0) as usize;
            let mut y = -1.0;
            profiles.push((0..n).map(|_| { y += 0.05 + random(); [if random() < 0.2 { 0.0 } else { 2.0 * random() }, y] }).collect());
        }
        for profile in &profiles {
            let mut node = lathe_node(profile, r#","mirror_x":true,"mirror_blend":0"#);
            (node.position, node.rotation) = ([0.3, -0.2, 0.1], [0.4, 1.1, -0.3]);
            let items = compile_nodes(std::slice::from_ref(&node), &mut false);
            let Item::Shape(shape) = &items[0] else { panic!("a shape") };
            let Brush::Lathe { points, .. } = &shape.brush else { panic!("a lathe") };
            assert!(points.len() <= LATHE_PROFILE_POINTS && points.windows(2).all(|w| w[0][1] < w[1][1]) && points.iter().all(|p| p[0] >= 0.0));
            for p in profile.iter() {
                assert!(points.iter().any(|q| (q[0] - p[0]).abs() < 1e-12 && (q[1] - p[1]).abs() < 1e-12), "{p:?} kept");
            }
            let bound = shape.placement.bound.unwrap();
            for _ in 0..2000 {
                let p: V3 = std::array::from_fn(|a| bound.centre[a] + 2.5 * bound.radius * (2.0 * random() - 1.0));
                assert!(shape.distance(p) >= bound.lower(p), "under its bound at {p:?}");
            }
            // The gradient inside the ball the far-away shortcut starts at (twice the profile's), where the field jumps.
            let Brush::Lathe { middle, reach, .. } = shape.brush else { unreachable!() };
            let h = 1e-4;
            for _ in 0..4000 {
                let p: V3 = std::array::from_fn(|a| (if a == 1 { middle } else { 0.0 }) + 1.1 * reach * (2.0 * random() - 1.0));
                let g: Vec<f64> = (0..3).map(|a| {
                    let (mut x, mut y) = (p, p);
                    x[a] += h;
                    y[a] -= h;
                    (shape.brush.distance(x) - shape.brush.distance(y)) / (2.0 * h)
                }).collect();
                let mut length = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt();
                // On a crease (where two parts of the profile are equally near) each axis can see another part: there,
                // the change along the gradient itself.
                if length >= 1.02 {
                    let u: Vec<f64> = g.iter().map(|v| h * v / length).collect();
                    length = (shape.brush.distance(std::array::from_fn(|a| p[a] + u[a])) - shape.brush.distance(std::array::from_fn(|a| p[a] - u[a]))).abs() / (2.0 * h);
                }
                assert!(length < 1.02, "gradient {length} at {p:?} of {profile:?}");
            }
        }
        // The onion's tip: on the surface at the last point, inside just below it, outside just above.
        let brush = Brush::from_node(&lathe_node(&ONION, "")).unwrap();
        assert!(brush.distance([0.0, 2.3, 0.0]).abs() < 1e-9);
        assert!(brush.distance([0.0, 2.25, 0.0]) < 0.0 && brush.distance([0.0, 2.35, 0.0]) > 0.049);
        // The size scales the profile: X the radius, Y the height.
        let mut node = lathe_node(&[[1.0, -1.0], [1.0, 1.0]], "");
        node.scale = [2.0, 3.0, 1.0];
        let scaled = Brush::from_node(&node).unwrap();
        assert!(scaled.distance([2.0, 0.0, 0.0]).abs() < 1e-9 && scaled.distance([0.0, 3.0, 0.0]).abs() < 1e-9);
    }

    /// The exact distance to a polyline turned around Y (what lathes evaluated before the curve), as a reference.
    fn polyline_distance(points: &[[f64; 2]], p: V3) -> f64 {
        let q = [p[0].hypot(p[2]), p[1]];
        let (first, last) = (points[0], points[points.len() - 1]);
        let mut best = segment_distance_squared(q, [0.0, first[1]], first).min(segment_distance_squared(q, last, [0.0, last[1]]));
        let mut inside = false;
        for w in points.windows(2) {
            let (a, b) = (w[0], w[1]);
            best = best.min(segment_distance_squared(q, a, b));
            if a[1] <= q[1] && q[1] < b[1] {
                inside = q[0] < a[0] + (b[0] - a[0]) * (q[1] - a[1]) / (b[1] - a[1]);
            }
        }
        if inside { -best.sqrt() } else { best.sqrt() }
    }

    /// A lathe's distance is the distance to its smooth curve: the same as to the curve sampled densely (400 points a
    /// span), near the surface, in the pockets between ring bumps and far away.
    #[test]
    fn lathe_follows_its_curve() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let bumps: Vec<[f64; 2]> = (0..22).map(|k| [if k % 2 == 0 { 1.0 } else { 1.1 }, 0.1 * k as f64]).collect();
        let amphora = [[0.0, -0.51], [0.03, -0.44], [0.012, -0.42], [0.045, -0.41], [0.098, -0.37], [0.13, -0.29], [0.168, -0.25], [0.198, -0.16], [0.19, -0.11], [0.225, -0.06], [0.22, 0.04], [0.21, 0.19], [0.16, 0.33], [0.09, 0.39], [0.085, 0.43], [0.11, 0.47], [0.115, 0.49], [0.10, 0.51]];
        let mut worst: f64 = 0.0;
        for profile in [ONION.to_vec(), LATHE_DEFAULT.to_vec(), bumps, amphora.to_vec()] {
            let brush = Brush::from_node(&lathe_node(&profile, "")).unwrap();
            let Brush::Lathe { points, .. } = &brush else { unreachable!() };
            let mut dense = Vec::new();
            for w in points.windows(2) {
                let c = lathe_cubic(w[0], w[1]);
                dense.extend((0..400).map(|i| {
                    let t = i as f64 / 400.0;
                    // The span stays within its stray of its chord (the culling relies on it).
                    assert!((lathe_at(c, t) - w[0][0] - t * (w[1][0] - w[0][0])).abs() <= w[0][3] + 1e-12);
                    [lathe_at(c, t), w[0][1] + t * (w[1][1] - w[0][1])]
                }));
            }
            let last = points[points.len() - 1];
            dense.push([last[0], last[1]]);
            let (r_most, y0, y1) = (profile.iter().map(|p| p[0]).fold(0.0, f64::max), profile[0][1], last[1]);
            for i in 0..20000 {
                // Half the points within a tenth of the size of the surface, the rest anywhere round it.
                let (r, y) = if i % 2 == 0 {
                    let k = (random() * (dense.len() - 1) as f64) as usize;
                    let s = 0.1 * r_most.max(y1 - y0);
                    (dense[k][0] + s * (2.0 * random() - 1.0), dense[k][1] + s * (2.0 * random() - 1.0))
                } else {
                    (1.5 * r_most * random(), y0 - 0.3 + (y1 - y0 + 0.6) * random())
                };
                let angle = 6.283 * random();
                let p = [r.max(0.0) * angle.cos(), y, r.max(0.0) * angle.sin()];
                let (got, want) = (brush.distance(p), polyline_distance(&dense, p));
                worst = worst.max((got - want).abs());
                assert!((got - want).abs() < 1e-5, "{got} against {want} at {p:?} of {profile:?}");
            }
        }
        eprintln!("worst difference from the dense polyline {worst:e}");
    }

    /// `LayerField::distance` with no node skipped: what the skipping must give to the bit.
    fn plain(field: &LayerField, p: V3) -> Option<f64> {
        fn items(list: &[Item], p: V3) -> Option<f64> {
            let mut total: Option<f64> = None;
            for item in list {
                let d = match item {
                    Item::Skipped => None,
                    Item::Shape(shape) => Some(shape.distance(p)),
                    Item::Spline(spline) => Some(spline.distance(p)),
                    Item::Group(group) => {
                        let mut best: Option<f64> = None;
                        group.each_local(p, |c| {
                            if let Some(d) = items(&group.children, c) {
                                best = Some(best.map_or(d, |b| b.min(d)));
                            }
                        });
                        best.map(|d| d * group.scale.abs())
                    }
                };
                let Some(d) = d else { continue };
                let pl = item.placement();
                total = Some(match total {
                    None => d,
                    Some(so_far) => combine(pl.mode, d, so_far, pl.blend, pl.strength, pl.chamfer),
                });
            }
            total
        }
        let local = into_frame(&field.rotation, sub(p, field.position));
        items(&field.items, [local[0] / field.scale[0], local[1] / field.scale[1], local[2] / field.scale[2]]).map(|d| d * field.scale[0].abs())
    }

    /// Every .sdf under GEODE_LIBRARY (all layers, chamfers and all) gives the very same distances with nodes skipped
    /// as without, on a grid round each file and close to its surface.
    #[test]
    #[ignore = "reads the files under GEODE_LIBRARY"]
    fn skipping_changes_no_distance_in_the_library() {
        let root = std::env::var("GEODE_LIBRARY").expect("GEODE_LIBRARY");
        let mut files = Vec::new();
        let mut dirs = vec![std::path::PathBuf::from(root)];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "sdf") {
                    files.push(path);
                }
            }
        }
        let (mut checked, mut faster) = (0usize, 0.0);
        for path in &files {
            let Ok(file) = SdfFile::load(path) else { continue };
            for field in layer_fields(&file) {
                for field in [field.clone(), field.without_chamfers()] {
                    let Some((lo, hi)) = field.world_bounds() else { continue };
                    let n = 40;
                    let at = |i: usize, k: usize| lo[k] + (hi[k] - lo[k]) * (i as f64 / (n - 1) as f64 * 1.4 - 0.2);
                    let points: Vec<V3> = (0..n * n * n).map(|i| [at(i % n, 0), at(i / n % n, 1), at(i / (n * n), 2)]).collect();
                    let started = std::time::Instant::now();
                    let skipped: Vec<Option<f64>> = points.iter().map(|&p| field.distance(p)).collect();
                    let quick = started.elapsed().as_secs_f64();
                    let started = std::time::Instant::now();
                    let all: Vec<Option<f64>> = points.iter().map(|&p| plain(&field, p)).collect();
                    faster += started.elapsed().as_secs_f64() / quick.max(1e-9);
                    for ((p, a), b) in points.iter().zip(&skipped).zip(&all) {
                        assert_eq!(a.map(f64::to_bits), b.map(f64::to_bits), "{} layer {}: {a:?} with skipping, {b:?} without, at {p:?}", path.display(), field.name);
                    }
                    checked += 1;
                }
            }
        }
        eprintln!("SKIP {checked} layers of {} files the same; skipping {:.2}x as fast on average", files.len(), faster / checked.max(1) as f64);
    }

    /// Times the CPU distance on a file (GEODE_SDF) at grid points near its surface, as the quad mesher asks, and prints a
    /// hash of every value so that a faster evaluator can be checked to give the very same numbers.
    #[test]
    #[ignore = "reads a file named by GEODE_SDF"]
    fn distance_speed_on_a_file() {
        let path = std::env::var("GEODE_SDF").expect("GEODE_SDF");
        let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
        let fields: Vec<LayerField> = layer_fields(&file).into_iter().filter(|f| !f.hidden).map(|f| f.without_chamfers()).collect();
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for (a, b) in fields.iter().filter_map(LayerField::world_bounds) {
            (0..3).for_each(|k| { lo[k] = lo[k].min(a[k]); hi[k] = hi[k].max(b[k]); });
        }
        let n = 120;
        let at = |i: usize, k: usize| lo[k] + (hi[k] - lo[k]) * (i as f64 / (n - 1) as f64 * 1.2 - 0.1);
        let all: Vec<V3> = (0..n * n * n).map(|i| [at(i % n, 0), at(i / n % n, 1), at(i / (n * n), 2)]).collect();
        let distance = |p: V3| fields.iter().filter_map(|f| f.distance(p)).reduce(f64::min);
        let band = 0.03 * (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max);
        let near: Vec<V3> = all.iter().copied().filter(|&p| distance(p).is_some_and(|d| d.abs() < band)).collect();
        for (name, points) in [("near", &near), ("grid", &all)] {
            let started = std::time::Instant::now();
            let mut hash = 0u64;
            for &p in points.iter() {
                let d = distance(p).unwrap_or(f64::NAN);
                hash = hash.rotate_left(5) ^ d.to_bits();
            }
            let took = started.elapsed().as_secs_f64();
            let started = std::time::Instant::now();
            let sum: f64 = points.iter().map(|&p| fields.iter().filter_map(|f| plain(f, p)).reduce(f64::min).unwrap_or(0.0)).sum();
            let without = started.elapsed().as_secs_f64();
            eprintln!("SPEED {name}: {} points, {:.0} ns each ({:.0} without skipping, {sum:.0}), hash {hash:016x}", points.len(), took * 1e9 / points.len() as f64, without * 1e9 / points.len() as f64);
        }
    }
}
