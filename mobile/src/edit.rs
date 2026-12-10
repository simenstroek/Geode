//! The open document: the `.sdf` file being edited, where it came from, and undo/redo.

use crate::sdf_file::{Node, SdfFile};
use crate::sdf_model::{euler_matrix, into_frame, node_frame};
use std::path::{Path, PathBuf};

pub struct Doc {
    pub name: String,
    pub file: SdfFile,
    /// Where Save writes: the file it was opened from, else `<files dir>/<name>.sdf`.
    pub path: PathBuf,
    pub dirty: bool,
    /// Saved since its picture was last written.
    pub written: bool,
    /// The file on disk is no longer what was opened or last saved: nothing is written until the user picks what to keep.
    pub conflict: bool,
    /// The content as last read or written (`to_json`), so a document only looked at is never rewritten.
    saved: String,
    /// The bytes at `path` then; None when there was no file.
    disk: Option<Vec<u8>>,
    /// When the last change was first seen by `autosave_wait`.
    changed_at: Option<f64>,
    undo: Vec<SdfFile>,
    redo: Vec<SdfFile>,
}

/// How long after the last change the file is saved.
pub const AUTOSAVE_S: f64 = 3.0;

fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn read(path: &Path) -> Result<(SdfFile, Vec<u8>), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok((SdfFile::from_json(&text)?, text.into_bytes()))
}

/// Through a temporary file and a rename, so a kill part way leaves the old file whole.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Not ending in .sdf, so the file list does not show it.
    let temp = path.with_extension("sdf.tmp");
    let mut f = std::fs::File::create(&temp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&temp, path)
}

/// A node in the file: the layer it is drawn by and its path in that layer's assembly tree.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeRef {
    pub layer: usize,
    pub path: Vec<usize>,
}

/// Where on a row of the tree a dragged node was let go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zone {
    Before,
    Inside,
    After,
}

impl Doc {
    /// A document with no file yet (a bundled example, a new one): `path` is where it will be saved, and must be free.
    pub fn new(name: &str, file: SdfFile, path: PathBuf) -> Doc {
        let saved = file.to_json();
        Doc { name: name.into(), file, path, dirty: false, written: false, conflict: false, saved, disk: None, changed_at: None, undo: Vec::new(), redo: Vec::new() }
    }

    pub fn open(path: &Path) -> Result<Doc, String> {
        let (file, bytes) = read(path)?;
        let mut doc = Doc::new(&stem(path), file, path.to_path_buf());
        doc.disk = Some(bytes);
        Ok(doc)
    }

    /// Something changed: to be saved, `AUTOSAVE_S` after the last such call.
    pub fn touch(&mut self) {
        self.dirty = true;
        self.changed_at = None;
    }

    /// Whether the content differs from what was last read or written.
    pub fn changed(&self) -> bool {
        self.file.to_json() != self.saved
    }

    /// Seconds until the autosave is due (0 or less: now); None when there is nothing to save, or a conflict to settle.
    pub fn autosave_wait(&mut self, now: f64) -> Option<f64> {
        (self.dirty && !self.conflict).then(|| *self.changed_at.get_or_insert(now) + AUTOSAVE_S - now)
    }

    /// Whether the file at `path` is still as it was opened or last saved (or still absent).
    pub fn disk_unchanged(&self) -> bool {
        match std::fs::read(&self.path) {
            Ok(bytes) => self.disk.as_ref() == Some(&bytes),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound && self.disk.is_none(),
        }
    }

    /// Call before a change: the state to go back to.
    pub fn checkpoint(&mut self) {
        self.undo.push(self.file.clone());
        self.redo.clear();
        self.touch();
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.file, previous));
        self.touch();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.file, next));
        self.touch();
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Writes the file, unless the one on disk changed since it was opened or last saved (`conflict`). A document whose
    /// file already holds it is left alone.
    pub fn save(&mut self) -> Result<(), String> {
        if !self.disk_unchanged() {
            self.conflict = true;
            return Err(format!("{}.sdf changed on disk: not saved", stem(&self.path)));
        }
        let json = self.file.to_json();
        if self.disk.is_none() || json != self.saved {
            write_atomic(&self.path, json.as_bytes()).map_err(|e| format!("{}: {e}", self.path.display()))?;
            self.disk = Some(json.clone().into_bytes());
            self.saved = json;
        }
        (self.dirty, self.conflict, self.written) = (false, false, true);
        Ok(())
    }

    /// Saves under a new path, which must be free, and goes on editing that file.
    pub fn save_as(&mut self, path: PathBuf) -> Result<(), String> {
        if path.exists() {
            return Err(format!("{}.sdf already exists", stem(&path)));
        }
        let old = (std::mem::replace(&mut self.path, path), self.disk.take(), self.conflict);
        match self.save() {
            Ok(()) => {
                self.name = stem(&self.path);
                Ok(())
            }
            Err(e) => {
                (self.path, self.disk, self.conflict) = old;
                Err(e)
            }
        }
    }

    /// Takes the file as it is on disk now; undo brings back what was open.
    pub fn load_disk(&mut self) -> Result<(), String> {
        let (file, bytes) = read(&self.path)?;
        self.checkpoint();
        self.saved = file.to_json();
        self.file = file;
        self.disk = Some(bytes);
        (self.dirty, self.conflict) = (false, false);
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
            // A control point's spline scales each axis by itself (sdf_model's `spline_rows`).
            if group.kind == "spline" {
                d = into_frame(&euler_matrix(group.rotation), d);
                d = [0, 1, 2].map(|k| d[k] / scale(group.scale[k]));
            } else {
                d = into_frame(&node_frame(group.rotation, group.scale), d);
                let s = scale(group.scale[0].abs());
                d = d.map(|x| x / s);
            }
            let Some(children) = group.children.as_ref() else { return false };
            nodes = children;
        }
        let Some(node) = self.node_mut(r) else { return false };
        node.position = [0, 1, 2].map(|k| node.position[k] + d[k]);
        true
    }
}

// ---- structure: add, delete, duplicate, reorder, group, regroup, layers ------------------------------------------------
// Each is one undo step (`Doc::atomic`) and returns where the node is afterwards, so the selection can follow it.

type V3 = [f64; 3];
type M3 = [[f64; 3]; 3];

/// A child frame inside its parent: `p_parent = t + r · (s · p_child)` (composer.rs `Xf`).
#[derive(Clone, Copy)]
struct Xf {
    t: V3,
    r: M3,
    s: f64,
}

const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn rot(r: &M3, v: V3) -> V3 {
    [0, 1, 2].map(|i| r[i][0] * v[0] + r[i][1] * v[1] + r[i][2] * v[2])
}

fn transpose(m: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}

fn apply(x: &Xf, p: V3) -> V3 {
    let r = rot(&x.r, p.map(|v| v * x.s));
    [0, 1, 2].map(|k| x.t[k] + r[k])
}

fn compose(outer: &Xf, inner: &Xf) -> Xf {
    Xf { t: apply(outer, inner.t), r: multiply(&outer.r, &inner.r), s: outer.s * inner.s }
}

fn inverse(x: &Xf) -> Xf {
    let r = transpose(&x.r);
    Xf { t: rot(&r, x.t).map(|v| -v / x.s), r, s: 1.0 / x.s }
}

fn group_frame(n: &Node) -> Xf {
    Xf { t: n.position, r: node_frame(n.rotation, n.scale), s: if n.scale[0] == 0.0 { 1.0 } else { n.scale[0].abs() } }
}

/// Where the list of nodes at `parent` (groups from the layer's top) sits in the file's world.
fn frame_of(file: &SdfFile, layer: usize, parent: &[usize]) -> Option<Xf> {
    let l = file.layers.get(layer)?;
    let mut frame = Xf { t: l.position, r: euler_matrix(l.rotation), s: if l.scale[0] == 0.0 { 1.0 } else { l.scale[0] } };
    let mut nodes = &file.assemblies.get(l.assembly)?.shapes;
    for &i in parent {
        let group = nodes.get(i)?;
        frame = compose(&frame, &group_frame(group));
        nodes = group.children.as_ref()?;
    }
    Some(frame)
}

