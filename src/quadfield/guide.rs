//! Where the loops should run: directions from the primitives of the SDF file and from the curves where they meet.

use super::{V3, add, cross, dot, len, mul, sub, tangent, unit};
use crate::sdf_file::SdfFile;
use crate::sdf_model::{LayerField, Mode, Primitive, PrimitiveKind, into_frame};
use crate::sdf_quads::gradient;

/// A direction the field should follow at a point, in the file's coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Guide {
    /// Unit, tangent to the surface; sign and quarter turns do not matter.
    pub direction: V3,
    /// How much to trust it, 0 to 1.
    pub strength: f64,
    /// The tangent of an intersection curve of two shapes.
    pub curve: bool,
}

pub struct Guides {
    layers: Vec<(LayerField, Vec<Primitive>)>,
}

impl Guides {
    /// The layers `layer` selects: the visible ones when empty.
    pub fn new(file: &SdfFile, layer: &str) -> Guides {
        let layers = crate::sdf_model::layer_fields(file)
            .into_iter()
            .filter(|f| if layer.is_empty() { !f.hidden } else { f.name == layer })
            .map(|f| {
                // Emboss, deboss, paint and the like do not have the surface where their own distance is zero.
                let shapes = f.primitives().into_iter().filter(|p| matches!(p.mode, Mode::Add | Mode::Sub | Mode::Intersect)).collect();
                (f, shapes)
            })
            .collect();
        Guides { layers }
    }

    /// The guide at a point on the surface (file coordinates), for edges of about `edge`.
    pub fn at(&self, p: V3, edge: f64) -> Option<Guide> {
        let (field, shapes) = self.layers.iter().filter_map(|l| l.0.distance(p).map(|d| (d.abs(), l))).min_by(|a, b| a.0.total_cmp(&b.0))?.1;
        let scale = field.layer_scale().max(1e-9);
        let edge = edge / scale;
        let a = field.to_assembly(p);
        let total = |p: V3| field.assembly_distance(p);
        let normal = unit(gradient(&total, a, edge * 1e-3));
        // Every shape once (its copies share the tree path), nearest surface first.
        let mut near: Vec<(f64, usize)> = Vec::new();
        for (n, shape) in shapes.iter().enumerate() {
            if n > 0 && shapes[n - 1].path == shape.path {
                continue;
            }
            if let Some(d) = field.node_distance(&shape.path, a) {
                near.push((d.abs(), n));
            }
        }
        near.sort_by(|x, y| x.0.total_cmp(&y.0));
        let in_file = |direction: V3, strength: f64, curve: bool| {
            let flat = tangent(direction, normal);
            (len(flat) > 0.5 && strength > 0.0).then(|| {
                let d = unit(sub(field.to_file(unit(flat)), field.to_file([0.0; 3])));
                Guide { direction: d, strength, curve }
            })
        };
        // Two surfaces at once: their intersection curve.
        if near.len() > 1 && near[1].0 < 0.7 * edge {
            let slope = |n: usize| unit(gradient(&|p| field.node_distance(&shapes[n].path, p), a, edge * 1e-3));
            let along = cross(slope(near[0].1), slope(near[1].1));
            // Nearly parallel surfaces have no curve to speak of.
            if len(along) > 0.4 {
                return in_file(unit(along), 1.0, true);
            }
        }
        let &(off, first) = near.first()?;
        // Away from its owner's surface the point is in a blend, which is left free.
        let fade = 1.0 - (off / shapes[first].blend.max(0.25 * edge)).min(1.0);
        // The copy of the owner that is nearest.
        let shape = shapes[first..].iter().take_while(|s| s.path == shapes[first].path).min_by(|x, y| rough_distance(x, a).total_cmp(&rough_distance(y, a)))?;
        if shape.complicated {
            return None;
        }
        let axis = |k: usize| [shape.frame[0][k], shape.frame[1][k], shape.frame[2][k]];
        let q = into_frame(&shape.frame, sub(a, shape.centre));
        match shape.kind {
            PrimitiveKind::Box => {
                let face = (0..3).max_by(|&i, &j| (q[i].abs() - shape.half[i]).total_cmp(&(q[j].abs() - shape.half[j])))?;
                let (u, v) = (axis((face + 1) % 3), axis((face + 2) % 3));
                let better = if dot(u, normal).abs() < dot(v, normal).abs() { u } else { v };
                in_file(better, fade, false)
            }
            PrimitiveKind::Polygon | PrimitiveKind::Prism => None, // `primitives` lists none
            // Around the Y axis (a 4-way field also follows it along the axis); not near the poles.
            PrimitiveKind::Cylinder | PrimitiveKind::Sphere => {
                let out = q[0].hypot(q[2]);
                let around = add(mul(axis(0), q[2]), mul(axis(2), -q[0]));
                // A sphere's rings shrink to its poles, which a quad lattice cannot follow: its caps are left free.
                let cap = if shape.kind == PrimitiveKind::Sphere { ((out / len(q).max(1e-12) - 0.5) / 0.3).clamp(0.0, 1.0) } else { 1.0 };
                in_file(unit(around), fade * cap * (out / edge - 1.0).clamp(0.0, 1.0), false)
            }
            PrimitiveKind::Tube => {
                let mut best = (f64::INFINITY, [0.0; 3]);
                for s in &shape.segments {
                    for k in 0..=32 {
                        let t = k as f64 / 32.0;
                        let u = 1.0 - t;
                        let point: V3 = std::array::from_fn(|i| u * u * u * s[0][i] + 3.0 * u * u * t * s[1][i] + 3.0 * u * t * t * s[2][i] + t * t * t * s[3][i]);
                        let d = len(sub(a, point));
                        if d < best.0 {
                            best = (d, std::array::from_fn(|i| u * u * (s[1][i] - s[0][i]) + 2.0 * u * t * (s[2][i] - s[1][i]) + t * t * (s[3][i] - s[2][i])));
                        }
                    }
                }
                in_file(unit(best.1), fade, false)
            }
        }
    }
}

/// A plain box, cylinder or ellipsoid distance, to tell the copies of one shape apart.
pub(super) fn rough_distance(shape: &Primitive, p: V3) -> f64 {
    let q = into_frame(&shape.frame, sub(p, shape.centre));
    let h = shape.half;
    match shape.kind {
        PrimitiveKind::Box => (0..3).map(|i| q[i].abs() - h[i]).fold(f64::NEG_INFINITY, f64::max).abs(),
        PrimitiveKind::Cylinder => (q[0].hypot(q[2]) - h[0]).max(q[1].abs() - h[1]).abs(),
        PrimitiveKind::Sphere => (len([q[0] / h[0], q[1] / h[1], q[2] / h[2]]) - 1.0).abs() * h[0].min(h[1]).min(h[2]),
        PrimitiveKind::Tube => 0.0,
        PrimitiveKind::Polygon => {
            let (side, end) = shape.polygon_distances(q);
            side.max(end).abs()
        }
        PrimitiveKind::Prism => {
            let walls = shape.prism_planes(q);
            walls[0].max(walls[1]).max(walls[2]).max(q[2].abs() - h[2]).abs()
        }
    }
}
