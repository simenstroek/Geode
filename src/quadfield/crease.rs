//! Where the surface turns sharply: the line a loop should be pinned to. Works on the distance alone, so it covers rims,
//! box edges, intersection curves and the like, whatever shapes made them.

use super::{V3, add, cross, dot, len, mul, sub, tangent, unit};
use crate::sdf_quads::{gradient, project_safe};

/// A point on the surface and the direction (unit) of the crease through it.
pub type Line = (V3, V3);

/// The crease within about `radius` of the surface point `p`: the surface must turn by more than `SHARP` within the
/// radius and most of that turn must already show within a third of it (a smooth bend shows a third there).
pub fn find(distance: &dyn Fn(V3) -> Option<f64>, p: V3, radius: f64) -> Option<Line> {
    let step = radius * 1e-3;
    let normal = |q: V3| unit(gradient(distance, q, step));
    let here = normal(p);
    let helper = if here[0].abs() < 0.6 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let s = unit(cross(here, helper));
    let t = cross(here, s);
    // Points on the surface around `p`, with their normals: offsets in the tangent plane, so a thin wall's other side
    // is not picked up.
    let ring = |r: f64| {
        let mut sites = vec![(p, here)];
        for k in 0..8 {
            let a = k as f64 * std::f64::consts::FRAC_PI_4;
            let q = add(p, add(mul(s, r * a.cos()), mul(t, r * a.sin())));
            let on = project_safe(distance, q, step);
            if len(sub(on, q)) < r {
                sites.push((on, normal(on)));
            }
        }
        sites
    };
    let turn = |sites: &[(V3, V3)]| sites.iter().enumerate().flat_map(|(i, a)| sites[i + 1..].iter().map(move |b| dot(a.1, b.1).clamp(-1.0, 1.0).acos())).fold(0.0, f64::max);
    let sites = ring(radius);
    let wide = turn(&sites);
    if wide < SHARP {
        return None;
    }
    // The point nearest all the tangent planes, kept at `p` along the directions they leave free.
    let mut a = [[0.0; 3]; 3];
    let mut b = [0.0; 3];
    for &(q, n) in &sites {
        let d = dot(n, sub(q, p));
        for r in 0..3 {
            for c in 0..3 {
                a[r][c] += n[r] * n[c];
            }
            b[r] += n[r] * d;
        }
    }
    let (values, vectors) = crate::surface::symmetric_eigen(a);
    let largest = values.iter().fold(0.0f64, |m, x| m.max(*x));
    let column = |e: usize| [vectors[0][e], vectors[1][e], vectors[2][e]];
    let mut x = p;
    for e in 0..3 {
        if values[e] > 0.05 * largest {
            x = add(x, mul(column(e), dot(column(e), b) / values[e]));
        }
    }
    let flattest = (0..3).min_by(|&i, &j| values[i].total_cmp(&values[j]))?;
    // A corner (three directions held) has no one line.
    if values[flattest] > 0.15 * largest {
        return None;
    }
    // On a rounded edge the planes meet outside the surface: the crest is below.
    let on = project_safe(distance, x, step);
    if len(sub(on, x)) > 0.3 * radius || len(sub(on, p)) > radius {
        return None;
    }
    let along = unit(tangent(column(flattest), normal(on)));
    // The turn must be concentrated at the line.
    let here_normal = normal(on);
    let across = unit(cross(here_normal, along));
    let near: Vec<(V3, V3)> = [-1.0, 1.0].iter().map(|side| project_safe(distance, add(on, mul(across, side * radius / 3.0)), step)).map(|q| (q, normal(q))).collect();
    (len(along) > 0.5 && turn(&near) > 0.6 * wide).then_some((on, along))
}

/// The least turn, in radians, that counts as a crease.
const SHARP: f64 = 0.7;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_edge_is_a_crease_and_a_ball_is_not() {
        let cube = |p: V3| Some(p[0].abs().max(p[1].abs()).max(p[2].abs()) - 1.0);
        let (x, along) = find(&cube, [1.0, 0.95, 0.1], 0.1).expect("the edge 0.05 away");
        assert!((x[0] - 1.0).abs() < 1e-6 && (x[1] - 1.0).abs() < 1e-6, "{x:?}");
        assert!(along[2].abs() > 0.999, "{along:?}");
        assert!(find(&cube, [1.0, 0.0, 0.0], 0.1).is_none(), "the middle of a face");
        let ball = |p: V3| Some(len(p) - 0.12);
        assert!(find(&ball, [0.12, 0.0, 0.0], 0.1).is_none(), "round, however tight");
    }
}