/// `node` as it must be written to look as it does inside `frame`: itself when the frame changes nothing, else inside a
/// group that is the frame, which takes over how the node combines with what came before (composer.rs `placed`).
fn placed(node: Node, frame: &Xf) -> Node {
    let off = frame.t.iter().map(|v| v.abs()).chain((0..9).map(|i| (frame.r[i / 3][i % 3] - IDENTITY[i / 3][i % 3]).abs())).fold((frame.s - 1.0).abs(), f64::max);
    if off < 1e-9 {
        return node;
    }
    let mut group = new_group();
    group.name = if node.name.is_empty() { "Group".into() } else { node.name.clone() };
    for key in ["mode", "blend", "blend_strength", "chamfer"] {
        if let Some(value) = node.params.get(key) {
            group.params.insert(key.into(), value.clone());
        }
    }
    // The two blend settings are lengths, and the group is outside the frame's scale.
    for key in ["blend", "blend_strength"] {
        if let Some(value) = node.number(key) {
            group.set(key, value * frame.s.abs());
        }
    }
    let mut r = frame.r;
    let c = |i: usize| [r[0][i], r[1][i], r[2][i]];
    let det = c(0)[0] * (c(1)[1] * c(2)[2] - c(1)[2] * c(2)[1]) - c(0)[1] * (c(1)[0] * c(2)[2] - c(1)[2] * c(2)[0]) + c(0)[2] * (c(1)[0] * c(2)[1] - c(1)[1] * c(2)[0]);
    group.scale = [frame.s; 3];
    // A mirrored frame is written as a rotation with a negative Z scale.
    if det < 0.0 {
        r.iter_mut().for_each(|row| row[2] = -row[2]);
        group.scale[2] = -frame.s;
    }
    group.rotation = euler_from_matrix(&r);
    group.position = frame.t;
    group.children = Some(vec![node]);
    group
}

/// A new shape with the desktop Composer's defaults (composer.rs `new_shape`).
pub fn new_shape(brush: &str) -> Node {
    use serde_json::json;
    let mut params = serde_json::Map::new();
    for (key, value) in [
        ("mode", json!("add")), ("chamfer", json!(false)), ("blend", json!(0.02)), ("blend_strength", json!(0.0)),
        ("mirror_x", json!(false)), ("mirror_y", json!(false)), ("mirror_z", json!(false)), ("mirror_blend", json!(0)),
        ("brush", json!(brush)), ("bevel", json!(0.0)), ("round", json!(0.1)), ("thickness", json!(1)), ("cone", json!(0)),
        ("star", json!(0)), ("points", json!(6)), ("repeat_mode", json!("linear")), ("linear_repeats", json!([1, 1, 1])),
        ("steps", json!([1.5, 1.5, 1.5])), ("radial_repeats", json!(1)), ("radius", json!(1.5)), ("repeat_axis", json!("x")),
    ] {
        params.insert(key.into(), value);
    }
    let label = crate::panels::BRUSHES.iter().find(|(id, _)| *id == brush).map_or("Shape", |(_, label)| label);
    Node { name: label.to_string(), hidden: false, kind: "shape".into(), position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], color: [0.8; 3], params, children: None }
}

/// An empty group (composer.rs `new_group`).
pub fn new_group() -> Node {
    use serde_json::json;
    let mut params = serde_json::Map::new();
    for (key, value) in [("mode", json!("add")), ("chamfer", json!(false)), ("blend", json!(0.02)), ("blend_strength", json!(0.0)), ("tint", json!(false))] {
        params.insert(key.into(), value);
    }
    Node { name: "Group".into(), hidden: false, kind: "group".into(), position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], color: [0.8; 3], params, children: Some(vec![]) }
}

/// A spline's control point: a ball `size` across at `position` in the spline's frame (composer.rs `new_control_point`).
pub fn new_control_point(position: V3, size: f64) -> Node {
    let mut params = serde_json::Map::new();
    params.insert("smooth".into(), false.into());
    params.insert("tint".into(), false.into());
    Node { name: String::new(), hidden: false, kind: "control_point".into(), position, rotation: [0.0; 3], scale: [size; 3], color: [0.8; 3], params, children: None }
}

/// A spline of three points (composer.rs `new_spline`), `size` times as big.
pub fn new_spline(size: f64) -> Node {
    use serde_json::json;
    let mut params = serde_json::Map::new();
    for (key, value) in [
        ("mode", json!("add")), ("chamfer", json!(false)), ("blend", json!(0.02)), ("blend_strength", json!(0.0)),
        ("mirror_x", json!(false)), ("mirror_y", json!(false)), ("mirror_z", json!(false)), ("mirror_blend", json!(0)),
        ("brush", json!("sphere")), ("curvature", json!(1)), ("spline_behavior", json!("precise")),
    ] {
        params.insert(key.into(), value);
    }
    let points = [[-0.6, -0.1, 0.0], [0.0, 0.2, 0.0], [0.6, -0.1, 0.0]].map(|p: V3| new_control_point(p.map(|x| x * size), 0.3 * size));
    Node { name: "Spline".into(), hidden: false, kind: "spline".into(), position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], color: [0.8; 3], params, children: Some(points.to_vec()) }
}

/// A new layer over assembly `assembly` (composer.rs `new_layer`).
fn new_layer(name: &str, assembly: usize) -> crate::sdf_file::Layer {
    use serde_json::json;
    let mut extra = serde_json::Map::new();
    for (key, value) in [("image", json!("")), ("roughness", json!(0.3)), ("metallic", json!(0)), ("emissive", json!(0)), ("ior", json!(1)), ("transparency", json!(0)), ("image_opacity", json!(1))] {
        extra.insert(key.into(), value);
    }
    crate::sdf_file::Layer { name: name.into(), assembly, hidden: false, position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], extra }
}

impl Doc {
    /// One undoable change of structure: `op` may change anything; when it returns None the file is put back as it was and
    /// no undo step is made.
    fn atomic<R>(&mut self, op: impl FnOnce(&mut Doc) -> Option<R>) -> Option<R> {
        let before = self.file.clone();
        match op(self) {
            Some(r) => {
                self.undo.push(before);
                self.redo.clear();
                self.touch();
                Some(r)
            }
            None => {
                self.file = before;
                None
            }
        }
    }

    /// The list of nodes inside the groups `parent` of a layer (its top level when empty).
    fn list_mut(&mut self, layer: usize, parent: &[usize]) -> Option<&mut Vec<Node>> {
        let assembly = self.file.layers.get(layer)?.assembly;
        let mut list = &mut self.file.assemblies.get_mut(assembly)?.shapes;
        for &i in parent {
            list = list.get_mut(i)?.children.as_mut()?;
        }
        Some(list)
    }

    /// Adds `node` where the desktop Composer would: inside the selected group, else after the selected node, else at the
    /// end of `layer`. `world` (file coordinates) and `size` (file units; 0 keeps the node's scale) place it, written in
    /// the frame of the list it lands in. Returns its path.
    pub fn add_near(&mut self, layer: usize, selected: Option<&NodeRef>, mut node: Node, world: V3, size: f64) -> Option<NodeRef> {
        // Nothing but points goes into a spline: with a point selected, the node goes after its spline.
        let spline = selected.filter(|r| self.is_point(r)).map(|r| NodeRef { layer: r.layer, path: r.path[..r.path.len() - 1].to_vec() });
        let selected = spline.as_ref().or(selected);
        self.atomic(|doc| {
            let (layer, parent, at) = match selected.and_then(|r| doc.node(r).map(|n| (r, n.kind == "group"))) {
                Some((r, true)) => (r.layer, r.path.clone(), usize::MAX),
                Some((r, false)) => (r.layer, r.path[..r.path.len() - 1].to_vec(), r.path[r.path.len() - 1] + 1),
                None => (layer, Vec::new(), usize::MAX),
            };
            let frame = frame_of(&doc.file, layer, &parent)?;
            node.position = into_frame(&frame.r, [0, 1, 2].map(|k| world[k] - frame.t[k])).map(|v| v / frame.s);
            if size > 0.0 {
                node.scale = [size / frame.s.abs(); 3];
            }
            let list = doc.list_mut(layer, &parent)?;
            let index = at.min(list.len());
            list.insert(index, node);
            Some(NodeRef { layer, path: [parent, vec![index]].concat() })
        })
    }

    /// Adds `node` at the end of `layer`, `size` across, centred on `at` (file coordinates) with its own +Y along
    /// `normal`, whatever the layer's placement. One undo step. Returns its path.
    pub fn add_on_surface(&mut self, layer: usize, node: Node, at: V3, normal: V3, size: f64) -> Option<NodeRef> {
        let frame = frame_of(&self.file, layer, &[])?;
        let r = self.add_near(layer, None, node, at, size)?;
        let local = multiply(&transpose(&frame.r), &upright(normal));
        self.node_mut(&r)?.rotation = euler_from_matrix(&local).map(|a| if a.abs() < 1e-12 { 0.0 } else { a });
        Some(r)
    }

