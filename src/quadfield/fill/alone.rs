//! One patch filled on its own from the points of its border, the way `fill` and the smoothing after it treat a patch in a
//! whole model (every border point pinned), for the patch bank and Tile Garden tests. The other patches are not there, so
//! `project` cannot look at the patch's own triangles first (`to_patch` in patches.rs does).

use super::*;

pub struct Alone {
    /// The border points first (`border` of them, in side order, corners once), then the patch's own.
    pub points: Vec<V3>,
    pub quads: Vec<[u32; 4]>,
    pub triangles: Vec<[u32; 3]>,
    pub border: usize,
    /// The sides as point ids.
    pub sides: Vec<Vec<u32>>,
    pub way: Option<usize>,
    /// Quads made by the fill, before smoothing and relaxing (the topology does not change after).
    pub before: usize,
    pub seconds: f64,
}

/// `sides`: each side's points, a side's last point being the next side's first and the last side ending where the first
/// began.
#[allow(clippy::too_many_arguments)]
pub fn fill_alone(sides: &[Vec<V3>], whole: bool, tris: f64, project: &(dyn Fn(V3) -> V3 + Sync), normal: &(dyn Fn(V3) -> V3 + Sync), off: &(dyn Fn(V3) -> f64 + Sync), rounds: usize, relax_rounds: usize) -> Alone {
    let started = std::time::Instant::now();
    let mut out = Quads { positions: Vec::new(), quads: Vec::new(), triangles: Vec::new(), tris, ending: false, depth: 0, spans: Vec::new(), owner: Vec::new(), arcs: Vec::new(), lines: Vec::new(), redo: Default::default(), project, normal: Some(normal), whole, tiled: Vec::new(), prefetched: None };
    let mut ids: Vec<Vec<u32>> = Vec::new();
    for side in sides {
        let first = out.positions.len() as u32;
        out.positions.extend(&side[..side.len() - 1]);
        ids.push((first..first + side.len() as u32 - 1).collect());
    }
    for k in 0..ids.len() {
        let next = ids[(k + 1) % ids.len()][0];
        ids[k].push(next);
    }
    let border = out.positions.len();
    out.redo.borders.push(ids.clone());
    let way = out.patch(&ids);
    out.owner.resize(border, usize::MAX);
    out.owner.resize(out.positions.len(), 0);
    out.spans.push((0, out.quads.len(), way));
    let before = out.quads.len();
    let pinned: Vec<bool> = (0..out.positions.len()).map(|i| i < border).collect();
    out.smooth(&pinned, &[], rounds, false, normal, off, &|_| {});
    if relax_rounds > 0 {
        out.relax_patches(&pinned, relax_rounds, normal, off, &|_| {});
    }
    out.straighten(&pinned, if relax_rounds > 0 { 0 } else { 100 }, normal, off, &|_| {});
    Alone { points: out.positions, quads: out.quads, triangles: out.triangles, border, sides: ids, way, before, seconds: started.elapsed().as_secs_f64() }
}
