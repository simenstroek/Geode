//! A reference model for the SDF Composer: a triangle mesh (a character from ZBrush, say) drawn in the viewport next to
//! the composition, to model on top of. It is never part of the composition or of what is exported, and it is
//! rasterised by the GPU (`composer_gpu`) so a mesh of a few hundred thousand triangles stays cheap.

use crate::mesh::{Mesh, V3};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The mesh as the GPU wants it: shared vertices with smooth normals, and indices.
pub struct ReferenceMesh {
    /// Changes with every loaded mesh, so the GPU knows when to upload again.
    pub id: u64,
    pub vertices: Vec<[f32; 6]>,
    pub indices: Vec<u32>,
    pub lo: V3,
    pub hi: V3,
}

impl ReferenceMesh {
    pub fn from_mesh(mesh: &Mesh, id: u64) -> ReferenceMesh {
        let (lo, hi) = mesh.bounds();
        let mut normals = vec![[0.0f32; 3]; mesh.positions.len()];
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
            let (e1, e2) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
            // Not normalised: the cross product's length is the triangle's area, which weights the average.
            let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
            for i in t {
                for k in 0..3 {
                    normals[*i as usize][k] += n[k];
                }
            }
        }
        let vertices = mesh
            .positions
            .iter()
            .zip(&normals)
            .map(|(p, n)| {
                let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-20);
                [p[0], p[1], p[2], n[0] / length, n[1] / length, n[2] / length]
            })
            .collect();
        ReferenceMesh { id, vertices, indices: mesh.triangles.iter().flatten().copied().collect(), lo, hi }
    }

    pub fn load(path: &Path, id: u64) -> Result<ReferenceMesh, String> {
        let mesh = crate::meshformats::load(path)?;
        Ok(ReferenceMesh::from_mesh(&mesh, id))
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// Which of the mesh's axes points up (scanned people are mostly +Y, Blender and Unreal exports +Z).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpAxis {
    #[default]
    PlusY,
    MinusY,
    PlusZ,
    MinusZ,
    PlusX,
    MinusX,
}

impl UpAxis {
    pub const ALL: [UpAxis; 6] = [UpAxis::PlusY, UpAxis::MinusY, UpAxis::PlusZ, UpAxis::MinusZ, UpAxis::PlusX, UpAxis::MinusX];

    pub fn label(self) -> &'static str {
        ["+Y", "-Y", "+Z", "-Z", "+X", "-X"][self as usize]
    }

    /// The turn (rows of a rotation) that brings this axis to +Y.
    fn rows(self) -> [[f64; 3]; 3] {
        match self {
            UpAxis::PlusY => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            UpAxis::MinusY => [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]],
            UpAxis::PlusZ => [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
            UpAxis::MinusZ => [[1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]],
            UpAxis::PlusX => [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            UpAxis::MinusX => [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        }
    }
}

/// How the reference is placed and drawn. Saved with the app's session, not in the `.sdf` file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReferenceSettings {
    pub path: PathBuf,
    pub visible: bool,
    /// 1 hides what is behind the reference; less shows the composition through it.
    pub opacity: f32,
    /// Scaled so it stands `height` tall (a person); else its own units times `scale` (a prop in cm is 0.01).
    pub fit_height: bool,
    /// The model's height (its extent up) in the composer's units, when `fit_height`.
    pub height: f64,
    /// Composer units per unit of the mesh, when not `fit_height`.
    pub scale: f64,
    pub up: UpAxis,
    /// Where the middle of the model's feet is.
    pub offset: [f64; 3],
    /// Turn about the vertical axis, in degrees.
    pub yaw: f64,
}

impl Default for ReferenceSettings {
    fn default() -> Self {
        ReferenceSettings { path: PathBuf::new(), visible: true, opacity: 1.0, fit_height: true, height: 1.8, scale: 1.0, up: UpAxis::PlusY, offset: [0.0; 3], yaw: 0.0 }
    }
}

pub struct Reference {
    pub settings: ReferenceSettings,
    pub mesh: Arc<ReferenceMesh>,
}

impl Reference {
    /// The mesh point `p` as the composer sees it: the model is turned to stand up, scaled (to its height or by its
    /// scale), stood on its feet at the origin (the middle of its bounding box across), turned, and moved by the offset.
    pub fn place(&self, p: V3) -> [f64; 3] {
        let m = self.model();
        [0, 1, 2].map(|r| m[r][0] * p[0] as f64 + m[r][1] * p[1] as f64 + m[r][2] * p[2] as f64 + m[r][3])
    }