    /// Deletes a node. Returns what to select next, as the desktop does: the node above it, else the one that took its place,
    /// else its group, else nothing.
    pub fn delete_node(&mut self, r: &NodeRef) -> Option<Option<NodeRef>> {
        self.atomic(|doc| {
            if doc.is_last_points(r) {
                return None;
            }
            let (index, parent) = (*r.path.last()?, &r.path[..r.path.len() - 1]);
            let list = doc.list_mut(r.layer, parent)?;
            if index >= list.len() {
                return None;
            }
            list.remove(index);
            let remaining = list.len();
            let path = if index > 0 {
                [parent, &[index - 1]].concat()
            } else if remaining > 0 {
                [parent, &[0]].concat()
            } else {
                parent.to_vec()
            };
            Some((!path.is_empty()).then(|| NodeRef { layer: r.layer, path }))
        })
    }

    /// Copies a node right after itself, moved by `offset` (file units) so the copy can be seen. Returns the copy.
    pub fn duplicate_node(&mut self, r: &NodeRef, offset: V3) -> Option<NodeRef> {
        self.atomic(|doc| {
            let copy = doc.node(r)?.clone();
            let (index, parent) = (*r.path.last()?, &r.path[..r.path.len() - 1]);
            doc.list_mut(r.layer, parent)?.insert(index + 1, copy);
            let new = NodeRef { layer: r.layer, path: [parent, &[index + 1]].concat() };
            doc.move_node(&new, offset);
            Some(new)
        })
    }

    /// Deletes several nodes of one layer, none inside another: one undo step.
    pub fn delete_nodes(&mut self, nodes: &[NodeRef]) -> bool {
        self.atomic(|doc| {
            // From the end, so the paths still to go keep their places.
            let mut nodes = nodes.to_vec();
            nodes.sort_by(|a, b| b.path.cmp(&a.path));
            for r in &nodes {
                if doc.is_last_points(r) {
                    return None;
                }
                let (&index, parent) = r.path.split_last()?;
                let list = doc.list_mut(r.layer, parent)?;
                if index >= list.len() {
                    return None;
                }
                list.remove(index);
            }
            Some(())
        })
        .is_some()
    }

    /// `duplicate_node` for several nodes of one layer, none inside another: one undo step. Returns the copies, in the
    /// order given.
    pub fn duplicate_nodes(&mut self, nodes: &[NodeRef], offset: V3) -> Option<Vec<NodeRef>> {
        self.atomic(|doc| {
            let mut order: Vec<usize> = (0..nodes.len()).collect();
            order.sort_by(|&a, &b| nodes[b].path.cmp(&nodes[a].path));
            let mut copies: Vec<Option<NodeRef>> = vec![None; nodes.len()];
            for i in order {
                let r = &nodes[i];
                let copy = doc.node(r)?.clone();
                let (&index, parent) = r.path.split_last()?;
                doc.list_mut(r.layer, parent)?.insert(index + 1, copy);
                // The copies made so far that come after this one move along.
                for made in copies.iter_mut().flatten() {
                    if made.path.len() > parent.len() && made.path.starts_with(parent) && made.path[parent.len()] > index {
                        made.path[parent.len()] += 1;
                    }
                }
                let new = NodeRef { layer: r.layer, path: [parent, &[index + 1]].concat() };
                doc.move_node(&new, offset);
                copies[i] = Some(new);
            }
            copies.into_iter().collect()
        })
    }

    /// Swaps a node with the one before it (`down` false: applied earlier) or after it.
    pub fn reorder(&mut self, r: &NodeRef, down: bool) -> Option<NodeRef> {
        self.atomic(|doc| {
            let (index, parent) = (*r.path.last()?, &r.path[..r.path.len() - 1]);
            let list = doc.list_mut(r.layer, parent)?;
            let target = if down { index + 1 } else { index.checked_sub(1)? };
            if target >= list.len() {
                return None;
            }
            list.swap(index, target);
            Some(NodeRef { layer: r.layer, path: [parent, &[target]].concat() })
        })
    }

    /// Wraps a node in a new group of its own; returns the node inside it.
    pub fn group_node(&mut self, r: &NodeRef) -> Option<NodeRef> {
        if self.is_point(r) {
            return None;
        }
        self.atomic(|doc| {
            let (index, parent) = (*r.path.last()?, &r.path[..r.path.len() - 1]);
            let list = doc.list_mut(r.layer, parent)?;
            let inner = list.get(index)?.clone();
            let mut group = new_group();
            group.children = Some(vec![inner]);
            list[index] = group;
            Some(NodeRef { layer: r.layer, path: [parent, &[index, 0]].concat() })
        })
    }

    /// Takes a node out of its list and writes it into `into` (layer, group path) before what is at `at` there now (past
    /// the last: at the end), keeping it where it is in the scene: wrapped in a group when the two lists' frames differ. Returns its path there. `r` and `into` are read before
    /// anything is removed, so `into` is a path in the file as it is now.
    fn relocate(&mut self, r: &NodeRef, into: (usize, Vec<usize>), mut at: usize) -> Option<NodeRef> {
        let node = self.node(r)?.clone();
        if node.kind == "control_point" || (r.layer == into.0 && into.1.starts_with(&r.path)) {
            return None;
        }
        let from = frame_of(&self.file, r.layer, &r.path[..r.path.len() - 1])?;
        let to = frame_of(&self.file, into.0, &into.1)?;
        let node = placed(node, &compose(&inverse(&to), &from));
        // Removing the node shifts later siblings: the target path moves with them.
        let (index, parent) = (*r.path.last()?, &r.path[..r.path.len() - 1]);
        // So does the place in the same list.
        if into.0 == r.layer && into.1 == parent && at > index && at != usize::MAX {
            at -= 1;
        }
        let mut target = into.1;
        if into.0 == r.layer && target.len() >= r.path.len() && target[..parent.len()] == *parent && target[parent.len()] > index {
            target[parent.len()] -= 1;
        }
        self.list_mut(r.layer, parent)?.remove(index);
        let list = self.list_mut(into.0, &target)?;
        let at = at.min(list.len());
        list.insert(at, node);
        Some(NodeRef { layer: into.0, path: [target, vec![at]].concat() })
    }

    /// A node dragged in the tree and let go: before or after the node at `onto` in `layer`, or in the middle of it (into
    /// a group; a shape and the dragged node go into a new group, as on desktop). `onto` None: the end of the layer. It
    /// stays where it is in the scene. None, and no undo step, when that changes nothing or cannot be done.
    pub fn drop_node(&mut self, from: &NodeRef, layer: usize, onto: Option<&[usize]>, zone: Zone) -> Option<NodeRef> {
        self.atomic(|doc| {
            let before = doc.file.clone();
            // Layers showing the same shapes: their paths are the same nodes.
            if from.layer != layer && doc.file.layers.get(from.layer)?.assembly == doc.file.layers.get(layer)?.assembly {
                return None;
            }
            let new = match onto {
                None => doc.relocate(from, (layer, Vec::new()), usize::MAX)?,
                Some(onto) => {
                    if layer == from.layer && onto.starts_with(&from.path) {
                        return None;
                    }
                    let target = NodeRef { layer, path: onto.to_vec() };
                    if doc.is_point(&target) {
                        return None;
                    }
                    let group = doc.node(&target)?.kind == "group";
                    let (&index, parent) = onto.split_last()?;
                    match zone {
                        Zone::Inside => {
                            if !group {
                                let list = doc.list_mut(layer, parent)?;
                                let mut wrap = new_group();
                                wrap.children = Some(vec![list.get(index)?.clone()]);
                                list[index] = wrap;
                            }
                            doc.relocate(from, (layer, onto.to_vec()), usize::MAX)?
                        }
                        Zone::Before => doc.relocate(from, (layer, parent.to_vec()), index)?,
                        Zone::After => doc.relocate(from, (layer, parent.to_vec()), index + 1)?,
                    }
                }
            };
            (doc.file != before).then_some(new)
        })
    }

    /// Moves a node into the group right before it, else right after it (as its last child), staying where it is in the scene.
    pub fn indent(&mut self, r: &NodeRef) -> Option<NodeRef> {
        self.atomic(|doc| {
            let (index, parent) = (*r.path.last()?, &r.path[..r.path.len() - 1]);
            let list = doc.list_mut(r.layer, parent)?;
            let is_group = |i: usize| list.get(i).is_some_and(|n| n.kind == "group");
            let group = if index > 0 && is_group(index - 1) { index - 1 } else if is_group(index + 1) { index + 1 } else { return None };
            doc.relocate(r, (r.layer, [parent, &[group]].concat()), usize::MAX)
        })
    }

