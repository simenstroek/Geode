//! Displacement of a triangle mesh by a field: the Mesh graph's Displace node. A scalar field moves each vertex along
//! its normal, a vector field moves it by the vector.

use crate::surface::RawMesh;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplaceParams {
    /// Multiplies the field's value, in the mesh's units per unit of value.
    pub amount: f32,
    /// The scalar value that leaves a vertex where it is (a vector field has no such value).
    pub midlevel: f32,
}

impl Default for DisplaceParams {
    fn default() -> Self {
        DisplaceParams { amount: 1.0, midlevel: 0.0 }
    }
}

/// What the field gave at each vertex.
pub enum Samples<'a> {
    /// One number per vertex: the vertex moves along its normal by `(value - midlevel) * amount`.
    Scalar(&'a [f32]),
    /// A vector per vertex: the vertex moves by `vector * amount`.
    Vector(&'a [[f32; 3]]),
}

/// Moves the vertices of `mesh` by `samples` (one per vertex) and recomputes its normals. The normals the scalar field
/// moves along are the mesh's own, found before anything moves. Returns the longest move.
pub fn displace(mesh: &mut RawMesh, samples: &Samples, params: &DisplaceParams) -> Result<f32, String> {
    let count = match samples {
        Samples::Scalar(v) => v.len(),
        Samples::Vector(v) => v.len(),
    };
    if count != mesh.positions.len() {
        return Err(format!("the field gave {count} values for {} vertices", mesh.positions.len()));
    }
    mesh.recompute_normals();
    let mut longest = 0.0f32;
    for (i, p) in mesh.positions.iter_mut().enumerate() {
        let step: [f32; 3] = match samples {
            Samples::Scalar(values) => {
                let n = mesh.normals[i];
                let d = (values[i] - params.midlevel) * params.amount;
                [n[0] * d, n[1] * d, n[2] * d]
            }
            Samples::Vector(values) => values[i].map(|c| c * params.amount),
        };
        if step.iter().all(|c| c.is_finite()) {
            for a in 0..3 {
                p[a] += step[a];
            }
            longest = longest.max((step[0] * step[0] + step[1] * step[1] + step[2] * step[2]).sqrt());
        }
    }
    mesh.recompute_normals();
    Ok(longest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball() -> RawMesh {
        let ball = crate::mesh::shapes::icosphere(1.0, 2);
        RawMesh { normals: ball.positions.clone(), positions: ball.positions, triangles: ball.triangles, ..Default::default() }
    }

    fn radius(p: [f32; 3]) -> f32 {
        (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt()
    }

    #[test]
    fn a_scalar_field_moves_vertices_along_their_normals() {
        let mut mesh = ball();
        let before: Vec<f32> = mesh.positions.iter().map(|&p| radius(p)).collect();
        let values = vec![0.75f32; mesh.positions.len()];
        let longest = displace(&mut mesh, &Samples::Scalar(&values), &DisplaceParams { amount: 0.2, midlevel: 0.25 }).unwrap();
        assert!((longest - 0.1).abs() < 1e-4, "{longest}");
        for (p, r) in mesh.positions.iter().zip(before) {
            // On a sphere the (area weighted) vertex normal points out of the centre, so the radius grows by the step.
            assert!((radius(*p) - r - 0.1).abs() < 2e-3, "{} against {}", radius(*p), r);
        }
    }

    #[test]
    fn a_vector_field_moves_vertices_by_the_vector_times_the_amount() {
        let mut mesh = ball();
        let before = mesh.positions.clone();
        let values = vec![[1.0f32, 0.0, -2.0]; before.len()];
        displace(&mut mesh, &Samples::Vector(&values), &DisplaceParams { amount: 0.5, midlevel: 7.0 }).unwrap();
        for (p, q) in mesh.positions.iter().zip(&before) {
            assert!((p[0] - q[0] - 0.5).abs() < 1e-6 && (p[1] - q[1]).abs() < 1e-6 && (p[2] - q[2] + 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn nothing_moves_at_the_midlevel_or_with_no_amount() {
        let mut mesh = ball();
        let before = mesh.positions.clone();
        let values = vec![0.5f32; before.len()];
        displace(&mut mesh, &Samples::Scalar(&values), &DisplaceParams { amount: 3.0, midlevel: 0.5 }).unwrap();
        assert_eq!(mesh.positions, before);
        displace(&mut mesh, &Samples::Scalar(&vec![9.0; before.len()]), &DisplaceParams { amount: 0.0, midlevel: 0.0 }).unwrap();
        assert_eq!(mesh.positions, before);
    }

    #[test]
    fn a_field_of_the_wrong_size_is_an_error_and_not_a_finite_value_is_skipped() {
        let mut mesh = ball();
        assert!(displace(&mut mesh, &Samples::Scalar(&[1.0, 2.0]), &Default::default()).is_err());
        let mut values = vec![0.0f32; mesh.positions.len()];
        values[3] = f32::NAN;
        displace(&mut mesh, &Samples::Scalar(&values), &DisplaceParams { amount: 1.0, midlevel: -1.0 }).unwrap();
        assert!(mesh.positions.iter().flatten().all(|c| c.is_finite()));
    }
}
