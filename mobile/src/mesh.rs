//! The little of the desktop's `src/mesh.rs` that `composer_reference.rs` uses (the real one brings its own readers).

pub type V3 = [f32; 3];

#[derive(Default)]
pub struct Mesh {
    pub positions: Vec<V3>,
    pub triangles: Vec<[u32; 3]>,
}

impl Mesh {
    /// Axis-aligned bounds of the vertices the triangles use.
    pub fn bounds(&self) -> (V3, V3) {
        let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for p in self.triangles.iter().flatten().map(|&i| self.positions[i as usize]) {
            for a in 0..3 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
        (lo, hi)
    }
}