    /// Moves a node out of its group to just after it, staying where it is in the scene.
    pub fn outdent(&mut self, r: &NodeRef) -> Option<NodeRef> {
        if self.is_point(r) {
            return None;
        }
        self.atomic(|doc| {
            let n = r.path.len();
            if n < 2 {
                return None;
            }
            let grand = &r.path[..n - 2];
            let node = doc.node(r)?.clone();
            let from = frame_of(&doc.file, r.layer, &r.path[..n - 1])?;
            let to = frame_of(&doc.file, r.layer, grand)?;
            let node = placed(node, &compose(&inverse(&to), &from));
            doc.list_mut(r.layer, &r.path[..n - 1])?.remove(r.path[n - 1]);
            let list = doc.list_mut(r.layer, grand)?;
            let at = (r.path[n - 2] + 1).min(list.len());
            list.insert(at, node);
            Some(NodeRef { layer: r.layer, path: [grand, &[at]].concat() })
        })
    }

    /// Moves a node to the end of layer `to` (a new layer when `to` is past the last), staying where it is in the scene. Not
    /// into a layer that shows the same shapes.
    pub fn move_to_layer(&mut self, r: &NodeRef, to: usize) -> Option<NodeRef> {
        self.atomic(|doc| {
            let to = to.min(doc.file.layers.len());
            if to == r.layer || doc.file.layers.get(to).zip(doc.file.layers.get(r.layer)).is_some_and(|(a, b)| a.assembly == b.assembly) {
                return None;
            }
            if to == doc.file.layers.len() {
                doc.add_layer_unrecorded();
            }
            doc.relocate(r, (to, Vec::new()), usize::MAX)
        })
    }

    fn add_layer_unrecorded(&mut self) -> usize {
        self.file.assemblies.push(crate::sdf_file::Assembly { resolution: 6, shapes: Vec::new(), extra: serde_json::Map::new() });
        let name = format!("Layer {}", self.file.layers.len() + 1);
        self.file.layers.push(new_layer(&name, self.file.assemblies.len() - 1));
        self.file.layers.len() - 1
    }

    /// A new empty layer; returns its index.
    pub fn add_layer(&mut self) -> usize {
        self.atomic(|doc| Some(doc.add_layer_unrecorded())).unwrap()
    }

    /// Removes a layer, and its shapes unless another layer shows them too (composer.rs `delete_layer`). Never the
    /// last one.
    pub fn delete_layer(&mut self, layer: usize) -> bool {
        self.atomic(|doc| {
            if doc.file.layers.len() <= 1 || layer >= doc.file.layers.len() {
                return None;
            }
            let removed = doc.file.layers.remove(layer);
            if removed.assembly < doc.file.assemblies.len() && !doc.file.layers.iter().any(|l| l.assembly == removed.assembly) {
                doc.file.assemblies.remove(removed.assembly);
                for l in doc.file.layers.iter_mut().filter(|l| l.assembly > removed.assembly) {
                    l.assembly -= 1;
                }
            }
            Some(())
        })
        .is_some()
    }

    pub fn rename_layer(&mut self, layer: usize, name: &str) -> bool {
        self.atomic(|doc| {
            let l = doc.file.layers.get_mut(layer).filter(|l| l.name != name)?;
            l.name = name.into();
            Some(())
        })
        .is_some()
    }
}

// ---- gizmo: rotate and scale ------------------------------------------------------------------------------------------

// ---- splines ---------------------------------------------------------------------------------------------------------
impl Doc {
    pub fn is_point(&self, r: &NodeRef) -> bool {
        self.node(r).is_some_and(|n| n.kind == "control_point")
    }

    /// A spline keeps at least two points.
    fn is_last_points(&self, r: &NodeRef) -> bool {
        self.is_point(r) && self.node(&NodeRef { layer: r.layer, path: r.path[..r.path.len() - 1].to_vec() }).is_some_and(|s| s.children().len() <= 2)
    }

    /// Where a node's origin is in the file's world; a control point's too.
    pub fn origin(&self, r: &NodeRef) -> Option<V3> {
        if !self.is_point(r) {
            return self.node_axes(r).map(|a| a.0);
        }
        let (_, parent) = r.path.split_last()?;
        let spline = self.node(&NodeRef { layer: r.layer, path: parent.to_vec() })?;
        let frame = frame_of(&self.file, r.layer, &parent[..parent.len().checked_sub(1)?])?;
        let point = self.node(r)?;
        let q = rot(&euler_matrix(spline.rotation), [0, 1, 2].map(|k| point.position[k] * spline.scale[k]));
        Some(apply(&frame, [0, 1, 2].map(|k| spline.position[k] + q[k])))
    }

    /// Adds a control point after the selected point (halfway to the next one, or on past the last), or at the end of
    /// the selected spline (composer.rs `add_point`). Returns it.
    pub fn add_point(&mut self, r: &NodeRef) -> Option<NodeRef> {
        let (spline, after) = match self.node(r)?.kind.as_str() {
            "control_point" => (r.path[..r.path.len() - 1].to_vec(), r.path.last().copied()),
            "spline" => (r.path.clone(), None),
            _ => return None,
        };
        self.atomic(|doc| {
            let points = doc.list_mut(r.layer, &spline)?;
            let at = after.unwrap_or(points.len().checked_sub(1)?);
            let last = points.get(at)?;
            let point = match points.get(at + 1) {
                Some(next) => new_control_point([0, 1, 2].map(|k| 0.5 * (last.position[k] + next.position[k])), 0.5 * (last.scale[0].abs() + next.scale[0].abs())),
                None => {
                    let step = if at > 0 { [0, 1, 2].map(|k| last.position[k] - points[at - 1].position[k]) } else { [0.5, 0.0, 0.0] };
                    new_control_point([0, 1, 2].map(|k| last.position[k] + step[k]), last.scale[0].abs())
                }
            };
            points.insert(at + 1, point);
            Some(NodeRef { layer: r.layer, path: [spline.clone(), vec![at + 1]].concat() })
        })
    }

    /// A new spline at the end of `layer` through `points` (file coordinates), `radius` thick. Returns its path.
    pub fn add_spline(&mut self, layer: usize, points: &[V3], radius: f64) -> Option<NodeRef> {
        if points.len() < 2 {
            return None;
        }
        let frame = frame_of(&self.file, layer, &[])?;
        let local: Vec<V3> = points.iter().map(|p| into_frame(&frame.r, [0, 1, 2].map(|k| p[k] - frame.t[k])).map(|v| v / frame.s)).collect();
        let middle = [0, 1, 2].map(|k| local.iter().map(|p| p[k]).sum::<f64>() / local.len() as f64);
        let mut spline = new_spline(1.0);
        spline.position = middle;
        spline.children = Some(local.iter().map(|p| new_control_point([0, 1, 2].map(|k| p[k] - middle[k]), 2.0 * radius / frame.s.abs())).collect());
        self.atomic(|doc| {
            let list = doc.list_mut(layer, &[])?;
            list.push(spline);
            Some(NodeRef { layer, path: vec![list.len() - 1] })
        })
    }
}

impl Doc {
    /// Where a node's own origin is in the file's world, and its own axes there (the gizmo's rotate and scale handles).
    /// None for a spline's control point, which has neither a rotation nor a scale of its own.
    pub fn node_axes(&self, r: &NodeRef) -> Option<(V3, [V3; 3])> {
        let node = self.node(r).filter(|n| n.kind != "control_point")?;
        let frame = frame_of(&self.file, r.layer, &r.path[..r.path.len() - 1])?;
        let local = euler_matrix(node.rotation);
        Some((apply(&frame, node.position), [0, 1, 2].map(|i| rot(&frame.r, [local[0][i], local[1][i], local[2][i]]))))
    }

    /// The scale of a node's parent frame (layer and groups): its own units to world units.
    pub fn parent_scale(&self, r: &NodeRef) -> f64 {
        r.path.split_last().and_then(|(_, parent)| frame_of(&self.file, r.layer, parent)).map_or(1.0, |f| f.s.abs().max(1e-9))
    }