    /// The model matrix, three rows of a 3x4 matrix.
    pub fn model(&self) -> [[f64; 4]; 3] {
        let (lo, hi) = (self.mesh.lo, self.mesh.hi);
        let up = self.settings.up.rows();
        // The mesh's box stood up (the turn only swaps and flips axes, so its corners give the new box).
        let (mut ulo, mut uhi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for corner in 0..8 {
            let p = [0, 1, 2].map(|k| if corner >> k & 1 == 0 { lo[k] } else { hi[k] } as f64);
            for r in 0..3 {
                let v = (0..3).map(|k| up[r][k] * p[k]).sum::<f64>();
                (ulo[r], uhi[r]) = (ulo[r].min(v), uhi[r].max(v));
            }
        }
        let scale = if self.settings.fit_height { self.settings.height.max(1e-3) / (uhi[1] - ulo[1]).max(1e-6) } else { self.settings.scale.max(1e-9) };
        let base = [(ulo[0] + uhi[0]) * 0.5, ulo[1], (ulo[2] + uhi[2]) * 0.5];
        let (s, c) = self.settings.yaw.to_radians().sin_cos();
        // Rotation about y: x' = c x + s z, z' = -s x + c z.
        let yaw = [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]];
        let mut out = [[0.0; 4]; 3];
        for r in 0..3 {
            for k in 0..3 {
                out[r][k] = (0..3).map(|j| yaw[r][j] * up[j][k]).sum::<f64>() * scale;
            }
            out[r][3] = self.settings.offset[r] - (0..3).map(|j| yaw[r][j] * base[j]).sum::<f64>() * scale;
        }
        out
    }

    /// The box around the placed model.
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let (lo, hi) = (self.mesh.lo, self.mesh.hi);
        let mut out = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for corner in 0..8 {
            let p = self.place([0, 1, 2].map(|k| if corner >> k & 1 == 0 { lo[k] } else { hi[k] }));
            for k in 0..3 {
                out.0[k] = out.0[k].min(p[k]);
                out.1[k] = out.1[k].max(p[k]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tall_box() -> Reference {
        let mesh = ReferenceMesh { id: 1, vertices: Vec::new(), indices: Vec::new(), lo: [-10.0, -50.0, 0.0], hi: [30.0, 150.0, 20.0] };
        Reference { settings: ReferenceSettings::default(), mesh: Arc::new(mesh) }
    }

    #[test]
    fn the_model_is_scaled_to_its_height_and_stands_on_the_origin() {
        let reference = tall_box();
        let (lo, hi) = reference.bounds();
        assert!((hi[1] - lo[1] - 1.8).abs() < 1e-9, "{lo:?} {hi:?}");
        assert!(lo[1].abs() < 1e-9, "feet on the floor");
        assert!((lo[0] + hi[0]).abs() < 1e-9 && (lo[2] + hi[2]).abs() < 1e-9, "centred");
    }

    #[test]
    fn the_offset_and_the_turn_move_the_model() {
        let mut reference = tall_box();
        reference.settings.offset = [1.0, 2.0, 3.0];
        let (lo, hi) = reference.bounds();
        assert!((lo[1] - 2.0).abs() < 1e-9 && ((lo[0] + hi[0]) * 0.5 - 1.0).abs() < 1e-9 && ((lo[2] + hi[2]) * 0.5 - 3.0).abs() < 1e-9);
        reference.settings.yaw = 90.0;
        let (lo, hi) = reference.bounds();
        // The box was 40 wide and 20 deep: a quarter turn swaps them.
        let scale = 1.8 / 200.0;
        assert!((hi[0] - lo[0] - 20.0 * scale).abs() < 1e-9 && (hi[2] - lo[2] - 40.0 * scale).abs() < 1e-9);
    }

    #[test]
    fn a_z_up_model_in_centimetres_stands_up_at_its_scale() {
        let mut reference = tall_box();
        // The box is 40 (x) by 200 (y) by 20 (z); read with z up it is 20 tall and 200 deep.
        reference.settings.up = UpAxis::PlusZ;
        reference.settings.fit_height = false;
        reference.settings.scale = 0.01;
        let (lo, hi) = reference.bounds();
        let size = [0, 1, 2].map(|k| hi[k] - lo[k]);
        assert!((size[0] - 0.4).abs() < 1e-9 && (size[1] - 0.2).abs() < 1e-9 && (size[2] - 2.0).abs() < 1e-9, "{size:?}");
        assert!(lo[1].abs() < 1e-9 && (lo[0] + hi[0]).abs() < 1e-9 && (lo[2] + hi[2]).abs() < 1e-9, "{lo:?} {hi:?}");
        // Every axis turned up keeps the model the right way round (no mirror) and on the floor.
        for up in UpAxis::ALL {
            reference.settings.up = up;
            let m = reference.model();
            let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
            assert!(det > 0.0, "{up:?}");
            assert!(reference.bounds().0[1].abs() < 1e-9, "{up:?}");
        }
    }

    #[test]
    fn normals_point_out_of_a_single_triangle_by_its_winding() {
        let mesh = Mesh { positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], triangles: vec![[0, 1, 2]], ..Default::default() };
        let reference = ReferenceMesh::from_mesh(&mesh, 7);
        for v in &reference.vertices {
            assert!((v[5] - 1.0).abs() < 1e-6, "{v:?}");
        }
        assert_eq!(reference.triangle_count(), 1);
    }

    #[test]
    fn the_zbrush_reference_loads_when_it_is_there() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("zbrush_reference").join("male_zbrush.obj");
        if !path.exists() {
            return;
        }
        let mesh = ReferenceMesh::load(&path, 1).unwrap();
        assert!(mesh.triangle_count() > 100_000);
        assert!(mesh.vertices.iter().all(|v| v.iter().all(|x| x.is_finite())));
    }
}
