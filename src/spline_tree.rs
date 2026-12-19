//! The Spline Tree node (Mesh graph): a tree grown from a seed and a preset, as a field. Roots, trunk and branch levels
//! are splines (tubes through control points with their own radius, the SDF Composer's "precise" splines) joined by
//! smooth unions, with bark noise; output 1 is the flow, the length along the tree from its base over the trunk's length
//! (roots negative). Design: `docs/spline-tree-plan.md`.
//!
//! The tree is generated on the CPU and handed to the shader in the parameter buffer (segments, a grid of per-cell
//! segment lists), so changing a setting does not recompile the shader. `Tree::sample` is the same field on the CPU.

use crate::sdf_model::{Segment, bezier_segments, bezier_row, segment_bound, segment_closest};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type V3 = [f64; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TreePreset {
    #[default]
    Custom,
    Ash,
    Aspen,
    Oak,
    Pine,
    Willow,
    Bush,
    Cactus,
    /// Not a tree: vines that climb the Shape input (see `Ivy`).
    Ivy,
}

impl TreePreset {
    /// The trees.
    pub const ALL: [TreePreset; 7] = [TreePreset::Ash, TreePreset::Aspen, TreePreset::Oak, TreePreset::Pine, TreePreset::Willow, TreePreset::Bush, TreePreset::Cactus];
    /// The dropdown: the trees and Ivy.
    pub const MENU: [TreePreset; 8] = [TreePreset::Ash, TreePreset::Aspen, TreePreset::Oak, TreePreset::Pine, TreePreset::Willow, TreePreset::Bush, TreePreset::Cactus, TreePreset::Ivy];

    pub fn name(self) -> &'static str {
        match self {
            TreePreset::Custom => "Custom",
            TreePreset::Ash => "Ash",
            TreePreset::Aspen => "Aspen",
            TreePreset::Oak => "Oak",
            TreePreset::Pine => "Pine",
            TreePreset::Willow => "Willow",
            TreePreset::Bush => "Bush",
            TreePreset::Cactus => "Cactus",
            TreePreset::Ivy => "Ivy",
        }
    }
}

/// One level of the tree: the roots, the trunk or one level of branches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Level {
    /// Branches: children per parent. Roots: how many. Trunk: unused.
    pub count: u32,
    /// Branches: where along the parent the children begin (0..1). Roots: the height on the trunk they leave from.
    pub start: f32,
    /// Trunk: its length (field units before fitting). Branches: a fraction of the parent's length. Roots: of the trunk's.
    pub length: f32,
    pub length_rand: f32,
    /// Trunk: its base radius. Branches: a fraction of the parent's radius where they leave. Roots: of the trunk's.
    pub radius: f32,
    /// Tip radius over base radius.
    pub taper: f32,
    /// Degrees from the parent's direction (roots: below the horizontal; trunk: lean).
    pub angle: f32,
    pub angle_rand: f32,
    /// A random bend at each control point, in degrees.
    pub gnarl: f32,
    /// Control points of each spline.
    pub points: u32,
    /// Bend toward +up per control point (negative: droop, or roots diving).
    pub pull: f32,
    /// Branches: children near the parent's tip are this much shorter (0 none, 1 none at the tip): a pine's cone.
    pub top_short: f32,
    /// Branches: degrees added to `angle` for children at the parent's tip (0 at `start`): flat low limbs, steep high ones.
    pub angle_tip: f32,
    /// Branches: children leaving at the same point, evenly round the parent (2 opposite, 3+ a pine's whorl).
    pub whorl: u32,
}

impl Default for Level {
    fn default() -> Self {
        Level { count: 4, start: 0.3, length: 0.5, length_rand: 0.2, radius: 0.5, taper: 0.3, angle: 45.0, angle_rand: 10.0, gnarl: 10.0, points: 4, pull: 0.0, top_short: 0.3, angle_tip: 0.0, whorl: 1 }
    }
}

/// Ivy: vines instead of a tree. They grow in a box `size` wide and tall (in tree units x, z -1..1, y 0..2, base at y 0):
/// from starts at the foot of the Shape input they climb its surface one stem radius off it, branch sideways and fan out,
/// keep clear of each other, and stop at their length or where the surface ends (an overhang, the top, the box). With no
/// shape they creep over the ground (y 0).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ivy {
    /// Grow ivy instead of the tree.
    pub on: bool,
    /// Stems that start at the foot of the shape.
    pub starts: u32,
    /// Pull up along the surface, per stretch of an eighth of the length (0: no preferred way).
    pub climb: f32,
    /// Random turn in degrees per eighth of the length.
    pub wander: f32,
    /// Side shoots per stem of full length (shorter stems fewer); shoots branch again, up to 5 levels.
    pub branching: f32,
    /// Stem radius at a start (x size); shoots are thinner, down to `twig_radius`.
    pub radius: f32,
    /// Length of a stem from a start (x size).
    pub length: f32,
}