    /// Turns a node by `angle` (radians, right-handed) about the world direction `axis` through its own origin, whatever
    /// the rotation (or mirroring) of its layer and groups: `R' = Pᵀ · Q · P · R`.
    pub fn rotate_node(&mut self, r: &NodeRef, axis: V3, angle: f64) -> bool {
        let Some(frame) = r.path.split_last().and_then(|(_, parent)| frame_of(&self.file, r.layer, parent)) else { return false };
        let Some(node) = self.node_mut(r) else { return false };
        let local = multiply(&transpose(&frame.r), &multiply(&axis_angle(axis, angle), &frame.r));
        node.rotation = euler_from_matrix(&multiply(&local, &euler_matrix(node.rotation))).map(|a| if a.abs() < 1e-12 { 0.0 } else { a });
        true
    }

    /// `rotate_node` about the world point `pivot` instead of the node's origin: the origin goes round it.
    pub fn rotate_about(&mut self, r: &NodeRef, axis: V3, angle: f64, pivot: V3) -> bool {
        let Some((origin, _)) = self.node_axes(r) else { return false };
        let from = [0, 1, 2].map(|k| origin[k] - pivot[k]);
        let to = rot(&axis_angle(axis, angle), from);
        self.rotate_node(r, axis, angle) && self.move_node(r, [0, 1, 2].map(|k| to[k] - from[k]))
    }

    /// After a group's scale has grown by `factor`: moves it so that it grew about the world point `pivot`.
    pub fn grown_about(&mut self, r: &NodeRef, factor: f64, pivot: V3) -> bool {
        let Some((origin, _)) = self.node_axes(r) else { return false };
        self.move_node(r, [0, 1, 2].map(|k| (origin[k] - pivot[k]) * (factor - 1.0)))
    }
}

/// Where the ray from `eye` along `d` meets the plane across world axis `normal` through `at`. None when it runs along
/// the plane or away from it.
fn on_plane(eye: V3, d: V3, at: V3, normal: usize) -> Option<V3> {
    let t = (at[normal] - eye[normal]) / d[normal];
    (d[normal].abs() > 1e-6 && t > 0.0).then(|| [0, 1, 2].map(|k| eye[k] + d[k] * t))
}

/// How far a drag in the plane across world axis `normal` (through `at`) moves, from the ray `from` to the ray `to`.
pub fn plane_delta(eye: V3, from: V3, to: V3, at: V3, normal: usize) -> Option<V3> {
    let (a, b) = (on_plane(eye, from, at, normal)?, on_plane(eye, to, at, normal)?);
    let mut delta = [0, 1, 2].map(|k| b[k] - a[k]);
    delta[normal] = 0.0;
    Some(delta)
}

/// The angle (right-handed about world axis `axis` through `at`) a drag on that axis's ring turns by: between the points
/// of the ring's plane under the pointer before and after, so the shape follows the pen.
pub fn plane_turn(eye: V3, from: V3, to: V3, at: V3, axis: usize) -> Option<f64> {
    let (a, b) = (on_plane(eye, from, at, axis)?, on_plane(eye, to, at, axis)?);
    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
    let (a, b) = ([a[u] - at[u], a[v] - at[v]], [b[u] - at[u], b[v] - at[v]]);
    Some((a[0] * b[1] - a[1] * b[0]).atan2(a[0] * b[0] + a[1] * b[1]))
}

/// A rotation that takes +Y to `normal` (none for +Y itself).
fn upright(normal: V3) -> M3 {
    let unit = |v: V3| {
        let l = v.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
        v.map(|x| x / l)
    };
    let cross = |a: V3, b: V3| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let y = unit(normal);
    let x = unit(cross(y, if y[2].abs() < 0.99 { [0.0, 0.0, 1.0] } else { [0.0, 1.0, 0.0] }));
    let z = cross(x, y);
    [0, 1, 2].map(|i| [x[i], y[i], z[i]])
}

/// The rotation by `angle` about the direction `axis` (Rodrigues).
fn axis_angle(axis: V3, angle: f64) -> M3 {
    let l = axis.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-12);
    let [x, y, z] = axis.map(|v| v / l);
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    [[t * x * x + c, t * x * y - s * z, t * x * z + s * y], [t * x * y + s * z, t * y * y + c, t * y * z - s * x], [t * x * z - s * y, t * y * z + s * x, t * z * z + c]]
}

