//! The open document: the `.sdf` file being edited, where it came from, and undo/redo.

use crate::sdf_file::{Node, SdfFile};
use crate::sdf_model::{euler_matrix, into_frame, node_frame};
use std::path::PathBuf;

pub struct Doc {
    pub name: String,
    pub file: SdfFile,
    /// Where Save writes: the file it was opened from, else `<files dir>/<name>.sdf`.
    pub path: PathBuf,
    pub dirty: bool,
    undo: Vec<SdfFile>,
    redo: Vec<SdfFile>,
}

/// A node in the file: the layer it is drawn by and its path in that layer's assembly tree.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeRef {
    pub layer: usize,
    pub path: Vec<usize>,
}

impl Doc {
    pub fn new(name: &str, file: SdfFile, path: PathBuf) -> Doc {
        Doc { name: name.into(), file, path, dirty: false, undo: Vec::new(), redo: Vec::new() }
    }

    /// Call before a change: the state to go back to.
    pub fn checkpoint(&mut self) {
        self.undo.push(self.file.clone());
        self.redo.clear();
        self.dirty = true;
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.file, previous));
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.file, next));
        self.dirty = true;
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn save(&mut self) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&self.path, self.file.to_json()).map_err(|e| format!("{}: {e}", self.path.display()))?;
        self.dirty = false;
        Ok(())
    }

    pub fn node(&self, r: &NodeRef) -> Option<&Node> {
        let layer = self.file.layers.get(r.layer)?;
        let mut nodes = &self.file.assemblies.get(layer.assembly)?.shapes;
        let (last, groups) = r.path.split_last()?;
        for &i in groups {
            nodes = nodes.get(i)?.children.as_ref()?;
        }
        nodes.get(*last)
    }

    pub fn node_mut(&mut self, r: &NodeRef) -> Option<&mut Node> {
        let assembly = self.file.layers.get(r.layer)?.assembly;
        let mut nodes = &mut self.file.assemblies.get_mut(assembly)?.shapes;
        let (last, groups) = r.path.split_last()?;
        for &i in groups {
            nodes = nodes.get_mut(i)?.children.as_mut()?;
        }
        nodes.get_mut(*last)
    }

    /// Moves a node by `delta` in file (world) coordinates: the delta is taken into the layer's frame and each group's
    /// along the path, so the node follows the pen whatever its parents' rotation and scale.
    pub fn move_node(&mut self, r: &NodeRef, delta: [f64; 3]) -> bool {
        let Some(layer) = self.file.layers.get(r.layer) else { return false };
        let scale = |s: f64| if s == 0.0 { 1.0 } else { s };
        let mut d = into_frame(&euler_matrix(layer.rotation), delta);
        d = [0, 1, 2].map(|k| d[k] / scale(layer.scale[k]));
        // Down through the groups above the node: `p_local = Rᵀ (p − position) / scale` (sdf_model's groups).
        let Some(assembly) = self.file.assemblies.get(layer.assembly) else { return false };
        let mut nodes = &assembly.shapes;
        for &i in &r.path[..r.path.len().saturating_sub(1)] {
            let Some(group) = nodes.get(i) else { return false };
            d = into_frame(&node_frame(group.rotation, group.scale), d);
            let s = scale(group.scale[0].abs());
            d = d.map(|x| x / s);
            let Some(children) = group.children.as_ref() else { return false };
            nodes = children;
        }
        let Some(node) = self.node_mut(r) else { return false };
        node.position = [0, 1, 2].map(|k| node.position[k] + d[k]);
        true
    }
}

/// Flips a node along `axis` of its parent's frame about its own position, as the desktop Composer's Flip buttons do
/// (copied from composer.rs `flip_node`): the rotation becomes `M_axis · R · M_z` and the Z scale changes sign.
pub fn flip_node(node: &mut Node, axis: usize) {
    let mut m = euler_matrix(node.rotation);
    m[axis] = m[axis].map(|v| -v);
    for row in m.iter_mut() {
        row[2] = -row[2];
    }
    node.rotation = euler_from_matrix(&m).map(|a| if a.abs() < 1e-12 { 0.0 } else { a });
    node.scale[2] = -node.scale[2];
}

/// Euler angles `(x, y, z)` whose `Rz · Ry · Rx` is `m` (composer.rs).
fn euler_from_matrix(m: &[[f64; 3]; 3]) -> [f64; 3] {
    let y = (-m[2][0]).clamp(-1.0, 1.0).asin();
    if y.cos().abs() > 1e-6 { [m[2][1].atan2(m[2][2]), y, m[1][0].atan2(m[0][0])] } else { [(-m[1][2]).atan2(m[1][1]), y, 0.0] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::Model;

    /// Flipping twice along the same axis gives the node back.
    #[test]
    fn flip_twice_is_identity() {
        let json = r#"{"name":"s","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0.3,0.7,-0.2],"scale":[1,2,3],"color":[1,1,1]}"#;
        let node: Node = serde_json::from_str(json).unwrap();
        for axis in 0..3 {
            let mut n = node.clone();
            flip_node(&mut n, axis);
            assert_eq!(n.scale[2], -3.0);
            flip_node(&mut n, axis);
            assert_eq!(n.scale, node.scale);
            assert!((0..3).all(|k| (n.rotation[k] - node.rotation[k]).abs() < 1e-9), "{axis}: {:?}", n.rotation);
        }
    }

    /// Moving a shape inside a rotated, scaled group by a world delta moves its surface by that delta.
    #[test]
    fn move_follows_world_delta_through_groups() {
        let json = r#"{"version":[0,6,1],"environment":{},"assemblies":[{"resolution":5,"shapes":[
            {"name":"g","hidden":false,"type":"group","position":[1,0,0],"rotation":[0.3,0.7,-0.2],"scale":[2,2,2],"color":[1,1,1],
             "mode":"add","blend":0,"children":[
               {"name":"s","hidden":false,"type":"shape","position":[0.2,0.1,0],"rotation":[0,0,0],"scale":[0.3,0.3,0.3],"color":[1,1,1],
                "mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,"mirror_z":false,"mirror_blend":0,
                "brush":"sphere","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,"repeat_mode":"linear",
                "linear_repeats":[1,1,1],"steps":[1,1,1],"radial_repeats":1,"radius":1,"repeat_axis":"x"}]}]}],
            "layers":[{"name":"L","assembly":0,"hidden":false,"position":[0,0.5,0],"rotation":[0,0.4,0],"scale":[1.5,1.5,1.5]}]}"#;
        let mut doc = Doc::new("t", SdfFile::from_json(json).unwrap(), PathBuf::from("t.sdf"));
        let r = NodeRef { layer: 0, path: vec![0, 0] };
        let before = Model::of(&doc.file);
        // A point on the sphere's surface: march from far along -x... simpler: its owner's distance at a probe.
        let probe = [3.0, 1.0, 0.5];
        let d0 = before.node_distance(0, &r.path, probe).unwrap();
        let delta = [0.25, -0.1, 0.4];
        assert!(doc.move_node(&r, delta));
        let after = Model::of(&doc.file);
        let moved = [probe[0] + delta[0], probe[1] + delta[1], probe[2] + delta[2]];
        let d1 = after.node_distance(0, &r.path, moved).unwrap();
        assert!((d0 - d1).abs() < 1e-9, "{d0} vs {d1}");
    }
}