impl Default for Ivy {
    fn default() -> Self {
        Ivy { on: false, starts: 7, climb: 0.6, wander: 45.0, branching: 18.0, radius: 0.012, length: 0.8 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplineTreeParams {
    /// The preset last applied (a label: the settings below are what counts).
    pub preset: TreePreset,
    pub seed: u32,
    /// As on Load SDF: scale the tree so its longest side is `size`, its centre at `offset`. Off: tree units, base at 0.
    pub fit: bool,
    pub size: f32,
    pub offset: [f32; 3],
    /// The tree's up (+Y) along the field's +Z.
    pub z_up: bool,
    /// Width of the smooth join where a branch leaves its parent, as a fraction of the branch's radius.
    pub blend: f32,
    /// Bark noise amplitude, as a fraction of the local radius.
    pub bark: f32,
    /// Bark noise frequency (per tree unit).
    pub bark_scale: f32,
    pub roots: Level,
    pub trunk: Level,
    pub branches: Vec<Level>,
    /// Roots on the Shape input: how much further than their length they keep going down it (x their length).
    pub root_drape: f32,
    /// Roots on the Shape input: strands each splits into (each strand into one fewer).
    pub root_splits: u32,
    /// Roots on the Shape input: + they settle into grooves and hollows, - they run along ridges.
    pub root_grooves: f32,
    /// Branches keep at least this radius (x the tree's longest side) to their tips: thinner twigs only break into dots and pins
    /// in a mesh, or vanish (0.005 holds at Remesh 150k triangles; 0.0025 vanishes even at 600k).
    pub twig_radius: f32,
    /// Grow ivy instead of the tree (the levels above are then unused).
    pub ivy: Ivy,
    /// The Shape input baked around the tree (set by the mesh graph before it compiles; not saved).
    #[serde(skip)]
    pub shape: Option<Shape>,
}

impl Default for SplineTreeParams {
    fn default() -> Self {
        let mut p = SplineTreeParams { preset: TreePreset::Ash, seed: 1, fit: true, size: 0.8, offset: [0.5; 3], z_up: false, blend: 0.5, bark: 0.06, bark_scale: 12.0, roots: Level::default(), trunk: Level::default(), branches: Vec::new(), root_drape: 2.0, root_splits: 3, root_grooves: 0.5, twig_radius: TWIG_RADIUS, ivy: Ivy::default(), shape: None };
        p.apply(TreePreset::Ash);
        p
    }
}

/// The most segments a tree may have; past it no more branches are grown.
pub const MAX_SEGMENTS: usize = 4000;
/// Most branch levels.
pub const MAX_LEVELS: usize = 5;
/// The default thinnest twig (x the tree's longest side).
const TWIG_RADIUS: f32 = 0.005;
/// Ivy's box in tree units (x, z -IVY_BOX/2..IVY_BOX/2, y 0..IVY_BOX): what `size` fits.
const IVY_BOX: f64 = 2.0;
/// A branch's tip radius over its last row's radius.
const TWIG_POINT: f64 = 0.4;
/// Floats in the node's own parameter slot (see `header`).
pub const HEADER: usize = 24;
/// Floats per segment in the parameter buffer: four rows (x, y, z, radius), flow at both ends, the blend, one spare.
const SEG_FLOATS: usize = 20;

fn lv(count: u32, start: f32, length: f32, radius: f32, taper: f32, angle: f32, gnarl: f32, points: u32, pull: f32, top_short: f32) -> Level {
    Level { count, start, length, length_rand: 0.2, radius, taper, angle, angle_rand: 0.2 * angle.abs().min(40.0), gnarl, points, pull, top_short, angle_tip: 0.0, whorl: 1 }
}

impl Level {
    fn tip(self, angle_tip: f32) -> Level {
        Level { angle_tip, ..self }
    }
    fn whorl(self, whorl: u32) -> Level {
        Level { whorl, ..self }
    }
    fn spread(self, angle_rand: f32) -> Level {
        Level { angle_rand, ..self }
    }
}

impl SplineTreeParams {
    /// Overwrites every setting but the seed and the placement with the preset's.
    pub fn apply(&mut self, preset: TreePreset) {
        if preset == TreePreset::Ivy {
            self.preset = preset;
            self.ivy = Ivy { on: true, ..Ivy::default() };
            (self.blend, self.bark, self.bark_scale) = (0.6, 0.05, 30.0);
            return;
        }
        let (roots, trunk, branches, blend, bark): (Level, Level, Vec<Level>, f32, f32) = match preset {
            TreePreset::Custom | TreePreset::Ivy => return,
            TreePreset::Ash => (
                lv(5, 0.05, 0.3, 0.55, 0.1, 25.0, 15.0, 4, -0.05, 0.0),
                lv(1, 0.0, 3.0, 0.13, 0.3, 3.0, 6.0, 6, 0.05, 0.0),
                vec![lv(8, 0.28, 0.85, 0.6, 0.3, 75.0, 12.0, 5, 0.1, 0.6).tip(-40.0).whorl(2), lv(6, 0.2, 0.5, 0.6, 0.3, 40.0, 15.0, 4, 0.05, 0.2), lv(5, 0.3, 0.45, 0.6, 0.35, 40.0, 15.0, 3, 0.03, 0.2), lv(4, 0.3, 0.4, 0.6, 0.4, 35.0, 15.0, 2, 0.0, 0.2)],
                0.5,
                0.06,
            ),
            TreePreset::Aspen => (
                lv(4, 0.05, 0.2, 0.5, 0.1, 25.0, 10.0, 3, -0.05, 0.0),
                lv(1, 0.0, 4.5, 0.085, 0.25, 2.0, 3.0, 7, 0.03, 0.0),
                vec![lv(16, 0.45, 0.5, 0.5, 0.3, 55.0, 12.0, 4, 0.1, 0.6).tip(-20.0), lv(7, 0.2, 0.45, 0.6, 0.35, 40.0, 15.0, 3, 0.05, 0.2), lv(6, 0.3, 0.4, 0.6, 0.4, 40.0, 15.0, 2, 0.03, 0.2)],
                0.5,
                0.04,
            ),
            TreePreset::Oak => (
                lv(6, 0.08, 0.5, 0.6, 0.1, 25.0, 20.0, 4, -0.05, 0.0),
                lv(1, 0.0, 2.1, 0.27, 0.45, 4.0, 10.0, 4, 0.0, 0.0),
                vec![lv(5, 0.72, 1.9, 0.7, 0.3, 90.0, 25.0, 6, 0.02, 0.35).tip(-55.0), lv(6, 0.2, 0.55, 0.6, 0.3, 50.0, 25.0, 4, 0.02, 0.2), lv(5, 0.25, 0.5, 0.6, 0.35, 45.0, 25.0, 3, 0.03, 0.2), lv(5, 0.3, 0.45, 0.6, 0.4, 40.0, 20.0, 2, 0.0, 0.2)],
                0.5,
                0.08,
            ),
            TreePreset::Pine => (
                lv(5, 0.05, 0.25, 0.5, 0.1, 25.0, 10.0, 3, -0.05, 0.0),
                lv(1, 0.0, 5.0, 0.2, 0.15, 4.0, 4.0, 8, 0.0, 0.0),
                vec![lv(20, 0.55, 0.75, 0.4, 0.3, 88.0, 20.0, 5, 0.06, 0.45).tip(-35.0).whorl(4), lv(12, 0.25, 0.28, 0.6, 0.35, 65.0, 10.0, 3, 0.12, 0.3).whorl(2), lv(6, 0.4, 0.45, 0.6, 0.4, 50.0, 15.0, 2, 0.12, 0.0)],
                0.4,
                0.07,
            ),
            TreePreset::Willow => (
                lv(6, 0.08, 0.8, 0.7, 0.09, 30.0, 12.0, 5, -0.08, 0.0),
                lv(1, 0.0, 1.3, 0.18, 0.5, 3.0, 8.0, 4, 0.0, 0.0),
                vec![lv(5, 0.8, 2.0, 0.75, 0.4, 35.0, 15.0, 5, 0.05, 0.0), lv(6, 0.3, 0.5, 0.6, 0.4, 45.0, 12.0, 4, 0.0, 0.2), lv(8, 0.2, 0.9, 0.5, 0.4, 70.0, 6.0, 7, -0.5, 0.0)],
                0.6,
                0.05,
            ),
            TreePreset::Bush => (
                lv(0, 0.0, 0.2, 0.5, 0.1, 25.0, 10.0, 3, 0.0, 0.0),
                lv(1, 0.0, 0.1, 0.05, 0.8, 0.0, 5.0, 3, 0.0, 0.0),
                vec![lv(28, 0.0, 15.0, 0.6, 0.3, 40.0, 15.0, 5, -0.05, 0.0).spread(25.0), lv(6, 0.3, 0.4, 0.6, 0.4, 40.0, 20.0, 3, 0.04, 0.2), lv(5, 0.3, 0.4, 0.6, 0.4, 40.0, 20.0, 2, 0.02, 0.2)],
                0.6,
                0.05,
            ),
            TreePreset::Cactus => (
                lv(0, 0.0, 0.2, 0.5, 0.1, 25.0, 10.0, 3, 0.0, 0.0),
                lv(1, 0.0, 4.0, 0.15, 0.85, 1.0, 3.0, 5, 0.0, 0.0),
                vec![lv(4, 0.12, 0.55, 0.7, 0.85, 90.0, 2.0, 7, 0.6, 0.3)],
                0.8,
                0.03,
            ),
        };
        let fixed = |mut l: Level| {
            l.length_rand = if preset == TreePreset::Cactus { 0.1 } else { l.length_rand };
            l
        };
        self.preset = preset;
        self.ivy.on = false;
        self.roots = fixed(roots);
        self.trunk = fixed(trunk);
        self.branches = branches.into_iter().map(fixed).collect();
        self.blend = blend;
        self.bark = bark;
        self.bark_scale = if preset == TreePreset::Cactus { 6.0 } else { 12.0 };
    }

    /// The tree these settings grow (cached: the shader compiler, the bounds and the view all ask).
    pub fn tree(&self) -> Arc<Tree> {
        static CACHE: Mutex<Option<HashMap<String, Arc<Tree>>>> = Mutex::new(None);
        // Placement does not change the tree.
        let mut key = serde_json::to_string(&SplineTreeParams { fit: true, size: 0.0, offset: [0.0; 3], z_up: false, ..self.clone() }).unwrap_or_default();
        if let Some(s) = &self.shape {
            key += &format!("shape {:x}", s.0.key);
        }
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let map = cache.get_or_insert_with(HashMap::new);
        if let Some(t) = map.get(&key) {
            return t.clone();
        }
        let t = Arc::new(grow(self));
        if map.len() > 32 {
            map.clear();
        }
        map.insert(key, t.clone());
        t
    }

    /// Offset (3), field units per tree unit, the tree point that lands on the offset (3): as `LoadSdfParams::shader_params`.
    /// Fitted to the tree without its shape, so wrapping the roots does not move or rescale the tree.
    fn placement(&self) -> [f32; 7] {
        if self.fit && self.ivy.on {
            [self.offset[0], self.offset[1], self.offset[2], self.size / IVY_BOX as f32, 0.0, 0.5 * IVY_BOX as f32, 0.0]
        } else if self.fit {
            let tree = if self.shape.is_some() { SplineTreeParams { shape: None, ..self.clone() }.tree() } else { self.tree() };
            let (lo, hi) = (tree.lo, tree.hi);
            let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(1e-9);
            let c = [0, 1, 2].map(|a| ((lo[a] + hi[a]) * 0.5) as f32);
            [self.offset[0], self.offset[1], self.offset[2], (self.size as f64 / longest) as f32, c[0], c[1], c[2]]
        } else {
            [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]
        }
    }

    /// The box the tree fills in the field (after fitting).
    pub fn field_bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let tree = self.tree();
        if tree.segs.is_empty() {
            return None;
        }
        let [ox, oy, oz, scale, cx, cy, cz] = self.placement();
        let (offset, center) = ([ox, oy, oz], [cx, cy, cz]);
        let (mut a, mut b) = ([f32::MAX; 3], [f32::MIN; 3]);
        for corner in 0..8 {
            let p = [0, 1, 2].map(|k| (if corner >> k & 1 == 0 { tree.lo[k] } else { tree.hi[k] } as f32 - center[k]) * scale);
            let rel = if self.z_up { [p[0], -p[2], p[1]] } else { p };
            for k in 0..3 {
                a[k] = a[k].min(offset[k] + rel[k]);
                b[k] = b[k].max(offset[k] + rel[k]);
            }
        }
        Some((a, b))
    }

    /// The node's header in its parameter slot, given where its data starts in the parameter buffer (`data_at`), and the
    /// data to append there (see `wgsl` for the layout).
    pub fn header_and_data(&self, data_at: usize) -> ([f32; HEADER], Vec<f32>) {
        let tree = self.tree();
        let mut h = [0.0f32; HEADER];
        h[..7].copy_from_slice(&self.placement());
        h[7] = if self.z_up { 1.0 } else { 0.0 };
        h[8] = self.bark;
        h[9] = self.bark_scale;
        h[10] = (self.seed % (1 << 20)) as f32;
        let mut data = Vec::with_capacity(tree.segs.len() * SEG_FLOATS + tree.grid.cells.len() * 2 + tree.grid.list.len());
        for s in &tree.segs {
            data.extend(s.rows.iter().flatten().map(|v| *v as f32));
            data.extend([s.flow[0] as f32, s.flow[1] as f32, s.k as f32, 0.0]);
        }
        let cells_at = data_at + data.len();
        data.extend(tree.grid.cells.iter().flatten());
        let list_at = data_at + data.len();
        data.extend(&tree.grid.list);
        h[11] = data_at as f32;
        h[12] = cells_at as f32;
        h[13] = list_at as f32;
        h[14..17].copy_from_slice(&tree.grid.lo.map(|v| v as f32));
        h[17] = tree.grid.cell as f32;
        h[18..21].copy_from_slice(&tree.grid.dims.map(|v| v as f32));
        h[21] = tree.segs.len() as f32;
        h[22] = tree.margin as f32;
        (h, data)
    }

    /// Field units per tree unit.
    pub fn scale(&self) -> f32 {
        self.placement()[3]
    }

    /// A tree point (tree units) in the field.
    pub fn to_field(&self, q: V3) -> [f32; 3] {
        let [ox, oy, oz, s, cx, cy, cz] = self.placement();
        let p = [(q[0] as f32 - cx) * s, (q[1] as f32 - cy) * s, (q[2] as f32 - cz) * s];
        let rel = if self.z_up { [p[0], -p[2], p[1]] } else { p };
        [ox + rel[0], oy + rel[1], oz + rel[2]]
    }

    /// Where the Shape input is baked (tree units, about `points` points, x fastest): round the trunk as far as the roots
    /// reach, and from a tree's height below the base to half one above, so the base can find the surface under it.
    /// Returns the grid's corner, cell and points per side, and the points in field units.
    /// Ivy: its box, a little larger.
    pub fn shape_points(&self, points: f64) -> (V3, f64, [usize; 3], Vec<[f32; 3]>) {
        let (lo, hi) = if self.ivy.on {
            let (h, m) = (0.5 * IVY_BOX, 0.025 * IVY_BOX);
            ([-h - m, -m, -h - m], [h + m, IVY_BOX + m, h + m])
        } else {
            let tree = SplineTreeParams { shape: None, ..self.clone() }.tree();
            let trunk_r = self.trunk.radius.max(1e-4) as f64;
            let reach = (self.roots.length * self.trunk.length * (1.0 + self.roots.length_rand)) as f64 + 3.0 * trunk_r;
            let height = (tree.hi[1] - tree.lo[1]).max(self.trunk.length as f64);
            ([-reach, -height - reach, -reach], [reach, 0.5 * height, reach])
        };
        let ext = [0, 1, 2].map(|a| hi[a] - lo[a]);
        let cell = (ext.iter().product::<f64>() / points.max(8.0)).cbrt();
        let dims = ext.map(|e| (e / cell).ceil() as usize + 1);
        let mut pts = Vec::with_capacity(dims.iter().product());
        for z in 0..dims[2] {
            for y in 0..dims[1] {
                for x in 0..dims[0] {
                    pts.push(self.to_field([lo[0] + x as f64 * cell, lo[1] + y as f64 * cell, lo[2] + z as f64 * cell]));
                }
            }
        }
        (lo, cell, dims, pts)
    }
}

// ---- the shape input ------------------------------------------------------------------------------------------------

/// The Shape input's distance on a grid in tree units (x fastest), read with trilinear interpolation.
pub struct ShapeGrid {
    pub lo: V3,
    pub cell: f64,
    pub dims: [usize; 3],
    pub d: Vec<f32>,
    /// A hash of all of it: the tree cache's key.
    key: u64,
}

/// The baked shape on a tree's settings: compared by its hash.
#[derive(Clone)]
pub struct Shape(pub Arc<ShapeGrid>);

impl Shape {
    pub fn new(lo: V3, cell: f64, dims: [usize; 3], d: Vec<f32>) -> Shape {
        assert_eq!(d.len(), dims[0] * dims[1] * dims[2]);
        let mut key = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |v: u64| key = (key ^ v).wrapping_mul(0x100_0000_01b3);
        lo.iter().chain([&cell]).for_each(|v| mix(v.to_bits()));
        dims.iter().for_each(|v| mix(*v as u64));
        d.iter().for_each(|v| mix(v.to_bits() as u64));
        Shape(Arc::new(ShapeGrid { lo, cell, dims, d, key }))
    }
}

impl PartialEq for Shape {
    fn eq(&self, other: &Shape) -> bool {
        self.0.key == other.0.key
    }
}

impl std::fmt::Debug for Shape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Shape({:?} points, {:x})", self.0.dims, self.0.key)
    }
}

impl ShapeGrid {
    /// The distance at `p`; infinite outside the grid (no shape there).
    pub fn distance(&self, p: V3) -> f64 {
        let g = [0, 1, 2].map(|a| (p[a] - self.lo[a]) / self.cell);
        if (0..3).any(|a| !(g[a] >= 0.0 && g[a] <= (self.dims[a] - 1) as f64)) {
            return f64::INFINITY;
        }
        let i = [0, 1, 2].map(|a| (g[a].floor() as usize).min(self.dims[a].saturating_sub(2)));
        let f = [0, 1, 2].map(|a| g[a] - i[a] as f64);
        let at = |x: usize, y: usize, z: usize| self.d[(i[0] + x) + self.dims[0] * ((i[1] + y) + self.dims[1] * (i[2] + z))] as f64;
        let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
        let x00 = lerp(at(0, 0, 0), at(1, 0, 0), f[0]);
        let x10 = lerp(at(0, 1, 0), at(1, 1, 0), f[0]);
        let x01 = lerp(at(0, 0, 1), at(1, 0, 1), f[0]);
        let x11 = lerp(at(0, 1, 1), at(1, 1, 1), f[0]);
        lerp(lerp(x00, x10, f[1]), lerp(x01, x11, f[1]), f[2])
    }

    /// The unit gradient at `p` (central differences over half a cell); up where it cannot be read.
    pub fn gradient(&self, p: V3) -> V3 {
        let e = 0.5 * self.cell;
        let g = [0, 1, 2].map(|a| {
            let mut q = p;
            q[a] += e;
            let hi = self.distance(q);
            q[a] -= 2.0 * e;
            hi - self.distance(q)
        });
        if g.iter().any(|v| !v.is_finite()) || len(g) < 1e-12 { [0.0, 1.0, 0.0] } else { norm(g) }
    }

    /// The highest surface in the column at (x, z): where the shape is first entered going down from the grid's top.
    /// shortcut: a column already inside at the grid's top has no surface (the base stays), fine while the box is tall.
    fn top(&self, x: f64, z: f64) -> Option<f64> {
        let top = self.lo[1] + (self.dims[1] - 1) as f64 * self.cell;
        let step = 0.5 * self.cell;
        let (mut y, mut above) = (top, self.distance([x, top, z]));
        if !(above > 0.0) {
            return None;
        }
        while y - step >= self.lo[1] {
            let d = self.distance([x, y - step, z]);
            if d <= 0.0 {
                return Some(y - step * above / (above - d).max(1e-12));
            }
            (y, above) = (y - step, d);
        }
        None
    }
}

/// How roots behave on the Shape input (settings of the tree).
struct Wrap {
    /// How much further than its length a root keeps going while it is on the shape (x its length).
    drape: f64,
    /// Steering by the surface's curvature: + into grooves and hollows, - along ridges.
    grooves: f64,
    /// Roots and strands end where they get thinner than this (thinner ones only break up in a mesh).
    floor: f64,
    /// Ivy: pulled up the surface this much per `piece` instead of downhill, and it clings: it ends where it would leave
    /// the surface, under an overhang, and on a top (a face up after it has climbed a steep one). None: a root.
    climb: Option<f64>,
    /// The stretch gnarl and climb are per (0: `length` over the level's points less one).
    piece: f64,
}

/// Ivy stems already grown, to keep new ones clear of them: (point, radius, stem) in cells.
struct Avoid {
    cell: f64,
    map: HashMap<[i64; 3], Vec<(V3, f64, u32)>>,
}