fn multiply(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// A node's scale after a gizmo drag that began at `start`, as the desktop Composer's: with an axis, `amount` is added to
/// that side's length; without, every side is multiplied by `e^amount`. Signs (flips) are kept.
pub fn scaled(start: V3, axis: Option<usize>, amount: f64) -> V3 {
    match axis {
        Some(k) => {
            let mut s = start;
            s[k] = (start[k].abs() + amount).max(0.001).copysign(start[k]);
            s
        }
        None => start.map(|v| (v.abs() * amount.exp()).max(0.001).copysign(v)),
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
/// With several nodes selected: what was changed on the first (`old` to `new`) is done to `to` as well, setting by
/// setting (composer.rs `copy_setting`). A flip flips each about its own position.
pub fn copy_changes(old: &Node, new: &Node, to: &mut Node) {
    for axis in 0..3 {
        let mut flipped = old.clone();
        flip_node(&mut flipped, axis);
        if flipped == *new {
            flip_node(to, axis);
            return;
        }
    }
    for k in 0..3 {
        if new.position[k] != old.position[k] {
            to.position[k] = new.position[k];
        }
        if new.rotation[k] != old.rotation[k] {
            to.rotation[k] = new.rotation[k];
        }
        if new.scale[k] != old.scale[k] {
            let size = new.scale[k].abs();
            if to.kind == "group" {
                // A group has one scale.
                to.scale = to.scale.map(|s| size.copysign(s));
            } else {
                to.scale[k] = size.copysign(to.scale[k]);
            }
        }
    }
    if new.color != old.color && to.kind != "group" {
        to.color = new.color;
    }
    for (key, value) in &new.params {
        if old.params.get(key) != Some(value) && (to.params.contains_key(key) || to.kind == new.kind) {
            to.params.insert(key.clone(), value.clone());
        }
    }
}

fn euler_from_matrix(m: &[[f64; 3]; 3]) -> [f64; 3] {
    let y = (-m[2][0]).clamp(-1.0, 1.0).asin();
    if y.cos().abs() > 1e-6 { [m[2][1].atan2(m[2][2]), y, m[1][0].atan2(m[0][0])] } else { [(-m[1][2]).atan2(m[1][1]), y, 0.0] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::Model;

    fn sphere(name: &str, at: [f64; 3]) -> String {
        format!(
            r#"{{"name":"{name}","hidden":false,"type":"shape","position":[{},{},{}],"rotation":[0,0,0],"scale":[0.5,0.5,0.5],"color":[1,1,1],
            "mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,"mirror_z":false,"mirror_blend":0,
            "brush":"sphere","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,"repeat_mode":"linear",
            "linear_repeats":[1,1,1],"steps":[1,1,1],"radial_repeats":1,"radius":1,"repeat_axis":"x"}}"#,
            at[0], at[1], at[2]
        )
    }

    /// Layer 0: a, a rotated and scaled group g (c, d), e. Layer 1, placed elsewhere: f.
    fn tree_doc() -> Doc {
        let json = format!(
            r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[
              {{"resolution":5,"shapes":[{},
                {{"name":"g","hidden":false,"type":"group","position":[3,0,0],"rotation":[0.2,0.5,0],"scale":[1.5,1.5,1.5],"color":[1,1,1],"mode":"add","blend":0,"children":[{},{}]}},
                {},{}]}},
              {{"resolution":5,"shapes":[{}]}}],
            "layers":[{{"name":"L0","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}},
                      {{"name":"L1","assembly":1,"hidden":false,"position":[0,0,6],"rotation":[0,0.7,0],"scale":[2,2,2]}}]}}"#,
            sphere("a", [0.0, 0.0, 0.0]), sphere("c", [0.0, 0.0, 0.0]), sphere("d", [0.0, 2.0, 0.0]), sphere("e", [-3.0, 0.0, 0.0]), sphere("h", [0.0, -3.0, 0.0]), sphere("f", [0.0, 1.0, 0.0])
        );
        Doc::new("t", SdfFile::from_json(&json).unwrap(), PathBuf::from("t.sdf"))
    }

    fn r(layer: usize, path: &[usize]) -> NodeRef {
        NodeRef { layer, path: path.to_vec() }
    }

    fn name(doc: &Doc, r: &NodeRef) -> String {
        doc.node(r).unwrap().name.clone()
    }

    /// The field's distance over a grid of probes: equal before and after means the scene looks the same.
    fn field(doc: &Doc) -> Vec<f64> {
        let model = Model::of(&doc.file);
        let mut out = Vec::new();
        for x in -5..=5 {
            for y in -4..=4 {
                for z in [-1.5, 0.0, 1.5, 4.0, 6.0, 8.0] {
                    out.push(model.distance([x as f64 * 0.9, y as f64 * 0.9, z]));
                }
            }
        }
        out
    }

    fn same(a: &[f64], b: &[f64], what: &str) {
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert!((x - y).abs() < 1e-6, "{what}: probe {i}: {x} vs {y}");
        }
    }

    /// The paths at which two JSON documents differ. Numbers compare by value (`1` is `1.0`), exactly.
    fn differences(a: &serde_json::Value, b: &serde_json::Value, at: &str, out: &mut Vec<String>) {
        use serde_json::Value::{Array, Number, Object};
        match (a, b) {
            (Object(a), Object(b)) => {
                for key in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                    match (a.get(key), b.get(key)) {
                        (Some(a), Some(b)) => differences(a, b, &format!("{at}/{key}"), out),
                        _ => out.push(format!("{at}/{key}")),
                    }
                }
            }
            (Array(a), Array(b)) if a.len() == b.len() => {
                for (i, (a, b)) in a.iter().zip(b).enumerate() {
                    differences(a, b, &format!("{at}/{i}"), out);
                }
            }
            (Number(a), Number(b)) if a.as_f64() == b.as_f64() => {}
            (a, b) if a == b => {}
            _ => out.push(at.into()),
        }
    }

    /// A shape added on a surface sits at the point, its own Y along the normal, also in a rotated and scaled layer;
    /// one undo takes it away.
    #[test]
    fn added_on_surface_follows_the_normal() {
        let mut doc = tree_doc();
        let before = doc.file.clone();
        for layer in [0, 1] {
            for normal in [[0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.48, -0.6, 0.64]] {
                let at = [1.0, 2.0, 3.0];
                let r = doc.add_on_surface(layer, new_shape("cylinder"), at, normal, 0.5).unwrap();
                let (centre, axes) = doc.node_axes(&r).unwrap();
                for k in 0..3 {
                    assert!((centre[k] - at[k]).abs() < 1e-9 && (axes[1][k] - normal[k]).abs() < 1e-9, "layer {layer}, {normal:?}: {centre:?} {:?}", axes[1]);
                }
                assert!((doc.node(&r).unwrap().scale[0] * doc.parent_scale(&r) - 0.5).abs() < 1e-9);
                assert!(doc.undo());
                assert_eq!(doc.file, before);
            }
        }
    }

    /// What a pen tap hits, pulled onto the surface: on the sphere `a` (radius 0.25 at the origin), normal outward. The
    /// shape placed there is centred on the surface as it was before.
    #[test]
    fn surface_point_and_normal() {
        let mut doc = tree_doc();
        let model = Model::of(&doc.file);
        let (p, n) = model.surface_at([0.153, 0.204, 0.001], 0.005);
        assert!(model.distance(p).abs() < 1e-4, "{p:?}");
        for k in 0..3 {
            assert!((n[k] - p[k] / 0.25).abs() < 1e-3, "{n:?} at {p:?}");
        }
        let r = doc.add_on_surface(0, new_shape("sphere"), p, n, 0.1).unwrap();
        assert!(model.distance(doc.node_axes(&r).unwrap().0).abs() < 1e-4);
    }

    /// Each bundled example saved without an edit is the same JSON as the original; after one move (each top-level node
    /// in turn) only that node's position differs.
    #[test]
    fn examples_save_losslessly() {
        let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/target/lossless-test"));
        for (name, text) in crate::viewport::EXAMPLES {
            let original: serde_json::Value = serde_json::from_str(text).unwrap();
            // An earlier run's file is one the new document must not write over.
            let _ = std::fs::remove_file(dir.join(format!("{name}.sdf")));
            let mut doc = Doc::new(name, SdfFile::from_json(text).unwrap(), dir.join(format!("{name}.sdf")));
            let saved = |doc: &mut Doc| {
                doc.save().unwrap();
                let mut out = Vec::new();
                differences(&original, &serde_json::from_str(&std::fs::read_to_string(&doc.path).unwrap()).unwrap(), "", &mut out);
                out
            };
            assert_eq!(saved(&mut doc), Vec::<String>::new(), "{name}: saved unedited");
            let assembly = doc.file.layers[0].assembly;
            for i in 0..doc.file.assemblies[assembly].shapes.len() {
                doc.checkpoint();
                assert!(doc.move_node(&r(0, &[i]), [0.1, 0.2, -0.3]));
                let changed = saved(&mut doc);
                let position = format!("/assemblies/{assembly}/shapes/{i}/position/");
                assert!(!changed.is_empty() && changed.iter().all(|p| p.starts_with(&position)), "{name}, node {i} moved: {changed:?}");
                // The long decimals an edit writes survive opening and saving again.
                let written = doc.file.to_json();
                assert_eq!(SdfFile::from_json(&written).unwrap().to_json(), written, "{name}, node {i}: second save");
                assert!(doc.undo());
                assert_eq!(saved(&mut doc), Vec::<String>::new(), "{name}: move of node {i} undone");
            }
        }
    }

    /// Every structure operation returns the node's new path, is one undo step that gives the file back exactly, and redo
    /// gives the result again.
    #[test]
    fn structure_ops_return_paths_and_undo_exactly() {
        let before = tree_doc().file;
        // (operation, expected name at the returned path)
        type Op = fn(&mut Doc) -> Option<NodeRef>;
        let ops: [(&str, Op, &str); 8] = [
            ("add", |d| d.add_near(0, Some(&r(0, &[0])), new_shape("cube"), [1.0, 0.0, 0.0], 0.5), "Cube"),
            ("add in group", |d| d.add_near(0, Some(&r(0, &[1])), new_shape("cube"), [1.0, 0.0, 0.0], 0.5), "Cube"),
            ("add to layer 1", |d| d.add_near(1, None, new_shape("cylinder"), [1.0, 0.0, 6.0], 0.5), "Cylinder"),
            ("duplicate", |d| d.duplicate_node(&r(0, &[1, 1]), [0.2, 0.0, 0.0]), "d"),
            ("reorder down", |d| d.reorder(&r(0, &[0]), true), "a"),
            ("group", |d| d.group_node(&r(0, &[0])), "a"),
            ("indent", |d| d.indent(&r(0, &[2])), "e"),
            ("to layer", |d| d.move_to_layer(&r(0, &[0]), 1), "a"),
        ];
        for (what, op, expect) in ops {
            let mut doc = Doc::new("t", before.clone(), PathBuf::from("t.sdf"));
            let new = op(&mut doc).unwrap_or_else(|| panic!("{what} failed"));
            assert_eq!(name(&doc, &new), expect, "{what}: {new:?}");
            assert_ne!(doc.file, before, "{what}");
            let after = doc.file.clone();
            assert!(doc.undo() && doc.file == before, "{what}: undo restores the file");
            assert!(!doc.can_undo(), "{what}: one undo step");
            assert!(doc.redo() && doc.file == after, "{what}: redo");
        }
        // Delete: the node above is selected next; the first of a list selects the one that took its place; the last of a
        // group selects the group.
        let mut doc = Doc::new("t", before.clone(), PathBuf::from("t.sdf"));
        assert_eq!(doc.delete_node(&r(0, &[2])), Some(Some(r(0, &[1]))));
        assert_eq!(doc.delete_node(&r(0, &[0])), Some(Some(r(0, &[0]))));
        assert_eq!(name(&doc, &r(0, &[0])), "g");
        assert_eq!(doc.delete_node(&r(0, &[0, 0])), Some(Some(r(0, &[0, 0]))));
        assert_eq!(doc.delete_node(&r(0, &[0, 0])), Some(Some(r(0, &[0]))));
        assert_eq!(doc.delete_node(&r(1, &[0])), Some(None));
        while doc.undo() {}
        assert_eq!(doc.file, before);
    }

    #[test]
    fn deleting_a_layer_undoes_exactly_and_never_takes_the_last() {
        let mut doc = tree_doc();
        let before = doc.file.clone();
        assert!(doc.delete_layer(0));
        // The second layer is left, with its own shapes.
        assert_eq!((doc.file.layers.len(), doc.file.assemblies.len()), (1, 1));
        assert_eq!(name(&doc, &r(0, &[0])), "f");
        assert!(!doc.delete_layer(0), "the last layer");
        assert!(doc.undo() && doc.file == before && !doc.can_undo());
        // Two layers showing the same shapes: deleting one keeps them.
        doc.file.layers[1].assembly = 0;
        assert!(doc.delete_layer(1));
        assert_eq!(doc.file.assemblies.len(), 2);
    }

    #[test]
    fn dragged_rows_land_where_dropped() {
        // Layer 0: a, g[c, d], e, h. Layer 1: f.
        let names = |d: &Doc, layer: usize, parent: &[usize]| -> Vec<String> {
            let mut d = Doc::new("t", d.file.clone(), PathBuf::from("t.sdf"));
            d.list_mut(layer, parent).unwrap().iter().map(|n| n.name.clone()).collect()
        };
        // (from, layer, onto, zone, name at the new path, list to look at, its names)
        type Case<'a> = (&'a [usize], usize, Option<&'a [usize]>, Zone, &'a str, (usize, &'a [usize]), &'a [&'a str]);
        let cases: [Case; 6] = [
            (&[0], 0, Some(&[2]), Zone::After, "a", (0, &[]), &["g", "e", "a", "h"]),
            (&[3], 0, Some(&[0]), Zone::Before, "h", (0, &[]), &["h", "a", "g", "e"]),
            (&[1, 1], 0, Some(&[1, 0]), Zone::Before, "d", (0, &[1]), &["d", "c"]),
            (&[0], 0, None, Zone::After, "a", (0, &[]), &["g", "e", "h", "a"]),
            // The same frame as the layer's: not wrapped. `a` leaves, so the group moves up.
            (&[0], 0, Some(&[3]), Zone::Before, "a", (0, &[]), &["g", "e", "a", "h"]),
            (&[2], 0, Some(&[0]), Zone::After, "e", (0, &[]), &["a", "e", "g", "h"]),
        ];
        for (from, layer, onto, zone, expect, (l, parent), list) in cases {
            let mut doc = tree_doc();
            let before = doc.file.clone();
            let new = doc.drop_node(&r(0, from), layer, onto, zone).unwrap();
            assert_eq!(name(&doc, &new), expect, "{from:?} {onto:?} {zone:?}");
            assert_eq!(names(&doc, l, parent), list, "{from:?} {onto:?} {zone:?}");
            assert!(doc.undo() && doc.file == before && !doc.can_undo());
        }
        // Into a group that comes after it, into one before it, and onto another layer: the scene stays as it was.
        for (from, layer, onto) in [(r(0, &[0]), 0, Some(vec![1])), (r(0, &[2]), 0, Some(vec![1])), (r(0, &[2]), 1, None), (r(0, &[1, 0]), 0, None)] {
            let mut doc = tree_doc();
            let (before, was) = (doc.file.clone(), field(&doc));
            let new = doc.drop_node(&from, layer, onto.as_deref(), Zone::Inside).unwrap();
            assert_eq!(new.layer, layer);
            same(&was, &field(&doc), "dropped");
            assert!(doc.undo() && doc.file == before && !doc.can_undo());
        }
        // Onto the middle of a shape: a new group of both.
        let mut doc = tree_doc();
        let new = doc.drop_node(&r(0, &[0]), 0, Some(&[2]), Zone::Inside).unwrap();
        assert_eq!(new, r(0, &[1, 1]));
        assert_eq!(names(&doc, 0, &[1]), ["e", "a"]);
        // Refused: onto itself, into its own group, and where it already is.
        let mut doc = tree_doc();
        let before = doc.file.clone();
        assert!(doc.drop_node(&r(0, &[1]), 0, Some(&[1]), Zone::Inside).is_none());
        assert!(doc.drop_node(&r(0, &[1]), 0, Some(&[1, 0]), Zone::Before).is_none());
        assert!(doc.drop_node(&r(0, &[0]), 0, Some(&[1]), Zone::Before).is_none());
        assert!(doc.drop_node(&r(0, &[3]), 0, None, Zone::After).is_none());
        assert!(doc.file == before && !doc.can_undo());
    }

    #[test]
    fn several_nodes_are_deleted_and_duplicated_in_one_step() {
        let mut doc = tree_doc();
        let before = doc.file.clone();
        // a, c (inside g) and e, in the order they were picked.
        let picked = [r(0, &[2]), r(0, &[0]), r(0, &[1, 0])];
        let copies = doc.duplicate_nodes(&picked, [0.2, 0.0, 0.0]).unwrap();
        assert_eq!(copies.iter().map(|c| name(&doc, c)).collect::<Vec<_>>(), ["e", "a", "c"]);
        assert_eq!(copies, [r(0, &[4]), r(0, &[1]), r(0, &[2, 1])]);
        assert!(doc.undo() && doc.file == before && !doc.can_undo());
        assert!(doc.delete_nodes(&picked));
        assert_eq!(name(&doc, &r(0, &[0])), "g");
        assert_eq!(name(&doc, &r(0, &[0, 0])), "d");
        assert_eq!(name(&doc, &r(0, &[1])), "h");
        assert!(doc.undo() && doc.file == before && !doc.can_undo());
        assert!(!doc.delete_nodes(&[r(0, &[0]), r(0, &[9])]) && doc.file == before && !doc.can_undo());
    }

    /// A refused operation changes nothing and leaves no undo step.
    #[test]
    fn refused_ops_leave_no_trace() {
        let mut doc = tree_doc();
        let before = doc.file.clone();
        assert!(doc.reorder(&r(0, &[0]), false).is_none());
        assert!(doc.reorder(&r(0, &[3]), true).is_none());
        assert!(doc.delete_node(&r(0, &[9])).is_none());
        assert!(doc.outdent(&r(0, &[0])).is_none());
        assert!(doc.indent(&r(0, &[0, 0])).is_none(), "no group beside it");
        assert!(doc.move_to_layer(&r(0, &[0]), 0).is_none());
        assert!(doc.rename_layer(0, "L0") == false);
        assert_eq!(doc.file, before);
        assert!(!doc.can_undo());
    }

    /// Moving a node into or out of a group, or to another (placed, rotated, scaled) layer, keeps the scene as it was.
    #[test]
    fn regrouping_keeps_the_scene() {
        let ops: [(&str, fn(&mut Doc) -> Option<NodeRef>); 6] = [
            ("into rotated group", |d| d.indent(&r(0, &[0]))),
            ("into the group before", |d| d.indent(&r(0, &[2]))),
            ("out of rotated group", |d| d.outdent(&r(0, &[1, 1]))),
            ("to layer 1", |d| d.move_to_layer(&r(0, &[2]), 1)),
            ("a group to layer 1", |d| d.move_to_layer(&r(0, &[1]), 1)),
            ("out of layer 1", |d| d.move_to_layer(&r(1, &[0]), 0)),
        ];
        for (what, op) in ops {
            let mut doc = tree_doc();
            let before = field(&doc);
            let new = op(&mut doc).unwrap_or_else(|| panic!("{what} failed"));
            assert!(doc.node(&new).is_some(), "{what}");
            same(&before, &field(&doc), what);
        }
    }

    /// An added node lands at the world point asked, whatever frame its list is in.
    /// Points are added and deleted (never below two) and undo restores exactly; nothing else gets into a spline.
    #[test]
    fn spline_points_add_delete_and_stay_alone() {
        let mut doc = tree_doc();
        let before = doc.file.clone();
        let spline = doc.add_spline(0, &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], 0.1).unwrap();
        let first = r(0, &[spline.path[0], 0]);
        assert!(doc.origin(&first).unwrap().iter().all(|a| a.abs() < 1e-9));
        let mid = doc.add_point(&first).unwrap();
        assert_eq!(doc.node(&spline).unwrap().children().len(), 3);
        assert!(doc.origin(&mid).unwrap().iter().zip([0.5, 0.0, 0.0]).all(|(a, b)| (a - b).abs() < 1e-9));
        let three = doc.file.clone();
        assert!(doc.group_node(&mid).is_none() && doc.drop_node(&r(0, &[0]), 0, Some(&mid.path), Zone::Before).is_none() && doc.outdent(&mid).is_none());
        assert_eq!(doc.file, three);
        let added = doc.add_near(0, Some(&mid), new_shape("cube"), [0.0; 3], 0.1).unwrap();
        assert_eq!(added.path, vec![spline.path[0] + 1]);
        doc.undo();
        doc.delete_node(&mid).unwrap();
        assert!(doc.delete_node(&first).is_none() && !doc.delete_nodes(std::slice::from_ref(&first)));
        for _ in 0..3 {
            doc.undo();
        }
        assert_eq!(doc.file, before);
    }

    /// A point moves by the world delta under a turned, unevenly and negatively scaled spline.
    #[test]
    fn a_moved_point_follows_the_pen() {
        let mut doc = tree_doc();
        let spline = doc.add_spline(0, &[[0.0, 0.0, 0.0], [1.0, 0.5, 0.0]], 0.1).unwrap();
        let n = doc.node_mut(&spline).unwrap();
        (n.rotation, n.scale) = ([0.3, -0.7, 1.1], [1.0, 2.0, -0.5]);
        let point = r(0, &[spline.path[0], 1]);
        let was = doc.origin(&point).unwrap();
        assert!(doc.move_node(&point, [0.1, -0.2, 0.3]));
        let now = doc.origin(&point).unwrap();
        for (k, d) in [0.1, -0.2, 0.3].into_iter().enumerate() {
            assert!((now[k] - was[k] - d).abs() < 1e-9, "{was:?} {now:?}");
        }
    }

    #[test]
    fn added_node_is_at_the_world_point() {
        for (layer, parent) in [(0, vec![]), (0, vec![1]), (1, vec![])] {
            let mut doc = tree_doc();
            let sel = (!parent.is_empty()).then(|| r(layer, &parent));
            let world = [0.5, 2.5, 3.0];
            let new = doc.add_near(layer, sel.as_ref(), new_shape("sphere"), world, 0.4).unwrap();
            let model = Model::of(&doc.file);
            let at = model.layer_of.iter().position(|l| *l == new.layer).unwrap();
            // Its centre is inside it.
            let d = model.node_distance(at, &new.path, world).unwrap();
            assert!(d < -0.05, "{layer} {parent:?}: {d}");
        }
    }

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

    /// A cube with three different sides, off the middle of a rotated, scaled group in a rotated, scaled layer.
    fn cube_in_group() -> (Doc, NodeRef) {
        let mut doc = tree_doc();
        let r = r(0, &[1, 1]);
        let n = doc.node_mut(&r).unwrap();
        n.set("brush", "cube");
        n.set("round", 0.0);
        (n.rotation, n.scale) = ([0.4, -0.3, 0.2], [0.5, 0.9, 0.3]);
        let l = &mut doc.file.layers[0];
        (l.position, l.rotation, l.scale) = ([0.0, 0.5, 0.0], [0.1, 0.4, -0.2], [1.5, 1.5, 1.5]);
        (doc, r)
    }

    const PROBES: [[f64; 3]; 4] = [[1.3, 0.2, 0.4], [-0.7, 1.1, -0.3], [0.2, -0.9, 1.2], [0.1, 0.1, 0.1]];

    /// Turning about a world axis turns the node's surface about its own origin, through the layer and group frames.
    #[test]
    fn rotate_about_world_axis_through_groups() {
        for axis in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
            let (mut doc, r) = cube_in_group();
            let (c, _) = doc.node_axes(&r).unwrap();
            let before = Model::of(&doc.file);
            assert!(doc.rotate_node(&r, axis, 0.7));
            let after = Model::of(&doc.file);
            let q = axis_angle(axis, 0.7);
            for off in PROBES {
                let turned = rot(&q, off);
                let d0 = before.node_distance(0, &r.path, [0, 1, 2].map(|k| c[k] + off[k])).unwrap();
                let d1 = after.node_distance(0, &r.path, [0, 1, 2].map(|k| c[k] + turned[k])).unwrap();
                assert!((d0 - d1).abs() < 1e-9, "{axis:?} {off:?}: {d0} vs {d1}");
            }
        }
    }

    /// Turning or growing a group about a point away from its origin turns or grows its surface about that point.
    #[test]
    fn a_group_turns_and_grows_about_a_pivot() {
        let group = r(0, &[1]);
        let pivot = [1.7, 0.8, -0.4];
        for (angle, factor) in [(0.7, 1.0), (0.0, 1.6)] {
            let (mut doc, _) = cube_in_group();
            let before = Model::of(&doc.file);
            if angle != 0.0 {
                assert!(doc.rotate_about(&group, [0.0, 1.0, 0.0], angle, pivot));
            } else {
                let n = doc.node_mut(&group).unwrap();
                n.scale = n.scale.map(|s| s * factor);
                assert!(doc.grown_about(&group, factor, pivot));
            }
            let after = Model::of(&doc.file);
            let q = axis_angle([0.0, 1.0, 0.0], angle);
            for off in PROBES {
                let moved = rot(&q, off).map(|x| x * factor);
                let d0 = before.node_distance(0, &group.path, [0, 1, 2].map(|k| pivot[k] + off[k])).unwrap();
                let d1 = after.node_distance(0, &group.path, [0, 1, 2].map(|k| pivot[k] + moved[k])).unwrap();
                assert!((d0 * factor - d1).abs() < 1e-9, "{angle} {factor} {off:?}: {d0} vs {d1}");
            }
        }
    }

    /// A uniform scale grows the surface about the node's origin; one axis grows only that side; flips stay flips.
    #[test]
    fn uniform_scale_grows_about_the_node() {
        let (mut doc, r) = cube_in_group();
        let (c, _) = doc.node_axes(&r).unwrap();
        let before = Model::of(&doc.file);
        let n = doc.node_mut(&r).unwrap();
        n.scale = scaled(n.scale, None, 1.6f64.ln());
        let after = Model::of(&doc.file);
        for off in PROBES {
            let d0 = before.node_distance(0, &r.path, [0, 1, 2].map(|k| c[k] + off[k])).unwrap();
            let d1 = after.node_distance(0, &r.path, [0, 1, 2].map(|k| c[k] + off[k] * 1.6)).unwrap();
            assert!((d0 * 1.6 - d1).abs() < 1e-9, "{off:?}: {d0} vs {d1}");
        }
        assert_eq!(scaled([0.5, 1.0, -2.0], Some(2), 0.5), [0.5, 1.0, -2.5]);
        assert_eq!(scaled([0.5, 1.0, -2.0], Some(0), -3.0), [0.001, 1.0, -2.0]);
        let double = scaled([0.5, 1.0, -2.0], None, 2f64.ln());
        assert!((double[0] - 1.0).abs() < 1e-12 && (double[2] + 4.0).abs() < 1e-12, "{double:?}");
    }

    /// A drag on a plane square moves the node in that plane: through the layer and group frames, the coordinate across
    /// the plane stays.
    #[test]
    fn plane_drag_keeps_the_third_coordinate() {
        for normal in 0..3 {
            let (mut doc, r) = cube_in_group();
            let (at, _) = doc.node_axes(&r).unwrap();
            let eye = [at[0] + 4.0, at[1] + 3.0, at[2] + 5.0];
            let ray = |off: V3| [0, 1, 2].map(|k| at[k] + off[k] - eye[k]);
            let delta = plane_delta(eye, ray([0.0; 3]), ray([0.3, -0.2, 0.25]), at, normal).unwrap();
            assert!(delta.iter().map(|d| d.abs()).sum::<f64>() > 0.1, "{delta:?}");
            assert!(doc.move_node(&r, delta));
            let (now, _) = doc.node_axes(&r).unwrap();
            assert!((now[normal] - at[normal]).abs() < 1e-9, "{normal}: {at:?} -> {now:?}");
            assert!((0..3).all(|k| (now[k] - at[k] - delta[k]).abs() < 1e-9), "{normal}: moved by {delta:?}: {at:?} -> {now:?}");
        }
        assert!(plane_delta([0.0, 0.0, 5.0], [1.0, 0.0, 0.0], [1.0, 0.1, 0.0], [0.0; 3], 2).is_none(), "ray along the plane");
    }

    /// A ring drag turns by the angle between the two points of the ring's plane under the pointer, whatever side it is
    /// seen from.
    #[test]
    fn ring_drag_turns_with_the_pointer() {
        let at = [0.3, 1.0, -0.5];
        for axis in 0..3 {
            for eye in [[4.0, 3.0, 5.0], [-4.0, -3.0, -5.0]] {
                let ray = |angle: f64| {
                    let mut x = [0.0; 3];
                    x[(axis + 1) % 3] = 1.0;
                    let p = rot(&axis_angle([0, 1, 2].map(|k| if k == axis { 1.0 } else { 0.0 }), angle), x);
                    [0, 1, 2].map(|k| at[k] + p[k] - eye[k])
                };
                let turn = plane_turn(eye, ray(0.2), ray(0.9), at, axis).unwrap();
                assert!((turn - 0.7).abs() < 1e-9, "{axis} {eye:?}: {turn}");
            }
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