impl Avoid {
    fn key(&self, p: V3) -> [i64; 3] {
        p.map(|v| (v / self.cell).floor() as i64)
    }
    fn add(&mut self, p: V3, r: f64, stem: u32) {
        let k = self.key(p);
        self.map.entry(k).or_default().push((p, r, stem));
    }
    /// Near `p` (a tube of radius `r`), stems but `own` and `parent` round the fork (within `fork.1` of `fork.0`): the clearance to the nearest (between the tubes' surfaces), and
    /// the way out from those within `clear` of it (unit, or zero), weighted the more the closer.
    fn near(&self, p: V3, r: f64, clear: f64, own: u32, parent: u32, fork: (V3, f64)) -> (f64, V3) {
        let (mut nearest, mut push) = (f64::INFINITY, [0.0; 3]);
        let k = self.key(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(list) = self.map.get(&[k[0] + dx, k[1] + dy, k[2] + dz]) else { continue };
                    for &(q, rq, stem) in list {
                        if stem == own || (stem == parent && len(sub(q, fork.0)) < fork.1) {
                            continue;
                        }
                        let away = sub(p, q);
                        let gap = len(away) - r - rq;
                        nearest = nearest.min(gap);
                        if gap < clear {
                            push = add(push, scale(norm(away), 1.0 - gap.max(0.0) / clear));
                        }
                    }
                }
            }
        }
        (nearest, if len(push) > 1e-9 { norm(push) } else { push })
    }
}

/// One walk over the shape in small steps: near it the root moves along the surface (its heading made tangent, pulled
/// downhill, steered by curvature) and is put back `radius` off it after each step, so it drapes over edges and into
/// hollows; where the surface faces down it lets go and hangs; away from it, gnarl and pull as `grow_spline` (no floor:
/// the shape is the ground). Stops at `length` off the shape, at `length` x (1 + drape) on it.
/// Returns the points with their heading and the radius used, and the length walked.
#[allow(clippy::too_many_arguments)]
/// Ivy (`avoid`: the stems grown, this stem's number and its parent's) steers clear of other stems and ends where it would
/// touch one (its parent only past the fork).
fn walk(rng: &mut Rng, level: &Level, shape: &ShapeGrid, w: &Wrap, start: V3, dir: V3, length: f64, radius: &dyn Fn(f64) -> f64, avoid: Option<(&Avoid, u32, u32)>) -> (Vec<(V3, V3, f64)>, f64) {
    // The bends of `grow_spline` are per control point: spread over the small steps so the root wanders as much.
    let piece = if w.piece > 0.0 { w.piece } else { length / (level.points.clamp(2, 12) - 1) as f64 };
    let (mut p, mut d) = (start, norm(dir));
    let mut path = vec![(p, d, radius(0.0))];
    let mut walked = 0.0;
    let most = length * (1.0 + w.drape.max(0.0));
    // How far the root has turned round the surface's normal lately (radians, fading over a quarter of its length).
    let mut winding = 0.0f64;
    let mut normal = [0.0, 1.0, 0.0];
    // Ivy: whether it has been on a steep face (so a face up is a top, not the ground it started on).
    let mut climbed = false;
    loop {
        if radius(walked) < w.floor {
            break;
        }
        let r = radius(walked).max(0.5 * shape.cell);
        let step = (0.5 * r).max(0.25 * shape.cell);
        let before = d;
        let (u, v) = basis(d);
        let phi = std::f64::consts::PI * rng.signed();
        let bend = (level.gnarl as f64).to_radians() * (step / piece).sqrt() * rng.signed().abs();
        d = norm(add(scale(d, bend.cos()), scale(add(scale(u, phi.cos()), scale(v, phi.sin())), bend.sin())));
        let s = shape.distance(p);
        // Past the baked grid the shape is unknown: the root ends there.
        if !s.is_finite() {
            break;
        }
        let capture = r + (3.0 * r).max(2.0 * shape.cell);
        let mut on = false;
        if s < capture {
            let n = shape.gradient(p);
            normal = n;
            climbed |= n[1] < 0.5;
            if w.climb.is_some() && (n[1] <= -0.5 || (climbed && n[1] > 0.9)) {
                break;
            }
            if n[1] > -0.5 {
                on = true;
                let tangent = |a: V3| sub(a, scale(n, a[0] * n[0] + a[1] * n[1] + a[2] * n[2]));
                if let Some(climb) = w.climb {
                    let (t, up) = (tangent(d), tangent([0.0, 1.0, 0.0]));
                    let t = if len(t) > 1e-6 { norm(t) } else if len(up) > 1e-6 { norm(up) } else { basis(n).0 };
                    d = norm(add(t, scale(up, climb * step / piece)));
                    if let Some((a, own, parent)) = avoid {
                        // Clear of other stems by two of its widths (ivy stems run 3 to 5 widths apart); of its parent only
                        // past the fork (pushed off it at once, a shoot would leave at right angles). It ends where it
                        // touches any (its parent too, but round the fork).
                        let (_, push) = a.near(p, r, 4.0 * r, own, if walked < 12.0 * r { parent } else { own }, (start, f64::INFINITY));
                        d = norm(add(d, scale(tangent(push), 0.5)));
                    }
                } else {
                    let (t, down) = (tangent(d), tangent([0.0, -1.0, 0.0]));
                    let t = if len(t) > 1e-6 { norm(t) } else { down };
                    d = norm(add(t, scale(down, 0.6)));
                }
                // Curvature: toward the side where the surface falls away from the root's height (a groove's edge, a
                // hollow; inside a groove both walls are near, so it stays at the bottom), or away from it (- : ridges).
                if w.grooves != 0.0 {
                    let side = norm(cross(n, d));
                    let o = (3.0 * r).max(2.0 * shape.cell);
                    let (a, b) = (shape.distance(add(p, scale(side, o))), shape.distance(sub(p, scale(side, o))));
                    if a.is_finite() && b.is_finite() {
                        d = norm(tangent(add(d, scale(side, 1.5 * w.grooves * (a - b) / (2.0 * o)))));
                    }
                }
            } else {
                // Under an overhang: hang.
                d = norm(add(scale(d, 0.2), [0.0, -1.0, 0.0]));
            }
        } else if w.climb.is_some() {
            // Ivy does not cross open air.
            break;
        } else {
            d = norm(add(d, [0.0, level.pull as f64 * step / piece, 0.0]));
        }
        // No bend tighter than 3 radii (a root does not curl into a hook).
        let most_turn = step / (3.0 * r);
        let cos = (d[0] * before[0] + d[1] * before[1] + d[2] * before[2]).clamp(-1.0, 1.0);
        if cos.acos() > most_turn {
            let across = sub(d, scale(before, cos));
            if len(across) > 1e-9 {
                d = add(scale(before, most_turn.cos()), scale(norm(across), most_turn.sin()));
            }
        }
        // A root that keeps turning one way (circling a hollow, curling into a spiral) ends after half a turn.
        // (Ivy: after a third of a turn: its shoots do not curl into hooks.)
        if winding.abs() > if w.climb.is_some() { std::f64::consts::FRAC_PI_3 } else { std::f64::consts::PI } || walked >= if on { most } else { length } {
            break;
        }
        let from = p;
        p = add(p, scale(d, step));
        // Back to one radius off the surface (or out of it, when free).
        for _ in 0..3 {
            let s = shape.distance(p);
            if !s.is_finite() || (!on && s >= r) {
                break;
            }
            p = sub(p, scale(shape.gradient(p), s - r));
        }
        // The heading leans halfway to where the root really went (putting it back on the surface turns it, round a
        // hollow too; all the way would pass the surface's small bumps on as wiggles).
        if len(sub(p, from)) > 1e-9 {
            d = norm(add(d, norm(sub(p, from))));
        }
        // Turning round the normal, the way it really went.
        let tangent = |a: V3| norm(sub(a, scale(normal, a[0] * normal[0] + a[1] * normal[1] + a[2] * normal[2])));
        let (t0, t1) = (tangent(before), tangent(d));
        let turn = (t0[0] * t1[0] + t0[1] * t1[1] + t0[2] * t1[2]).clamp(-1.0, 1.0).acos();
        let c = cross(t0, t1);
        let sign = if c[0] * normal[0] + c[1] * normal[1] + c[2] * normal[2] >= 0.0 { 1.0 } else { -1.0 };
        winding = winding * (-step / (0.25 * length)).exp() + if on { sign * turn } else { 0.0 };
        // Ivy ends where it would touch another stem.
        if let Some((a, own, parent)) = avoid
            && a.near(p, r, 0.0, own, parent, (start, 6.0 * r)).0 < 0.0
        {
            break;
        }
        walked += step;
        path.push((p, d, radius(walked)));
        // A root circling in a hollow (it got nowhere over its last 48 steps) ends there.
        if path.len() > 48 && len(sub(p, path[path.len() - 49].0)) < 12.0 * step {
            break;
        }
    }
    (path, walked)
}

/// A root over the shape and the strands it splits into, appended to `out` (each with its base radius). The root tapers
/// over the length it really walks (walked twice: once to find it).
#[allow(clippy::too_many_arguments)]
fn wrap_root(rng: &mut Rng, level: &Level, shape: &ShapeGrid, w: &Wrap, start: V3, dir: V3, length: f64, r0: f64, flow0: f64, flow_rate: f64, splits: u32, out: &mut Vec<(Branch, f64)>) {
    let taper = level.taper as f64;
    let mut first = rng.clone();
    let most = length * (1.0 + w.drape.max(0.0));
    let (_, walked) = walk(&mut first, level, shape, w, start, dir, length, &|x| r0 * (1.0 + (taper - 1.0) * (x / most).clamp(0.0, 1.0)), None);
    let total = walked.max(1e-9);
    let (path, _) = walk(rng, level, shape, w, start, dir, length, &|x| r0 * (1.0 + (taper - 1.0) * (x / total).clamp(0.0, 1.0)), None);
    let (branch, arcs) = path_rows(&path, start, dir, r0, 0.1 * total, shape.cell, None, flow0, flow_rate);
    out.push((branch, r0));
    // Strands: they leave along the way, turned to either side round the surface's normal, and wrap as their parent.
    for j in 0..splits {
        let f = 0.15 + 0.7 * (j as f64 + 0.5 + 0.4 * rng.signed()) / splits as f64;
        let k = ((f * (path.len() - 1) as f64) as usize).min(path.len() - 1);
        let (at, heading, r_at) = path[k];
        let child_r = 0.6 * r_at;
        if child_r < (0.35 * shape.cell).max(2.0 * w.floor) {
            continue;
        }
        let n = shape.gradient(at);
        let turn = (if j % 2 == 0 { 1.0 } else { -1.0 }) * (30.0 + 15.0 * rng.signed().abs()).to_radians();
        let side = norm(cross(n, heading));
        let child_dir = add(scale(heading, turn.cos()), scale(side, turn.sin()));
        let mut child_rng = Rng::new(&[rng.next(), j as u64]);
        let child_len = 0.8 * (total - arcs[k]).max(0.0) / (1.0 + w.drape.max(0.0)) + 0.5 * length;
        wrap_root(&mut child_rng, level, shape, w, at, child_dir, child_len, child_r, flow0 + flow_rate * arcs[k], flow_rate, splits - 1, out);
    }
}

/// A walked path as a spline's control rows: a point where it has turned 15 degrees since the last one kept, or gone
/// `spacing`, or (`tol`) where the next point would take a path point between further than `tol` off the straight line
/// (round a box's edge, a chord would cut into it). Also the length walked to each path point.
#[allow(clippy::too_many_arguments)]
fn path_rows(path: &[(V3, V3, f64)], start: V3, dir: V3, r0: f64, spacing: f64, cell: f64, tol: Option<f64>, flow0: f64, flow_rate: f64) -> (Branch, Vec<f64>) {
    let mut rows = vec![[start[0], start[1], start[2], r0]];
    let mut flow = vec![flow0];
    let mut arcs = vec![0.0];
    let (mut arc, mut kept_arc, mut kept_dir) = (0.0, 0.0, norm(dir));
    let mut kept_i = 0;
    let off = |a: V3, c: V3, q: V3| {
        let (ac, aq) = (sub(c, a), sub(q, a));
        let t = ((ac[0] * aq[0] + ac[1] * aq[1] + ac[2] * aq[2]) / (ac[0] * ac[0] + ac[1] * ac[1] + ac[2] * ac[2]).max(1e-18)).clamp(0.0, 1.0);
        len(sub(aq, scale(ac, t)))
    };
    for i in 1..path.len() {
        let (a, b) = (path[i - 1].0, path[i].0);
        arc += len(sub(b, a));
        arcs.push(arc);
        let last = rows[rows.len() - 1];
        let heading = norm(sub(b, [last[0], last[1], last[2]]));
        let turned = (heading[0] * kept_dir[0] + heading[1] * kept_dir[1] + heading[2] * kept_dir[2]) < 15f64.to_radians().cos();
        let bent = tol.is_some_and(|tol| i + 1 < path.len() && (kept_i + 1..=i).any(|k| off([last[0], last[1], last[2]], path[i + 1].0, path[k].0) > tol));
        if i + 1 == path.len() || arc - kept_arc >= spacing || (turned && tol.is_none() && arc - kept_arc > 2.0 * cell) || bent {
            rows.push([b[0], b[1], b[2], path[i].2]);
            flow.push(flow0 + flow_rate * arc);
            (kept_arc, kept_dir, kept_i) = (arc, heading, i);
        }
    }
    let blen = rows.windows(2).map(|w| len(sub([w[1][0], w[1][1], w[1][2]], [w[0][0], w[0][1], w[0][2]]))).sum::<f64>().max(1e-9);
    (Branch { rows, flow, length: blen }, arcs)
}

// ---- growing -------------------------------------------------------------------------------------------------------

/// splitmix64.
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(key: &[u64]) -> Rng {
        let mut r = Rng(0x2545_F491_4F6C_DD1D);
        for k in key {
            r.0 ^= k.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            r.next();
        }
        r
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in -1..1.
    fn signed(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn len(a: V3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}
fn norm(a: V3) -> V3 {
    scale(a, 1.0 / len(a).max(1e-12))
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
/// Two unit vectors at right angles to `d` (unit) and each other.
fn basis(d: V3) -> (V3, V3) {
    let helper = if d[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let u = norm(cross(helper, d));
    (u, cross(d, u))
}

/// One spline as grown: control rows (x, y, z, radius) and the flow at each.
struct Branch {
    rows: Vec<[f64; 4]>,
    flow: Vec<f64>,
    length: f64,
}

impl Branch {
    /// Position, unit direction, radius and flow at fraction `f` of the length along the control polyline.
    fn at(&self, f: f64) -> (V3, V3, f64, f64) {
        let want = f.clamp(0.0, 1.0) * self.length;
        let mut walked = 0.0;
        for w in 0..self.rows.len() - 1 {
            let (a, b) = (self.rows[w], self.rows[w + 1]);
            let piece = len(sub([b[0], b[1], b[2]], [a[0], a[1], a[2]]));
            if walked + piece >= want || w + 2 == self.rows.len() {
                let t = ((want - walked) / piece.max(1e-12)).clamp(0.0, 1.0);
                let p = [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t);
                let d = norm(sub([b[0], b[1], b[2]], [a[0], a[1], a[2]]));
                return (p, d, a[3] + (b[3] - a[3]) * t, self.flow[w] + (self.flow[w + 1] - self.flow[w]) * t);
            }
            walked += piece;
        }
        unreachable!()
    }
}

/// A spline from `start` along `dir`: `level.points` rows, each step bent by gnarl and pull; the radius tapers from `r0`.
/// The flow starts at `flow0` and changes by `flow_rate` per unit of length. `floor`: rows stay above this height.
#[allow(clippy::too_many_arguments)]
fn grow_spline(rng: &mut Rng, level: &Level, start: V3, dir: V3, length: f64, r0: f64, flow0: f64, flow_rate: f64, floor: Option<f64>) -> Branch {
    let n = level.points.clamp(2, 12) as usize;
    let step = length / (n - 1) as f64;
    let (mut p, mut d) = (start, norm(dir));
    let mut rows = vec![[p[0], p[1], p[2], r0]];
    let mut flow = vec![flow0];
    let mut walked = 0.0;
    for k in 1..n {
        let (u, v) = basis(d);
        let phi = std::f64::consts::PI * rng.signed();
        let bend = (level.gnarl as f64).to_radians() * rng.signed().abs();
        let axis = add(scale(u, phi.cos()), scale(v, phi.sin()));
        d = norm(add(scale(d, bend.cos()), scale(axis, bend.sin())));
        d = norm(add(d, [0.0, level.pull as f64, 0.0]));
        p = add(p, scale(d, step));
        if let Some(y) = floor {
            p[1] = p[1].max(y);
        }
        walked += step;
        let t = k as f64 / (n - 1) as f64;
        rows.push([p[0], p[1], p[2], r0 * (1.0 + (level.taper as f64 - 1.0) * t)]);
        flow.push(flow0 + flow_rate * walked);
    }
    let length = rows.windows(2).map(|w| len(sub([w[1][0], w[1][1], w[1][2]], [w[0][0], w[0][1], w[0][2]]))).sum::<f64>().max(1e-9);
    Branch { rows, flow, length }
}

/// One spline segment as the field uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub rows: Segment,
    /// Flow at t = 0 and t = 1.
    pub flow: [f64; 2],
    /// Smooth-union width with what came before (0: a plain union, for a spline's later segments).
    pub k: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub lo: V3,
    pub cell: f64,
    pub dims: [usize; 3],
    /// Per cell: (start in `list`, count); a cell with count 0 holds a lower bound of the field instead of a start.
    pub cells: Vec<[f32; 2]>,
    pub list: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct Tree {
    pub segs: Vec<Seg>,
    /// The box round every segment, the blends and the bark.
    pub lo: V3,
    pub hi: V3,
    pub grid: Grid,
    /// The largest blend.
    pub kmax: f64,
    /// The largest bark amplitude (bark x the largest radius).
    pub bark_max: f64,
    /// How far every tube is inside the box at least.
    pub margin: f64,
}

/// The tree of `p`: roots, trunk and branch levels as segments in that order (each level after its parents), and its grid.
pub fn grow(p: &SplineTreeParams) -> Tree {
    if p.ivy.on {
        return finish(p, grow_ivy(p, p.twig_radius.max(0.0) as f64 * IVY_BOX), true);
    }
    // The thinnest twig is a fraction of the tree's size (its longest side; a mesh's cells follow it), known once it is
    // grown without that floor.
    let rough = grow_with(&SplineTreeParams { shape: None, ..p.clone() }, 0.0);
    let size = (0..3).map(|a| rough.hi[a] - rough.lo[a]).fold(0.0, f64::max);
    grow_with(p, p.twig_radius.max(0.0) as f64 * size)
}

fn grow_with(p: &SplineTreeParams, floor: f64) -> Tree {
    let trunk_len = (p.trunk.length as f64).max(1e-3);
    let rate = 1.0 / trunk_len;
    let mut branches: Vec<(Branch, f64)> = Vec::new();
    // Trunk.
    let mut rng = Rng::new(&[p.seed as u64, 0, 0, 0]);
    let lean = (p.trunk.angle as f64 + p.trunk.angle_rand as f64 * rng.signed()).to_radians();
    let az = std::f64::consts::PI * rng.signed();
    let dir = [lean.sin() * az.cos(), lean.cos(), lean.sin() * az.sin()];
    // On a shape, the base stands on its surface under the trunk.
    let shape = p.shape.as_ref().map(|s| &*s.0);
    let base = shape.and_then(|s| s.top(0.0, 0.0)).unwrap_or(0.0);
    let trunk = grow_spline(&mut rng, &p.trunk, [0.0, base, 0.0], dir, trunk_len, (p.trunk.radius as f64).max(1e-4), 0.0, rate, None);
    let trunk_r = trunk.rows[0][3];
    // Roots.
    let mut roots = Vec::new();
    let wrap = Wrap { drape: p.root_drape as f64, grooves: p.root_grooves as f64, floor: 0.06 * trunk_r, climb: None, piece: 0.0 };
    for i in 0..p.roots.count.min(64) {
        let mut rng = Rng::new(&[p.seed as u64, 1, 0, i as u64 + 1]);
        let (at, _, r_at, _) = trunk.at(p.roots.start as f64);
        let az = (i as f64 + 0.35 * rng.signed()) * std::f64::consts::TAU / p.roots.count as f64;
        let down = (p.roots.angle as f64 + p.roots.angle_rand as f64 * rng.signed()).to_radians();
        let dir = [down.cos() * az.cos(), -down.sin(), down.cos() * az.sin()];
        let length = p.roots.length as f64 * trunk_len * (1.0 + p.roots.length_rand as f64 * rng.signed());
        let r0 = (p.roots.radius as f64 * trunk_r).min(0.95 * r_at.max(trunk_r));
        let mut wrap_rng = rng.clone();
        let root = grow_spline(&mut rng, &p.roots, at, dir, length.max(1e-3), r0, 0.0, -rate, Some(-0.5 * r0));
        // A root that never comes near the shape is the root without one.
        match shape {
            Some(s) if near_shape(&root, s, r0) => wrap_root(&mut wrap_rng, &p.roots, s, &wrap, at, dir, length.max(1e-3), r0, 0.0, -rate, p.root_splits.min(4), &mut roots),
            _ => roots.push((root, r0)),
        }
    }
    branches.push((trunk, 0.0));
    branches.extend(roots);
    // Branch levels, each grown from the one before (the trunk first).
    let floor = floor.max(1e-4);
    let mut parents: Vec<usize> = vec![0];
    let mut segments = branches.iter().map(|(b, _)| b.rows.len() - 1).sum::<usize>();
    for (li, level) in p.branches.iter().enumerate().take(MAX_LEVELS) {
        let mut next = Vec::new();
        let count = level.count.min(64) as usize;
        let per_child = level.points.clamp(2, 12) as usize - 1;
        let whorl = level.whorl.clamp(1, 12) as usize;
        let nodes = count.div_ceil(whorl).max(1);
        for (pi, &parent) in parents.iter().enumerate() {
            // Near the cap every parent left gets an even share (not the first ones all, the last none).
            let share = (MAX_SEGMENTS.saturating_sub(segments) / per_child) / (parents.len() - pi);
            for j in 0..count.min(share) {
                let mut rng = Rng::new(&[p.seed as u64, li as u64 + 2, pi as u64, j as u64]);
                let start = level.start.clamp(0.0, 1.0) as f64;
                let (node, round) = (j / whorl, j % whorl);
                let along = (node as f64 + 0.5 + 0.3 * rng.signed()) / nodes as f64;
                let f = start + (1.0 - start) * along;
                let (pb, _) = &branches[parent];
                let (at, tangent, r_at, flow_at) = pb.at(f);
                let parent_len = pb.length;
                let (u, v) = basis(tangent);
                let az = node as f64 * 137.5f64.to_radians() + round as f64 * std::f64::consts::TAU / whorl as f64 + 0.3 * rng.signed() + pi as f64 * 1.3;
                let out = add(scale(u, az.cos()), scale(v, az.sin()));
                let a = (level.angle as f64 + level.angle_tip as f64 * along + level.angle_rand as f64 * rng.signed()).to_radians();
                let dir = add(scale(tangent, a.cos()), scale(out, a.sin()));
                let length = level.length as f64 * parent_len * (1.0 + level.length_rand as f64 * rng.signed()) * (1.0 - level.top_short as f64 * f).max(0.05);
                let r0 = (level.radius as f64 * r_at).min(0.9 * r_at).max(floor.min(r_at));
                // A thin twig shorter than a few of its radii is only a pin.
                if length < 6.0 * r0 && r0 < 3.0 * floor {
                    continue;
                }
                let mut b = grow_spline(&mut rng, level, at, dir, length.max(1e-3), r0.max(1e-4), flow_at, rate, None);
                b.rows.iter_mut().for_each(|r| r[3] = r[3].max(floor.min(r0)));
                segments += b.rows.len() - 1;
                branches.push((b, r0));
                next.push(branches.len() - 1);
            }
        }
        parents = next;
    }
    finish(p, branches, false)
}

/// The tree of these splines (each with its base radius; the first the trunk, unless `ivy`): segments, box and grid.
fn finish(p: &SplineTreeParams, branches: Vec<(Branch, f64)>, ivy: bool) -> Tree {
    // Segments: a spline's first joins smoothly, its others by a plain union.
    let mut segs = Vec::new();
    for (i, (b, r0)) in branches.iter().enumerate() {
        let k = if i == 0 { 0.0 } else { p.blend.max(0.0) as f64 * r0 };
        // A root ends in a short point (2.5 tip radii) instead of a blunt round cap. (Not the branches: a twig's tip is
        // under a mesh cell anyway, and the trunk's top would be a spike.)
        let (mut rows, mut flow) = (b.rows.clone(), b.flow.clone());
        let n = rows.len();
        let root = flow[n - 1] < 0.0;
        let (a, z) = (rows[n - 2], rows[n - 1]);
        let piece = len(sub([z[0], z[1], z[2]], [a[0], a[1], a[2]])).max(1e-12);
        let reach = 2.5 * z[3];
        let tip = add([z[0], z[1], z[2]], scale(norm(sub([z[0], z[1], z[2]], [a[0], a[1], a[2]])), reach));
        if root {
            rows.push([tip[0], tip[1], tip[2], 0.0]);
            flow.push(flow[n - 1] + (flow[n - 1] - flow[n - 2]) * reach / piece);
        } else if i > 0 && !ivy && TWIG_POINT < 1.0 {
            // A branch's last segment narrows to a blunt point (no extra segment: twigs are most of them).
            rows[n - 1][3] *= TWIG_POINT;
        }
        for (n, s) in bezier_segments(&rows, false, 1.0).into_iter().enumerate() {
            segs.push(Seg { rows: s, flow: [flow[n], flow[n + 1]], k: if n == 0 { k } else { 0.0 } });
        }
    }
    let kmax = segs.iter().map(|s| s.k).fold(0.0, f64::max);
    let rmax = segs.iter().flat_map(|s| s.rows.iter().map(|r| r[3])).fold(0.0, f64::max);
    let bark_max = p.bark.abs() as f64 * rmax;
    // A margin round the tubes: outside the box the field is the distance to the box plus this (a lower bound), so a
    // small noise added in the graph does not raise a surface at the box's sides.
    let ext = segs.iter().map(|s| { let (c, r) = segment_bound(&s.rows); c[1].abs() + r }).fold(0.0, f64::max);
    let pad = kmax + bark_max + 0.05 * ext + 1e-6;
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for s in &segs {
        let (c, reach) = segment_bound(&s.rows);
        for a in 0..3 {
            lo[a] = lo[a].min(c[a] - reach - pad);
            hi[a] = hi[a].max(c[a] + reach + pad);
        }
    }
    // Nothing grown (ivy with no foot on the shape): a field far off everywhere.
    let pad = if segs.is_empty() { 1e3 } else { pad };
    if segs.is_empty() {
        (lo, hi) = ([0.0; 3], [0.0; 3]);
    }
    let mut tree = Tree { segs, lo, hi, grid: Grid::default(), kmax, bark_max, margin: pad };
    tree.grid = build_grid(&tree, 32);
    tree
}

/// The ground for ivy with no shape: the plane y = 0 on a grid over the ivy's box (trilinear reads a plane exactly).
fn ground() -> ShapeGrid {
    let (h, cell) = (0.5 * IVY_BOX, 0.01 * IVY_BOX);
    let lo = [-h, -0.05 * IVY_BOX, -h];
    let dims = [(2.0 * h / cell) as usize + 1, 11, (2.0 * h / cell) as usize + 1];
    let mut d = Vec::with_capacity(dims.iter().product());
    for _ in 0..dims[2] {
        for y in 0..dims[1] {
            d.extend(std::iter::repeat_n((lo[1] + y as f64 * cell) as f32, dims[0]));
        }
    }
    ShapeGrid { lo, cell, dims, d, key: 0 }
}

/// Where ivy starts: up to `count` points one radius `r` off the shape at its foot (the lowest band of it that is not a
/// top nor an overhang), at least `spacing` apart, in a seeded order; and the way up the surface there.
fn ivy_starts(rng: &mut Rng, shape: &ShapeGrid, count: usize, r: f64, spacing: f64, grounded: bool) -> Vec<(V3, V3)> {
    let h = 0.5 * IVY_BOX;
    let mut found: Vec<(V3, V3, f64)> = Vec::new();
    // Twice: over the whole box to find the foot, then within the foot's band (a wall's foot is a small part of it).
    let mut band = (0.0, IVY_BOX);
    for pass in 0..2 {
    if pass == 1 {
        let Some(low) = found.iter().map(|f| f.2).min_by(f64::total_cmp) else { return Vec::new() };
        band = ((low - 0.02 * IVY_BOX).max(0.0), low + 0.05 * IVY_BOX);
        found.clear();
    }
    for _ in 0..(64 * count).max(512) {
        let mut q = [h * rng.signed(), band.0 + (band.1 - band.0) * (0.5 + 0.5 * rng.signed()), h * rng.signed()];
        if grounded {
            q[1] = r;
        }
        for _ in 0..12 {
            let s = shape.distance(q);
            if !s.is_finite() {
                break;
            }
            q = sub(q, scale(shape.gradient(q), s - r));
        }
        let s = shape.distance(q);
        let n = shape.gradient(q);
        if !((s - r).abs() < 0.1 * r + 0.25 * shape.cell) || n[1] <= -0.5 || q[0].abs() > h || q[2].abs() > h {
            continue;
        }
        // Steep faces first: the foot of a wall, not the ground in front of it.
        found.push((q, n, q[1] + if n[1] > 0.9 && !grounded { IVY_BOX } else { 0.0 }));
    }
    }
    let Some(low) = found.iter().map(|f| f.2).min_by(f64::total_cmp) else { return Vec::new() };
    // Spread evenly: each next start the candidate furthest from those taken (the first a seeded one).
    let foot: Vec<(V3, V3)> = found.into_iter().filter(|f| f.2 < low + 0.1 * IVY_BOX).map(|f| (f.0, f.1)).collect();
    let mut taken: Vec<(V3, V3)> = foot.first().copied().into_iter().collect();
    while taken.len() < count {
        let gap = |q: V3| taken.iter().map(|t| len(sub(t.0, q))).fold(f64::MAX, f64::min);
        let Some(&best) = foot.iter().max_by(|a, b| gap(a.0).total_cmp(&gap(b.0))) else { break };
        if gap(best.0) < spacing {
            break;
        }
        taken.push(best);
    }
    taken
        .into_iter()
        .map(|(q, n)| {
            let up = sub([0.0, 1.0, 0.0], scale(n, n[1]));
            (q, if len(up) > 1e-3 { norm(up) } else { norm(cross(n, [rng.signed(), 0.0, rng.signed()])) })
        })
        .collect()
}

/// Ivy: stems from the starts, then their side shoots level by level (the first shoot of every stem before any second,
/// so the segment cap thins all of them alike), each walked over the shape clear of the stems before it.
fn grow_ivy(p: &SplineTreeParams, floor: f64) -> Vec<(Branch, f64)> {
    let iv = &p.ivy;
    let plane;
    let shape: &ShapeGrid = match &p.shape {
        Some(s) => &s.0,
        None => {
            plane = ground();
            &plane
        }
    };
    let r0 = (iv.radius as f64 * IVY_BOX).max(floor).max(1e-4);
    let length = (iv.length as f64 * IVY_BOX).max(1e-3);
    let rate = 1.0 / length;
    // Wander per eighth of the length.
    let level = Level { gnarl: iv.wander, points: 9, ..Level::default() };
    // Shoots climb half as hard as the stems from the starts, so they fan out into the gaps; all wander alike per length.
    let wrap = |climb: f64| Wrap { drape: 0.0, grooves: 0.0, floor: 0.0, climb: Some(climb), piece: length / 8.0 };
    let mut rng = Rng::new(&[p.seed as u64, 9]);
    let count = iv.starts.min(256) as usize;
    let starts = ivy_starts(&mut rng, shape, count, r0, (IVY_BOX / count.max(1) as f64).max(8.0 * r0), p.shape.is_none());
    // (start, way, length, radius, flow, parent, child index, rng)
    type Shoot = (V3, V3, f64, f64, f64, u32, usize, Rng);
    let mut level_now: Vec<Shoot> = starts.iter().enumerate().map(|(i, &(q, way))| {
        let mut r = Rng::new(&[p.seed as u64, 10, i as u64]);
        let turn = 0.5 * rng.signed();
        let n = shape.gradient(q);
        let side = norm(cross(n, way));
        let way = add(scale(way, turn.cos()), scale(side, turn.sin()));
        let l = length * (1.0 + 0.25 * r.signed());
        (q, norm(way), l, r0, 0.0, u32::MAX, 0, r)
    }).collect();
    // On the ground: starts head out every way.
    if p.shape.is_none() {
        for s in &mut level_now {
            let a = std::f64::consts::PI * s.7.signed();
            s.1 = [a.cos(), 0.0, a.sin()];
        }
    }
    let mut avoid = Avoid { cell: 8.0 * r0, map: HashMap::new() };
    let mut out: Vec<(Branch, f64)> = Vec::new();
    let mut segments = 0usize;
    for _ in 0..=MAX_LEVELS {
        let mut next: Vec<Shoot> = Vec::new();
        for (start, way, l, r_start, flow0, parent, _, mut srng) in std::mem::take(&mut level_now) {
            if segments + 4 > MAX_SEGMENTS {
                break;
            }
            let own = out.len() as u32;
            // Thick at the bases, thinner by the same amount per length everywhere: the thinnest twig a full length out.
            let radius = |x: f64| (r_start - (r0 - floor) * x / length).max(floor);
            let (path, walked) = walk(&mut srng, &level, shape, &wrap(iv.climb as f64 * if parent == u32::MAX { 1.0 } else { 0.5 }), start, way, l, &radius, Some((&avoid, own, parent)));
            if walked < 8.0 * r_start {
                continue;
            }
            for &(q, _, rq) in &path {
                avoid.add(q, rq.max(0.5 * shape.cell), own);
            }
            let (branch, arcs) = path_rows(&path, start, way, r_start, (0.1 * l).min(6.0 * shape.cell), shape.cell, Some(0.3 * r_start), flow0, rate);
            segments += branch.rows.len() - 1;
            // Side shoots: along the stem, to alternate sides at 30 to 60 degrees; the climb turns them up.
            let shoots = (iv.branching.max(0.0) as f64 * l / length + 0.5 * (1.0 + srng.signed())).floor() as usize;
            for j in 0..shoots.min(16) {
                let f = 0.1 + 0.8 * (j as f64 + 0.5 + 0.4 * srng.signed()) / shoots as f64;
                let k = ((f * (path.len() - 1) as f64) as usize).min(path.len() - 1);
                let (at, heading, r_at) = path[k];
                let n = shape.gradient(at);
                // Mostly to the upper side (a shoot off a sideways stem leaves upward), at 30 to 60 degrees.
                let side = norm(cross(n, heading));
                let upper = if side[1] >= 0.0 { 1.0 } else { -1.0 };
                let turn = (if srng.signed() < 0.5 { upper } else { -upper }) * (45.0 + 15.0 * srng.signed()).to_radians();
                let dir = add(scale(heading, turn.cos()), scale(side, turn.sin()));
                let child_len = (0.6 + 0.2 * srng.signed()) * (l - arcs[k]).max(0.4 * l);
                let child = Rng::new(&[srng.next(), j as u64]);
                next.push((at, norm(dir), child_len, (0.75 * r_at).max(floor), flow0 + rate * arcs[k], own, j, child));
            }
            out.push((branch, r_start));
        }
        // Every stem's first shoot before any second one.
        next.sort_by_key(|s| s.6);
        level_now = next;
        if level_now.is_empty() {
            break;
        }
    }
    out
}

/// Whether any point of `b` comes within a few radii of the shape.
fn near_shape(b: &Branch, shape: &ShapeGrid, r0: f64) -> bool {
    let reach = 4.0 * r0 + 2.0 * shape.cell;
    let steps = (b.length / shape.cell).ceil().max(1.0) as usize;
    (0..=steps).any(|i| shape.distance(b.at(i as f64 / steps as f64).0) < reach)
}

// ---- the field -------------------------------------------------------------------------------------------------------

/// The smooth union's weight of the new side (`union_smooth` in sdf_model, with h).
fn union_h(a: f64, b: f64, k: f64) -> (f64, f64) {
    if k <= 0.0 {
        return if a < b { (a, 1.0) } else { (b, 0.0) };
    }
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    (b * (1.0 - h) + a * h - k * h * (1.0 - h), h)
}

/// (distance, flow, radius) of one segment at `p`.
fn seg_sample(s: &Seg, p: V3) -> (f64, f64, f64) {
    let (d, t) = segment_closest(&s.rows, p);
    (d, s.flow[0] + (s.flow[1] - s.flow[0]) * t, bezier_row(&s.rows, t)[3])
}

/// The union, in order, of the segments `ids`: (distance, flow, radius).
fn union_of(tree: &Tree, ids: impl Iterator<Item = usize>, p: V3) -> (f64, f64, f64) {
    let (mut d, mut flow, mut r) = (1e30, 0.0, 0.0);
    for i in ids {
        let s = &tree.segs[i];
        let (a, fa, ra) = seg_sample(s, p);
        let (u, h) = union_h(a, d, s.k);
        d = u;
        flow += (fa - flow) * h;
        r += (ra - r) * h;
    }
    (d, flow, r)
}

fn box_distance(lo: V3, hi: V3, p: V3) -> f64 {
    let q = [0, 1, 2].map(|a| (lo[a] - p[a]).max(p[a] - hi[a]).max(0.0));
    len(q)
}

impl Tree {
    /// The field without bark at `p` (tree units): (distance, flow), through the grid as the shader does.
    pub fn sample(&self, p: V3) -> (f64, f64) {
        let g = &self.grid;
        if self.segs.is_empty() {
            return (1e3, 0.0);
        }
        let c = [0, 1, 2].map(|a| ((p[a] - g.lo[a]) / g.cell).floor());
        if (0..3).any(|a| c[a] < 0.0 || c[a] >= g.dims[a] as f64) {
            let hi = [0, 1, 2].map(|a| g.lo[a] + g.dims[a] as f64 * g.cell);
            return (box_distance(g.lo, hi, p) + self.margin, 0.0);
        }
        let [cell_start, count] = g.cells[c[0] as usize + g.dims[0] * (c[1] as usize + g.dims[1] * c[2] as usize)];
        if count == 0.0 {
            return (cell_start as f64, 0.0);
        }
        let ids = g.list[cell_start as usize..(cell_start + count) as usize].iter().map(|i| *i as usize);
        let (d, flow, _) = union_of(self, ids, p);
        (d, flow)
    }

    /// The same field from every segment, without the grid.
    pub fn brute(&self, p: V3) -> (f64, f64) {
        let (d, flow, _) = union_of(self, 0..self.segs.len(), p);
        (d, flow)
    }
}

/// Lists per cell the segments that can change the union there, in global order. A cell no surface can reach keeps a
/// lower bound of the field instead.
fn build_grid(tree: &Tree, longest_cells: usize) -> Grid {
    use rayon::prelude::*;
    let ext = [0, 1, 2].map(|a| tree.hi[a] - tree.lo[a]);
    let cell = (ext.iter().fold(0.0f64, |m, v| m.max(*v)) / longest_cells as f64).max(1e-9);
    let dims = ext.map(|e| ((e / cell).ceil() as usize).max(1));
    let bounds: Vec<(V3, f64)> = tree.segs.iter().map(|s| segment_bound(&s.rows)).collect();
    // Spheres on the curve (t = 0, 1/2, 1): each lies inside its tube, so its distance is an upper bound of the tube's.
    let probes: Vec<[[f64; 4]; 3]> = tree.segs.iter().map(|s| [s.rows[0], bezier_row(&s.rows, 0.5), s.rows[3]]).collect();
    let half_diagonal = 0.5 * cell * 3f64.sqrt();
    let (kmax, bark) = (tree.kmax, tree.bark_max);
    // The widest blend from each segment on: only a blend at or after a segment can carry its effect into the union (the
    // levels come in order, so a twig's margin is a twig's blend, not the trunk's).
    let mut kafter: Vec<f64> = tree.segs.iter().map(|s| s.k).collect();
    for i in (0..kafter.len().saturating_sub(1)).rev() {
        kafter[i] = kafter[i].max(kafter[i + 1]);
    }
    let lists: Vec<Result<Vec<u32>, f64>> = (0..dims[0] * dims[1] * dims[2])
        .into_par_iter()
        .map(|i| {
            let c = [i % dims[0], i / dims[0] % dims[1], i / (dims[0] * dims[1])];
            let lo = [0, 1, 2].map(|a| tree.lo[a] + c[a] as f64 * cell);
            let hi = lo.map(|v| v + cell);
            let centre = [0, 1, 2].map(|a| lo[a] + 0.5 * cell);
            let upper = probes.iter().flat_map(|ps| ps.iter()).map(|r| len(sub(centre, [r[0], r[1], r[2]])) - r[3].max(0.01)).fold(f64::MAX, f64::min) + half_diagonal;
            let lower: Vec<f64> = bounds.iter().map(|(bc, reach)| box_distance(lo, hi, *bc) - reach).collect();
            let nearest = lower.iter().copied().fold(f64::MAX, f64::min);
            // The union is at least the nearest bound less the most a blend dips, less the bark. Where that is over a
            // cell, the surface is more than a cell away: the bound stands in (meshers only need the field near the
            // surface exact).
            let bound = nearest - 0.25 * kmax - bark;
            if bound > cell {
                return Err(bound);
            }
            Ok(lower.iter().enumerate().filter(|(k, l)| **l < upper + 3.0 * kafter[*k]).map(|(k, _)| k as u32).collect())
        })
        .collect();
    let mut cells = Vec::with_capacity(lists.len());
    let mut list = Vec::new();
    for l in lists {
        match l {
            Ok(ids) => {
                cells.push([list.len() as f32, ids.len() as f32]);
                list.extend(ids.iter().map(|k| *k as f32));
            }
            Err(bound) => cells.push([bound.max(1e-4) as f32, 0.0]),
        }
    }
    Grid { lo: tree.lo, cell, dims, cells, list }
}

// ---- the shader -------------------------------------------------------------------------------------------------------

/// `tree{id}(f) -> vec3f`: (distance, flow, 0) at field point `f` for the node whose header sits at `P[slot]`.
/// The segment search is `sdf_model::segment_closest` (16 samples, 12 golden-section steps, radius at least 0.01).
pub fn wgsl(id: u32, slot: usize) -> String {
    let p = |i: usize| format!("P[{}u]", slot + i);
    let (ox, oy, oz, s, cx, cy, cz, zup, bark, bark_scale, seed) = (p(0), p(1), p(2), p(3), p(4), p(5), p(6), p(7), p(8), p(9), p(10));
    let (segs_at, cells_at, list_at, gx, gy, gz, cell, dx, dy, dz, margin) = (p(11), p(12), p(13), p(14), p(15), p(16), p(17), p(18), p(19), p(20), p(22));
    format!(
        "
fn tree{id}_row(b: u32, t: f32) -> vec4f {{
    let u = 1.0 - t;
    let w = vec4f(u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    let r0 = vec4f(P[b], P[b + 1u], P[b + 2u], P[b + 3u]);
    let r1 = vec4f(P[b + 4u], P[b + 5u], P[b + 6u], P[b + 7u]);
    let r2 = vec4f(P[b + 8u], P[b + 9u], P[b + 10u], P[b + 11u]);
    let r3 = vec4f(P[b + 12u], P[b + 13u], P[b + 14u], P[b + 15u]);
    return r0 * w.x + r1 * w.y + r2 * w.z + r3 * w.w;
}}
fn tree{id}_sphere(b: u32, t: f32, q: vec3f) -> f32 {{
    let c = tree{id}_row(b, t);
    return length(q - c.xyz) - max(c.w, 0.01);
}}
// (distance, t) of the segment at P[b].
fn tree{id}_closest(b: u32, q: vec3f) -> vec2f {{
    var best = 1e30;
    var best_t = 0.0;
    for (var i = 0u; i <= 16u; i++) {{
        let t = f32(i) / 16.0;
        let d = tree{id}_sphere(b, t, q);
        if (d < best) {{ best = d; best_t = t; }}
    }}
    var lo = max(best_t - 0.0625, 0.0);
    var hi = min(best_t + 0.0625, 1.0);
    for (var i = 0u; i < 12u; i++) {{
        let a = lo + 0.381966 * (hi - lo);
        let c = lo + 0.618034 * (hi - lo);
        if (tree{id}_sphere(b, a, q) < tree{id}_sphere(b, c, q)) {{ hi = c; }} else {{ lo = a; }}
    }}
    let t = 0.5 * (lo + hi);
    let d = tree{id}_sphere(b, t, q);
    if (d < best) {{ return vec2f(d, t); }}
    return vec2f(best, best_t);
}}
fn tree{id}(f: vec3f) -> vec3f {{
    let s = {s};
    let r = (f - vec3f({ox}, {oy}, {oz})) / s;
    let q = vec3f({cx}, {cy}, {cz}) + select(r, vec3f(r.x, r.z, -r.y), {zup} > 0.5);
    let lo = vec3f({gx}, {gy}, {gz});
    let dims = vec3f({dx}, {dy}, {dz});
    let g = floor((q - lo) / {cell});
    if (dims.x < 1.0 || any(g < vec3f(0.0)) || any(g >= dims)) {{
        let e = max(max(lo - q, q - (lo + dims * {cell})), vec3f(0.0));
        return vec3f((length(e) + {margin}) * s, 0.0, 0.0);
    }}
    let ci = u32({cells_at}) + 2u * u32(g.x + dims.x * (g.y + dims.y * g.z));
    let start = P[ci];
    let count = u32(P[ci + 1u]);
    if (count == 0u) {{ return vec3f(start * s, 0.0, 0.0); }}
    var d = 1e30;
    var flow = 0.0;
    var rad = 0.0;
    let list = u32({list_at}) + u32(start);
    for (var i = 0u; i < count; i++) {{
        let b = u32({segs_at}) + 20u * u32(P[list + i]);
        let dt = tree{id}_closest(b, q);
        let k = P[b + 18u];
        // The first: taken as it is (a blend with 1e30 loses it to rounding when the compiler turns it into a mix).
        if (i == 0u) {{
            d = dt.x;
            flow = mix(P[b + 16u], P[b + 17u], dt.y);
            rad = tree{id}_row(b, dt.y).w;
            continue;
        }}
        var h = select(0.0, 1.0, dt.x < d);
        var u = min(dt.x, d);
        if (k > 0.0) {{
            h = clamp(0.5 + 0.5 * (d - dt.x) / k, 0.0, 1.0);
            u = d * (1.0 - h) + dt.x * h - k * h * (1.0 - h);
        }}
        d = u;
        flow = mix(flow, mix(P[b + 16u], P[b + 17u], dt.y), h);
        rad = mix(rad, tree{id}_row(b, dt.y).w, h);
    }}
    // Bark: three octaves of Perlin noise, its amplitude following the local radius.
    let seed = u32({seed});
    let x = q * {bark_scale};
    let n = perlin(x, 0, seed) + 0.5 * perlin(2.03 * x, 0, seed + 1u) + 0.25 * perlin(4.01 * x, 0, seed + 2u);
    d = d - {bark} * rad * n / 1.75;
    return vec3f(d * s, flow, 0.0);
}}
"
    )
}

// ---- the node's settings --------------------------------------------------------------------------------------------

fn level_ui(ui: &mut eframe::egui::Ui, name: &str, l: &mut Level, kind: u8) {
    use eframe::egui;
    // kind: 0 roots, 1 trunk, 2 branches.
    egui::CollapsingHeader::new(name).id_salt(("spline tree level", name)).default_open(false).show(ui, |ui| {
        if kind != 1 {
            ui.add(crate::numexpr::slider(&mut l.count, 0..=if kind == 0 { 16 } else { 30 }).text(if kind == 0 { "count" } else { "per parent" }));
            ui.add(crate::numexpr::slider(&mut l.start, 0.0..=1.0).text(if kind == 0 { "height on trunk" } else { "start along parent" }));
        }
        let length_text = match kind {
            1 => "length",
            0 => "length x trunk",
            _ => "length x parent",
        };
        ui.add(crate::numexpr::drag(&mut l.length).range(0.001f32..=1e6f32).speed(0.01).prefix(format!("{length_text} ")));
        ui.add(crate::numexpr::slider(&mut l.length_rand, 0.0..=1.0).text("length random"));
        ui.add(crate::numexpr::drag(&mut l.radius).range(0.0001f32..=1e5f32).speed(0.005).prefix(if kind == 1 { "radius " } else { "radius x parent " }));
        ui.add(crate::numexpr::slider(&mut l.taper, 0.0..=1.0).text("tip / base radius"));
        ui.add(crate::numexpr::slider(&mut l.angle, -90.0..=150.0).text(if kind == 0 { "angle below level" } else if kind == 1 { "lean" } else { "angle" }));
        ui.add(crate::numexpr::slider(&mut l.angle_rand, 0.0..=90.0).text("angle random"));
        ui.add(crate::numexpr::slider(&mut l.gnarl, 0.0..=90.0).text("gnarl"));
        ui.add(crate::numexpr::slider(&mut l.points, 2..=12).text("points"));
        ui.add(crate::numexpr::slider(&mut l.pull, -1.0..=1.0).text("pull up"));
        if kind == 2 {
            ui.add(crate::numexpr::slider(&mut l.top_short, 0.0..=1.0).text("shorter to the tip"));
            ui.add(crate::numexpr::slider(&mut l.angle_tip, -90.0..=90.0).text("angle change to the tip")).on_hover_text("Degrees added to the angle for children at the parent's tip: flat low limbs and steep high ones, or the other way.");
            ui.add(crate::numexpr::slider(&mut l.whorl, 1..=8).text("per node")).on_hover_text("Children leaving at the same point, evenly round the parent: 2 opposite, 3 or more a whorl.");
        }
    });
}

fn ivy_ui(ui: &mut eframe::egui::Ui, v: &mut Ivy) {
    let d = Ivy { on: true, ..Ivy::default() };
    ui.label("Ivy").on_hover_text("Vines that climb the Shape input from its foot, one stem radius off its surface, and stop where it ends (an overhang, the top). With no shape they creep over the ground. They grow in a box the size below wide and tall, its base on the ground.");
    crate::setting(ui, "ivy_starts", &mut v.starts, d.starts, |ui, x| _ = ui.add(crate::numexpr::slider(x, 1..=64).text("starts")).on_hover_text("Stems that start at the foot of the shape, spread along it."));
    crate::setting(ui, "ivy_climb", &mut v.climb, d.climb, |ui, x| _ = ui.add(crate::numexpr::slider(x, 0.0..=4.0).text("climb")).on_hover_text("How strongly stems turn up the surface (0: any way)."));
    crate::setting(ui, "ivy_wander", &mut v.wander, d.wander, |ui, x| _ = ui.add(crate::numexpr::slider(x, 0.0..=90.0).text("wander")).on_hover_text("Random turning, degrees per eighth of the length."));
    crate::setting(ui, "ivy_branching", &mut v.branching, d.branching, |ui, x| _ = ui.add(crate::numexpr::slider(x, 0.0..=12.0).text("branching")).on_hover_text("Side shoots per stem of full length; shoots branch again and fan out. Stems keep clear of each other."));
    crate::setting(ui, "ivy_radius", &mut v.radius, d.radius, |ui, x| _ = ui.add(crate::numexpr::slider(x, 0.001..=0.03).text("stem radius x size")).on_hover_text("At a start; shoots are thinner, down to the thinnest twig."));
    crate::setting(ui, "ivy_length", &mut v.length, d.length, |ui, x| _ = ui.add(crate::numexpr::slider(x, 0.05..=3.0).text("length x size")).on_hover_text("Length of a stem from a start; shoots get part of what is left."));
}

pub fn props(ui: &mut eframe::egui::Ui, p: &mut SplineTreeParams) {
    use eframe::egui;
    ui.weak("A tree grown from a seed: roots, trunk and branch levels as spline tubes joined by smooth blends, with bark noise (the Ivy preset grows vines instead). The Shape input is optional: roots wrap it and ivy climbs it. Output 1 is the flow: the length along the tree from its base over the trunk's length (roots negative). Add flow times a small number to a Position node to stretch a noise along the branches.");
    crate::setting_ui(ui, "preset", |ui| ui.horizontal(|ui| {
        ui.label("preset");
        let mut chosen = None;
        egui::ComboBox::from_id_salt("spline tree preset").selected_text(p.preset.name()).show_ui(ui, |ui| {
            for preset in TreePreset::MENU {
                if ui.selectable_label(p.preset == preset, preset.name()).clicked() {
                    chosen = Some(preset);
                }
            }
        });
        if let Some(preset) = chosen {
            p.apply(preset);
        }
    }))
    .response
    .on_hover_text("Sets every setting below but the seed and placement.");
    let d = SplineTreeParams::default();
    crate::setting(ui, "seed", &mut p.seed, d.seed, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).prefix("seed ")));
    crate::setting(ui, "blend", &mut p.blend, d.blend, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=2.0).text("blend x radius")).on_hover_text("Width of the smooth join where a branch leaves its parent."));
    crate::setting(ui, "bark", &mut p.bark, d.bark, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=0.3).text("bark x radius")));
    crate::setting(ui, "bark_scale", &mut p.bark_scale, d.bark_scale, |ui, v| _ = ui.add(crate::numexpr::drag(v).range(0.01f32..=1e4f32).speed(0.1).prefix("bark frequency ")));
    crate::setting(ui, "twig_radius", &mut p.twig_radius, d.twig_radius, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=0.02).text("thinnest twig x size")).on_hover_text("Branches keep at least this radius to their tips; thin twigs shorter than six times it are left out. Thinner twigs break into dots and pins in a mesh, or vanish (a willow loses its curtain): 0.005 holds at Remesh 150k triangles; 0.0025 still vanishes at 600k."));
    if p.ivy.on {
        ivy_ui(ui, &mut p.ivy);
    } else {
    crate::setting_ui(ui, "roots", |ui| level_ui(ui, "Roots", &mut p.roots, 0));
    crate::setting_ui(ui, "trunk", |ui| level_ui(ui, "Trunk", &mut p.trunk, 1));
    for (i, l) in p.branches.iter_mut().enumerate() {
        crate::setting_ui(ui, &format!("branches/{i}"), |ui| level_ui(ui, &format!("Branches {}", i + 1), l, 2));
    }
    crate::setting_ui(ui, "branches", |ui| {
        ui.horizontal(|ui| {
            if p.branches.len() < MAX_LEVELS && ui.button("Add level").clicked() {
                let last = p.branches.last().cloned().unwrap_or_default();
                p.branches.push(last);
            }
            if !p.branches.is_empty() && ui.button("Remove level").clicked() {
                p.branches.pop();
            }
        })
    });
    }
    let tree = p.tree();
    ui.weak(format!("{} segments{}", tree.segs.len(), if tree.segs.len() + 12 > MAX_SEGMENTS { " (limit reached: no more branches grow)" } else { "" }));
    if !p.ivy.on {
    ui.label("Roots on the Shape input");
    crate::setting(ui, "root_drape", &mut p.root_drape, d.root_drape, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=6.0).text("drape x length")).on_hover_text("How much further than their length roots keep going down the shape."));
    crate::setting(ui, "root_splits", &mut p.root_splits, d.root_splits, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0..=4).text("strands")).on_hover_text("Thinner strands each root splits into on the shape (each strand into one fewer)."));
    crate::setting(ui, "root_grooves", &mut p.root_grooves, d.root_grooves, |ui, v| _ = ui.add(crate::numexpr::slider(v, -1.0..=1.0).text("into grooves")).on_hover_text("Steering by the shape's curvature: + roots settle into grooves and hollows, - they run along ridges."));
    }
    crate::setting_ui(ui, "z_up", |ui| ui.checkbox(&mut p.z_up, "Z is up (terrain graphs)"));
    crate::setting_ui(ui, "fit", |ui| ui.checkbox(&mut p.fit, "Fit to the tile").on_hover_text("Scale the tree so its longest side is the size below, its centre at the offset. Off: tree units, base at the origin."));
    if p.fit {
        crate::setting_ui(ui, "size", |ui| ui.horizontal(|ui| {
            ui.label("size");
            let step = (p.size * 0.01).max(0.005);
            ui.add(crate::numexpr::drag(&mut p.size).update_while_editing(false).range(1e-4f32..=1e8f32).speed(step));
        }));
        crate::setting_ui(ui, "offset", |ui| ui.horizontal(|ui| {
            ui.label("offset");
            let step = (p.size * 0.01).max(0.005);
            for v in &mut p.offset {
                ui.add(crate::numexpr::drag(v).update_while_editing(false).speed(step));
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(t: TreePreset) -> SplineTreeParams {
        let mut p = SplineTreeParams::default();
        p.apply(t);
        p
    }

    /// An analytic field baked as the mesh graph bakes the Shape input, over the box `shape_points` gives.
    fn baked(p: &SplineTreeParams, f: impl Fn(V3) -> f64) -> Shape {
        let (lo, cell, dims, _) = p.shape_points(1.5e6);
        let mut d = Vec::with_capacity(dims.iter().product());
        for z in 0..dims[2] {
            for y in 0..dims[1] {
                for x in 0..dims[0] {
                    d.push(f([lo[0] + x as f64 * cell, lo[1] + y as f64 * cell, lo[2] + z as f64 * cell]) as f32);
                }
            }
        }
        Shape::new(lo, cell, dims, d)
    }

    fn sphere(c: V3, r: f64) -> impl Fn(V3) -> f64 {
        move |p| len(sub(p, c)) - r
    }

    fn cuboid(lo: V3, hi: V3) -> impl Fn(V3) -> f64 {
        move |p| {
            let q = [0, 1, 2].map(|a| (lo[a] - p[a]).max(p[a] - hi[a]));
            len(q.map(|v| v.max(0.0))) + q[0].max(q[1]).max(q[2]).min(0.0)
        }
    }

    /// Along every root (at 24 points per segment, past its first segment, which leaves the trunk): the shape's distance at
    /// the centre line less the root's radius there; returns the largest |gap| and the smallest distance.
    fn root_gaps(tree: &Tree, f: &impl Fn(V3) -> f64) -> (f64, f64, usize) {
        let (mut worst, mut nearest, mut n) = (0.0f64, f64::MAX, 0);
        let mut first = true;
        for s in &tree.segs {
            if !(s.flow[1] < s.flow[0]) {
                continue;
            }
            // A root's (or strand's) first segment leaves its parent.
            if s.k > 0.0 {
                first = true;
            }
            for i in 0..=24 {
                let row = bezier_row(&s.rows, i as f64 / 24.0);
                let d = f([row[0], row[1], row[2]]);
                nearest = nearest.min(d);
                if !first {
                    worst = worst.max((d - row[3]).abs());
                    n += 1;
                }
            }
            first = false;
        }
        (worst, nearest, n)
    }

    #[test]
    fn roots_wrap_a_boulder_and_the_base_stands_on_it() {
        let mut p = preset(TreePreset::Oak);
        let f = sphere([0.0, -2.5, 0.0], 3.0);
        p.shape = Some(baked(&p, &f));
        let tree = grow(&p);
        let cell = p.shape.as_ref().unwrap().0.cell;
        let (worst, nearest, n) = root_gaps(&tree, &f);
        eprintln!("boulder: {n} root points, largest gap {worst:.4}, nearest centre {nearest:.4}, cell {cell:.4}, root radius {:.3}", p.roots.radius * p.trunk.radius);
        assert!(n > 500);
        assert!(nearest > 0.0, "a root's centre is inside the shape");
        assert!(worst < 0.25 * (p.roots.radius * p.trunk.radius) as f64 + cell, "a root leaves the surface by {worst}");
        // The trunk's base is on the boulder's top (y 0.5).
        assert!((tree.segs[0].rows[0][1] - 0.5).abs() < cell, "base at {}", tree.segs[0].rows[0][1]);
        // Same seed, same tree.
        assert_eq!(grow(&p).segs, tree.segs);
    }

    #[test]
    fn roots_drape_over_a_ledge() {
        let mut p = preset(TreePreset::Oak);
        // The tree half a unit from the ledge's edge (x = 0.5); the face goes down further than any root.
        let f = cuboid([-4.0, -6.0, -4.0], [0.5, 0.0, 4.0]);
        p.shape = Some(baked(&p, &f));
        let tree = grow(&p);
        let cell = p.shape.as_ref().unwrap().0.cell;
        let (worst, nearest, n) = root_gaps(&tree, &f);
        let over = tree.segs.iter().filter(|s| s.flow[1] < 0.0 && s.rows[3][0] > 0.5 && s.rows[3][1] < -0.1).count();
        eprintln!("ledge: {n} root points, largest gap {worst:.4}, nearest centre {nearest:.4}, cell {cell:.4}, {over} segments down the face");
        assert!(nearest > 0.0, "a root's centre is inside the shape");
        assert!(worst < 0.5 * (p.roots.radius * p.trunk.radius) as f64 + cell, "a root leaves the surface by {worst}");
        assert!(over > 0, "no root goes over the edge");
    }

    #[test]
    fn the_groove_setting_steers_roots_into_a_groove_or_out_of_it() {
        // Flat ground with a groove along z at x = 0.9, wider than the tightest bend a root may make.
        let f = |q: V3| q[1].max(0.5 - ((q[0] - 0.9).powi(2) + q[1] * q[1]).sqrt());
        let in_groove = |grooves: f32| {
            let mut p = SplineTreeParams { root_grooves: grooves, root_splits: 0, ..preset(TreePreset::Oak) };
            p.shape = Some(baked(&p, f));
            let tree = grow(&p);
            let roots: Vec<&Seg> = tree.segs.iter().filter(|s| s.flow[1] < 0.0).collect();
            roots.iter().filter(|s| (s.rows[3][0] - 0.9).abs() < 0.5 && s.rows[3][1] < 0.0).count() as f64 / roots.len() as f64
        };
        let (into, along) = (in_groove(1.0), in_groove(-1.0));
        eprintln!("groove: {into:.3} of root segments end in it with +1, {along:.3} with -1");
        assert!(into > along + 0.05);
    }

    #[test]
    fn a_shape_far_away_leaves_the_tree_as_it_was() {
        for t in TreePreset::ALL {
            let mut p = preset(t);
            let plain = grow(&p);
            p.shape = Some(baked(&p, sphere([0.0, -60.0, 0.0], 1.0)));
            assert_eq!(grow(&p).segs, plain.segs, "{}", t.name());
            // Cached apart from the tree without it, and placed the same.
            assert_eq!(p.tree().segs, plain.segs);
            assert_eq!(p.placement(), SplineTreeParams { shape: None, ..p.clone() }.placement());
        }
    }

    #[test]
    fn the_shape_is_baked_in_the_trees_frame() {
        // z up: the tree's up is the field's +z, and its points land where the shader reads them.
        let p = SplineTreeParams { z_up: true, ..preset(TreePreset::Oak) };
        let (a, b) = (p.to_field([0.0; 3]), p.to_field([0.0, 1.0, 0.0]));
        assert!(b[2] - a[2] > 0.0 && (b[0] - a[0]).abs() < 1e-6 && (b[1] - a[1]).abs() < 1e-6);
        let [ox, oy, oz, s, cx, cy, cz] = p.placement();
        let q = [0.3, 1.2, -0.4];
        let f = p.to_field(q);
        // The shader's inverse: q = c + (r.x, r.z, -r.y), r = (f - o) / s.
        let r = [(f[0] - ox) / s, (f[1] - oy) / s, (f[2] - oz) / s];
        let back = [cx + r[0], cy + r[2], cz - r[1]];
        assert!((0..3).all(|k| (back[k] as f64 - q[k]).abs() < 1e-5), "{back:?}");
    }

    /// Tuning aid: grows every `*.json` (SplineTreeParams) in $TREE_DUMP and writes `<name>.txt`, one tube sample per line
    /// (x y z radius), for a quick silhouette; and `<preset>.json` of every preset when the folder has none.
    #[test]
    #[ignore]
    fn dump_trees() {
        let Ok(dir) = std::env::var("TREE_DUMP") else { return };
        let dir = std::path::Path::new(&dir);
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
        if files.is_empty() {
            for t in TreePreset::ALL {
                let f = dir.join(format!("{}.json", t.name()));
                std::fs::write(&f, serde_json::to_string_pretty(&preset(t)).unwrap()).unwrap();
                files.push(f);
            }
        }
        for f in files {
            let p: SplineTreeParams = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            let t = std::time::Instant::now();
            let tree = grow(&p);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            let mut out = String::new();
            for s in &tree.segs {
                for i in 0..=12 {
                    let r = bezier_row(&s.rows, i as f64 / 12.0);
                    out += &format!("{} {} {} {}
", r[0], r[1], r[2], r[3].max(0.01));
                }
            }
            std::fs::write(f.with_extension("txt"), out).unwrap();
            let cells = tree.grid.cells.iter().filter(|c| c[1] > 0.0).count();
            let most = tree.grid.cells.iter().map(|c| c[1] as usize).max().unwrap_or(0);
            let floats = tree.segs.len() * SEG_FLOATS + tree.grid.cells.len() * 2 + tree.grid.list.len();
            eprintln!("{}: {} segments, {:.0} ms, {} list entries, {:.1} per listed cell (most {most}), {floats} floats", f.display(), tree.segs.len(), ms, tree.grid.list.len(), tree.grid.list.len() as f64 / cells.max(1) as f64);
        }
    }

    /// Ivy on `f` (or the ground): along every stem at 24 points per segment, the largest |distance - radius| and the smallest
    /// distance; the highest point; and the smallest clearance between different stems away from their forks.
    fn ivy_on(f: Option<&dyn Fn(V3) -> f64>, seed: u32) -> (Tree, f64, f64, f64, f64) {
        let mut p = SplineTreeParams { seed, ..preset(TreePreset::Ivy) };
        if let Some(f) = f {
            p.shape = Some(baked(&p, f));
        }
        let floor = p.twig_radius as f64 * IVY_BOX;
        let stems = grow_ivy(&p, floor);
        let ground = |q: V3| q[1];
        let f: &dyn Fn(V3) -> f64 = f.unwrap_or(&ground);
        let (mut worst, mut nearest, mut top) = (0.0f64, f64::MAX, f64::MIN);
        // (point, radius, stem, near its start)
        let mut pts: Vec<(V3, f64, usize, bool)> = Vec::new();
        for (i, (b, _)) in stems.iter().enumerate() {
            let mut arc = 0.0;
            for s in bezier_segments(&b.rows, false, 1.0) {
                for k in 0..=24 {
                    let row = bezier_row(&s, k as f64 / 24.0);
                    let q = [row[0], row[1], row[2]];
                    let d = f(q);
                    nearest = nearest.min(d);
                    top = top.max(q[1]);
                    if let Some(last) = pts.last().filter(|l| l.2 == i) {
                        arc += len(sub(q, last.0));
                    }
                    let fork = arc < 12.0 * b.rows[0][3];
                    // A shoot's start is on its parent, one parent radius off.
                    if !fork {
                        worst = worst.max((d - row[3]).abs());
                    }
                    pts.push((q, row[3], i, fork));
                }
            }
        }
        // Clearance between stems, through a coarse grid (forks excluded: a shoot starts on its parent).
        let cell = 0.05;
        let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
        for (k, pt) in pts.iter().enumerate() {
            grid.entry(pt.0.map(|v| (v / cell).floor() as i64)).or_default().push(k);
        }
        let mut clear = f64::MAX;
        for a in pts.iter().filter(|a| !a.3) {
            let c = a.0.map(|v| (v / cell).floor() as i64);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for &k in grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]).into_iter().flatten() {
                            let b = &pts[k];
                            if b.2 != a.2 && !b.3 {
                                let g = len(sub(a.0, b.0)) - a.1 - b.1;
                                clear = clear.min(g);
                            }
                        }
                    }
                }
            }
        }
        (finish(&p, stems, true), worst, nearest, top, clear)
    }

    #[test]
    fn ivy_climbs_a_wall_a_column_and_a_rock_and_stays_on_them() {
        let r = (Ivy::default().radius as f64 * IVY_BOX).max(TWIG_RADIUS as f64 * IVY_BOX);
        let wall = cuboid([-0.7, 0.0, -0.06], [0.7, 1.4, 0.06]);
        let column = |q: V3| (q[0] * q[0] + q[2] * q[2]).sqrt().max(q[1] - 1.5).max(-q[1]) - 0.25;
        let rock = |q: V3| (len(sub(q, [0.0, 0.3, 0.0])) - 0.7).min(q[1]);
        let shapes: [(&str, &dyn Fn(V3) -> f64, f64); 3] = [("wall", &wall, 1.4), ("column", &column, 1.75), ("rock", &rock, 1.0)];
        for (name, f, top) in shapes {
            let (tree, worst, nearest, high, clear) = ivy_on(Some(f), 1);
            eprintln!("ivy on {name}: {} segments, largest gap {worst:.4}, nearest centre {nearest:.4}, top {high:.3}, clearance {clear:.4}, r {r:.4}", tree.segs.len());
            assert!(tree.segs.len() > 100, "{name}");
            assert!(nearest > 0.0, "{name}: a stem's centre is inside the shape");
            assert!(worst < 0.5 * r + 0.02, "{name}: a stem leaves the surface by {worst}");
            assert!(high > 0.5 * top && high < top + 3.0 * r, "{name}: highest point {high}");
            assert!(clear > -0.25 * r, "{name}: stems run into each other ({clear})");
            assert_eq!(grow(&SplineTreeParams { shape: Some(baked(&preset(TreePreset::Ivy), f)), ..preset(TreePreset::Ivy) }).segs, tree.segs, "{name}: same seed, same ivy");
        }
    }

    /// Tuning aid: ivy on a wall (with a ground) as tube samples (x y z radius) in $IVY_DUMP/wall.txt, for a quick plot.
    #[test]
    #[ignore]
    fn dump_ivy() {
        let Ok(dir) = std::env::var("IVY_DUMP") else { return };
        let wall = cuboid([-0.7, 0.0, -0.07], [0.7, 1.4, 0.07]);
        let mut p = preset(TreePreset::Ivy);
        if let Ok(j) = std::fs::read_to_string(std::path::Path::new(&dir).join("ivy.json")) {
            p.ivy = serde_json::from_str(&j).unwrap();
        }
        p.shape = Some(baked(&p, |q| wall(q).min(q[1])));
        let tree = grow(&p);
        let mut out = String::new();
        for s in &tree.segs {
            for i in 0..=8 {
                let r = bezier_row(&s.rows, i as f64 / 8.0);
                out += &format!("{} {} {} {}
", r[0], r[1], r[2], r[3]);
            }
        }
        std::fs::write(std::path::Path::new(&dir).join("wall.txt"), out).unwrap();
        eprintln!("wall: {} segments", tree.segs.len());
    }

    #[test]
    fn ivy_with_no_shape_creeps_over_the_ground() {
        let (tree, worst, nearest, high, clear) = ivy_on(None, 1);
        eprintln!("ivy on the ground: {} segments, largest gap {worst:.4}, nearest {nearest:.4}, top {high:.4}, clearance {clear:.4}", tree.segs.len());
        assert!(tree.segs.len() > 100 && worst < 1e-3 && nearest > 0.0 && clear > -0.005);
        assert_ne!(ivy_on(None, 2).0.segs, tree.segs);
        // The flow: 0 at a start, rising along the stems.
        assert_eq!(tree.segs[0].flow[0], 0.0);
        assert!(tree.segs.iter().all(|s| s.flow[1] >= s.flow[0]));
        assert!(tree.segs.iter().map(|s| s.flow[1]).fold(0.0, f64::max) > 0.5);
    }

    #[test]
    fn the_same_seed_grows_the_same_tree_and_another_seed_another() {
        let a = grow(&preset(TreePreset::Oak));
        let b = grow(&preset(TreePreset::Oak));
        assert_eq!(a.segs, b.segs);
        let c = grow(&SplineTreeParams { seed: 2, ..preset(TreePreset::Oak) });
        assert_ne!(a.segs, c.segs);
    }

    #[test]
    fn changing_a_high_level_leaves_the_trunk_alone() {
        let mut p = preset(TreePreset::Ash);
        let a = grow(&p);
        p.branches[2].count += 2;
        let b = grow(&p);
        let trunk = p.trunk.points as usize - 1;
        assert_eq!(a.segs[..trunk], b.segs[..trunk]);
        assert_ne!(a.segs.len(), b.segs.len());
    }

    #[test]
    fn every_preset_grows_within_the_limit_with_its_base_inside() {
        for t in TreePreset::ALL {
            let tree = grow(&preset(t));
            let entries = tree.grid.list.len();
            eprintln!("{}: {} segments, grid {:?}, {} list entries, box {:?}..{:?}", t.name(), tree.segs.len(), tree.grid.dims, entries, tree.lo, tree.hi);
            assert!(tree.segs.len() > 10 && tree.segs.len() <= MAX_SEGMENTS, "{}", t.name());
            assert!(tree.sample([0.0, 0.05, 0.0]).0 < 0.0, "{}: the trunk's base is not inside", t.name());
            assert!(tree.segs.len() * SEG_FLOATS + tree.grid.cells.len() * 2 + entries < 900_000, "{}: too much data", t.name());
        }
    }

    #[test]
    fn the_grid_gives_the_same_field_as_every_segment() {
        for t in TreePreset::ALL {
            let tree = grow(&preset(t));
            let height = tree.hi[1] - tree.lo[1];
            let mut rng = Rng::new(&[7, t as u64]);
            let (mut near, mut worst) = (0, 0.0f64);
            for _ in 0..20000 {
                let p = [0, 1, 2].map(|a| tree.lo[a] + (tree.hi[a] - tree.lo[a]) * (0.5 + 0.5 * rng.signed()));
                let (exact, exact_flow) = tree.brute(p);
                let (got, flow) = tree.sample(p);
                if (got - exact).abs() < 1e-6 * height {
                    near += 1;
                    assert!((flow - exact_flow).abs() < 1e-6, "{}: flow at {p:?} grid {flow} all {exact_flow}", t.name());
                } else {
                    // A far cell: a lower bound, and more than a cell from the surface.
                    worst = worst.max((got - exact).abs());
                    assert!(got <= exact + 1e-9 && got > tree.grid.cell, "{}: at {p:?} grid {got} all {exact}", t.name());
                }
            }
            eprintln!("{}: {near} exact of 20000, largest gap in far cells {worst:e}", t.name());
            assert!(near > 2000);
        }
    }

    #[test]
    fn the_flow_runs_from_the_base_along_the_tree() {
        let p = preset(TreePreset::Oak);
        let tree = grow(&p);
        let trunk = &tree.segs[p.trunk.points as usize - 2];
        let tip = [trunk.rows[3][0], trunk.rows[3][1], trunk.rows[3][2]];
        assert!(tree.brute([0.0, 0.0, 0.0]).1.abs() < 0.1);
        assert!((tree.brute(tip).1 - 1.0).abs() < 0.15, "trunk tip flow {}", tree.brute(tip).1);
        // A root's tip is negative.
        let root_tip = tree.segs.iter().find(|s| s.flow[1] < -0.1).expect("a root");
        assert!(tree.brute([root_tip.rows[3][0], root_tip.rows[3][1], root_tip.rows[3][2]]).1 < -0.05);
        // A branch starts at the flow its parent has there: no jump at the forks.
        let mut forks = 0;
        for seg in tree.segs.iter().filter(|s| s.k > 0.0 && s.flow[0] > 0.0) {
            let start = [seg.rows[0][0], seg.rows[0][1], seg.rows[0][2]];
            let here = tree.brute(start).1;
            assert!((here - seg.flow[0]).abs() < 0.05, "fork at {start:?}: field flow {here}, branch starts at {}", seg.flow[0]);
            forks += 1;
        }
        assert!(forks > 10);
    }

    #[test]
    fn the_node_gives_the_cpu_field_on_the_gpu() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        use crate::graph::{Graph, NodeKind};
        // Fitted into the tile, and in tree units (where a bad cell once gave 0: the first blend with 1e30).
        for params in [SplineTreeParams { bark: 0.0, ..preset(TreePreset::Willow) }, SplineTreeParams { bark: 0.0, fit: false, ..preset(TreePreset::Oak) }] {
        let tree = params.tree();
        let [ox, oy, oz, s, cx, cy, cz] = params.placement().map(|v| v as f64);
        let mut rng = Rng::new(&[3]);
        let pts: Vec<[f32; 3]> = (0..8000)
            .map(|i| {
                // Half the points on the surface's neighbourhood (near segment rows), half anywhere in the box.
                let q = if i % 2 == 0 {
                    let r = tree.segs[i * 7 % tree.segs.len()].rows[1];
                    [r[0] + 2.0 * r[3] * rng.signed(), r[1] + 2.0 * r[3] * rng.signed(), r[2] + 2.0 * r[3] * rng.signed()]
                } else {
                    [0, 1, 2].map(|a| tree.lo[a] + (tree.hi[a] - tree.lo[a]) * (0.5 + 0.5 * rng.signed()))
                };
                [((q[0] - cx) * s + ox) as f32, ((q[1] - cy) * s + oy) as f32, ((q[2] - cz) * s + oz) as f32]
            })
            .collect();
        for (port, name) in [(0, "distance"), (1, "flow")] {
            let mut g = Graph::default();
            let position = g.add(NodeKind::position(), [0.0; 2]);
            let node = g.add(NodeKind::SplineTree(params.clone()), [0.0; 2]);
            let out = g.add(NodeKind::OutDensity, [0.0; 2]);
            g.connect(position, node, 0);
            g.connect_from(node, port, out, 0);
            let got = crate::gpu_tests::eval(&gpu, &g, &pts);
            let mut bad = 0;
            for (f, v) in pts.iter().zip(got) {
                let q = [(f[0] as f64 - ox) / s + cx, (f[1] as f64 - oy) / s + cy, (f[2] as f64 - oz) / s + cz];
                let (d, flow) = tree.sample(q);
                let want = if port == 0 { d * s } else { flow };
                let tol = if port == 0 { 1e-3 * s.max(params.size as f64) } else { 2e-3 };
                if (v as f64 - want).abs() >= tol {
                    if bad < 5 {
                        eprintln!("{name} at {q:?}: gpu {v} cpu {want}");
                    }
                    bad += 1;
                }
            }
            // Flow: on the side of a root's pointed tip the nearest t is ill-conditioned (the swept spheres shrink as fast
            // as they advance), so f32 and f64 can pick different t there; the flow differs by at most the tip's span.
            let allowed = if port == 0 { 0 } else { pts.len() / 1000 };
            assert!(bad <= allowed, "{name}: {bad} of {} points differ", pts.len());
        }
        }
    }
}

