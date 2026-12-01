//! Editing several selected nodes of one kind together: a setting changed on the first of them is copied to the others,
//! and the settings they differ in are drawn in the warning tone.
//!
//! A setting is addressed by its path in the node's settings as JSON (the contents of its `NodeKind` variant): serde field
//! names and array indices joined by '/', and "" for all of them.

use crate::graph::{Graph, NodeId, NodeKind};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;

/// What the selected nodes differ in.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mixed {
    /// Paths of the settings that are not the same on every node.
    pub settings: BTreeSet<String>,
    /// Names of the input pins some of the nodes show and others do not.
    pub pins: BTreeSet<String>,
}

thread_local! {
    /// Set while the settings panel is drawn for several nodes.
    static MIXED: RefCell<Option<Mixed>> = const { RefCell::new(None) };
    /// The mixed settings clicked this frame: every node gets the first node's value of them, even when it did not change.
    static CLICKED: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

/// While alive, the settings panel is drawn for several nodes and its rows can ask what the nodes differ in.
pub(crate) struct Scope(());

impl Scope {
    pub(crate) fn new(mixed: Mixed) -> Scope {
        MIXED.with(|m| *m.borrow_mut() = Some(mixed));
        CLICKED.with(|c| c.borrow_mut().clear());
        Scope(())
    }

    /// The mixed settings clicked since the scope began.
    pub(crate) fn clicked(&self) -> BTreeSet<String> {
        CLICKED.with(|c| std::mem::take(&mut *c.borrow_mut()))
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        MIXED.with(|m| *m.borrow_mut() = None);
        CLICKED.with(|c| c.borrow_mut().clear());
    }
}

/// True while the settings panel is drawn for several nodes.
pub(crate) fn active() -> bool {
    MIXED.with(|m| m.borrow().is_some())
}

/// True when `path` is the setting `key`, lies inside it, or holds it.
fn overlaps(path: &str, key: &str) -> bool {
    let inside = |outer: &str, inner: &str| outer.is_empty() || inner == outer || inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'));
    inside(key, path) || inside(path, key)
}

/// True when the selected nodes differ in the setting `key` (or in anything inside it).
pub(crate) fn is_mixed(key: &str) -> bool {
    MIXED.with(|m| m.borrow().as_ref().is_some_and(|m| m.settings.iter().any(|path| overlaps(path, key))))
}

/// True when some of the selected nodes show the input pin `name` and others do not.
pub(crate) fn pin_is_mixed(name: &str) -> bool {
    MIXED.with(|m| m.borrow().as_ref().is_some_and(|m| m.pins.contains(name)))
}

/// Records a click on the mixed setting `key`, or an action that set it whole ("" for all the settings, such as loading a
/// preset), so every node gets the first node's value even where it did not change.
pub(crate) fn click(key: &str) {
    if active() {
        CLICKED.with(|c| c.borrow_mut().insert(key.to_string()));
    }
}

#[cfg(test)]
thread_local! {
    static SEEN: RefCell<Option<Vec<(String, bool)>>> = const { RefCell::new(None) };
}

/// Tests: notes every setting a panel draws, and whether it is drawn as mixed, while `record_keys` runs.
pub(crate) fn seen(_key: &str) {
    #[cfg(test)]
    SEEN.with(|s| {
        if let Some(keys) = s.borrow_mut().as_mut() {
            keys.push((_key.to_string(), is_mixed(_key)));
        }
    });
}

/// Runs `f` and returns the settings it drew: their keys, and whether each was drawn as mixed.
#[cfg(test)]
pub(crate) fn record_keys(f: impl FnOnce()) -> Vec<(String, bool)> {
    SEEN.with(|s| *s.borrow_mut() = Some(Vec::new()));
    f();
    SEEN.with(|s| s.borrow_mut().take().unwrap_or_default())
}

/// The variant's name and its contents as JSON (`Null` for a variant without any).
pub(crate) fn payload(kind: &NodeKind) -> (String, Value) {
    match serde_json::to_value(kind) {
        Ok(Value::String(tag)) => (tag, Value::Null),
        Ok(Value::Object(map)) if map.len() == 1 => map.into_iter().next().unwrap_or_default(),
        _ => (String::new(), Value::Null),
    }
}

fn join(path: &str, segment: &str) -> String {
    if path.is_empty() { segment.to_string() } else { format!("{path}/{segment}") }
}

/// Adds the paths where `a` and `b` differ to `out`: down into objects, and into arrays of the same length; where the
/// shapes differ (another length, a value against null), the path of the whole value.
pub(crate) fn differences(a: &Value, b: &Value, path: &str, out: &mut BTreeSet<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for key in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                match (x.get(key), y.get(key)) {
                    (Some(u), Some(v)) => differences(u, v, &join(path, key), out),
                    _ => _ = out.insert(join(path, key)),
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                differences(u, v, &join(path, &i.to_string()), out);
            }
        }
        _ if a != b => _ = out.insert(path.to_string()),
        _ => {}
    }
}

/// True when nodes `a` and `b` are one kind and share a settings panel: the same variant, and for Erosion nodes (Water,
/// Wind, Blur, Learned Detail and Learned Terrain) and Load Mesh nodes (a mesh or a landscape) the same sort.
pub(crate) fn same_kind(a: &NodeKind, b: &NodeKind) -> bool {
    match (a, b) {
        (NodeKind::Erosion(x), NodeKind::Erosion(y)) => x.kind == y.kind,
        (NodeKind::LoadMesh(x), NodeKind::LoadMesh(y)) => x.landscape == y.landscape,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}

/// What the nodes `ids` of `graph` differ in: settings (only between nodes of one kind) and input pins.
pub(crate) fn mixed(graph: &Graph, ids: &[NodeId]) -> Mixed {
    let nodes: Vec<_> = ids.iter().filter_map(|id| graph.nodes.get(id)).collect();
    let mut out = Mixed::default();
    let Some(first) = nodes.first() else { return out };
    let (tag, settings) = payload(&first.kind);
    for node in &nodes[1..] {
        let (other_tag, other) = payload(&node.kind);
        if other_tag == tag && same_kind(&first.kind, &node.kind) {
            differences(&settings, &other, "", &mut out.settings);
        }
    }
    for node in &nodes {
        for pin in &node.pins {
            if !nodes.iter().all(|n| n.pins.contains(pin)) {
                out.pins.insert(pin.clone());
            }
        }
    }
    out
}

/// Writes the value at `path` in `from` into `to`. Where `to` has another shape on the way (null where `from` has an
/// object, an array of another length), the whole value of `from` at that level is copied.
fn copy_path(from: &Value, to: &mut Value, path: &str) {
    let (mut from, mut to) = (from, to);
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        let fits = match (&*to, from) {
            (Value::Object(_), Value::Object(_)) => true,
            (Value::Array(t), Value::Array(f)) => t.len() == f.len(),
            _ => false,
        };
        let next = match from {
            Value::Object(map) => map.get(segment),
            Value::Array(items) => segment.parse::<usize>().ok().and_then(|i| items.get(i)),
            _ => None,
        };
        let Some(next) = next else {
            // A setting the first node leaves out (its default): the others leave it out too.
            if let (Value::Object(map), true) = (to, fits) {
                map.remove(segment);
            }
            return;
        };
        if !fits {
            *to = from.clone();
            return;
        }
        to = match to {
            Value::Object(map) => map.entry(segment).or_insert(Value::Null),
            Value::Array(items) => match segment.parse::<usize>().ok().and_then(|i| items.get_mut(i)) {
                Some(item) => item,
                None => return,
            },
            _ => return,
        };
        from = next;
    }
    *to = from.clone();
}

/// Gives `kind` the settings at `paths` from `from` (a node of the same kind). Leaves `kind` as it is when the result
/// does not read back as a node (a value JSON cannot hold, such as an infinite number).
pub(crate) fn copy_settings(from: &NodeKind, kind: &mut NodeKind, paths: &BTreeSet<String>) {
    let mut paths = paths.clone();
    // A Pattern switched to another kind starts from that kind's defaults, as `pattern_props` does; Honeycomb's
    // variant decides whether it is flat.
    if let (NodeKind::Pattern(f), NodeKind::Pattern(t)) = (from, &mut *kind) {
        if paths.contains("kind") && t.kind != f.kind {
            t.switch_kind(f.kind);
        }
        if paths.contains("variant") && f.kind == crate::graph::PatternKind::Honeycomb {
            paths.insert("mode2d".to_string());
        }
    }
    let (tag, source) = payload(from);
    let (_, mut target) = payload(kind);
    for path in &paths {
        copy_path(&source, &mut target, path);
    }
    let json = if target.is_null() { Value::String(tag.clone()) } else { Value::Object([(tag, target)].into_iter().collect()) };
    if let Ok(k) = serde_json::from_value::<NodeKind>(json) {
        *kind = k;
    }
}

/// After the panel edited `first` (its kind and pins were `before` and `pins_before`), gives the nodes `others` what
/// changed: the settings that changed or were clicked while mixed, and the pins shown or hidden. Nodes of another kind
/// than `before` keep their settings; a change of the first node's variant (a Value node made a Vector) is copied whole.
pub(crate) fn spread(graph: &mut Graph, first: NodeId, others: &[NodeId], before: &NodeKind, pins_before: &[String], clicked: &BTreeSet<String>) {
    let Some(node) = graph.nodes.get(&first) else { return };
    let (after, pins_after) = (node.kind.clone(), node.pins.clone());
    let (tag_before, old) = payload(before);
    let (tag_after, new) = payload(&after);
    let mut paths = clicked.clone();
    differences(&old, &new, "", &mut paths);
    // A Noise Graph node's embedded copy belongs to its own file.
    paths.retain(|p| !(tag_after == "NoiseGraph" && p.starts_with("embedded")));
    let shown: Vec<&String> = pins_after.iter().filter(|p| !pins_before.contains(p)).collect();
    let hidden: Vec<&String> = pins_before.iter().filter(|p| !pins_after.contains(p)).collect();
    if paths.is_empty() && shown.is_empty() && hidden.is_empty() {
        return;
    }
    for id in others {
        let Some(node) = graph.nodes.get_mut(id) else { continue };
        if !same_kind(&node.kind, before) {
            continue;
        }
        if tag_after != tag_before {
            node.kind = after.clone();
        } else if !paths.is_empty() {
            copy_settings(&after, &mut node.kind, &paths);
        }
        for pin in &shown {
            if !node.pins.contains(pin) {
                node.pins.push((*pin).clone());
            }
        }
        node.pins.retain(|p| !hidden.contains(&p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{NoiseParams, PatternKind, PatternParams};

    fn noise(scale: f32, roughness: f32) -> NodeKind {
        NodeKind::Noise(NoiseParams { scale, roughness, ..Default::default() })
    }

    fn set(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn a_changed_setting_is_copied_to_every_other_node_and_only_that_one() {
        let mut g = Graph::default();
        let a = g.add(noise(4.0, 0.5), [0.0; 2]);
        let b = g.add(noise(8.0, 0.2), [0.0; 2]);
        let c = g.add(noise(2.0, 0.9), [0.0; 2]);
        let before = g.nodes[&a].kind.clone();
        if let NodeKind::Noise(n) = &mut g.nodes.get_mut(&a).unwrap().kind {
            n.roughness = 0.7;
        }
        spread(&mut g, a, &[b, c], &before, &[], &BTreeSet::new());
        for (id, scale) in [(a, 4.0), (b, 8.0), (c, 2.0)] {
            let NodeKind::Noise(n) = &g.nodes[&id].kind else { panic!() };
            assert_eq!((n.roughness, n.scale), (0.7, scale), "every node has the new roughness and keeps its own scale");
        }
    }

    #[test]
    fn the_mixed_settings_are_the_ones_that_differ() {
        let mut g = Graph::default();
        let a = g.add(noise(4.0, 0.5), [0.0; 2]);
        let b = g.add(noise(8.0, 0.5), [0.0; 2]);
        let c = g.add(NodeKind::Noise(NoiseParams { scale: 4.0, seed: Some(3), ..Default::default() }), [0.0; 2]);
        g.nodes.get_mut(&b).unwrap().pins.push("jitter".into());
        let m = mixed(&g, &[a, b, c]);
        assert_eq!(m.settings, set(&["scale", "seed"]));
        assert_eq!(m.pins, set(&["jitter"]));
        assert!(mixed(&g, &[a]).settings.is_empty() && mixed(&g, &[a]).pins.is_empty(), "one node differs from nothing");
        // A row covers what lies inside it, and a whole-value difference covers every row.
        let _scope = Scope::new(Mixed { settings: set(&["counts/1"]), pins: BTreeSet::new() });
        assert!(is_mixed("counts") && is_mixed("counts/1") && !is_mixed("counts/0") && !is_mixed("count"));
        drop(_scope);
        let _scope = Scope::new(Mixed { settings: set(&[""]), pins: BTreeSet::new() });
        assert!(is_mixed("scale"));
        drop(_scope);
        assert!(!is_mixed("scale"), "nothing is mixed outside a scope");
    }

    #[test]
    fn nodes_of_another_kind_are_not_written() {
        let mut g = Graph::default();
        let a = g.add(noise(4.0, 0.5), [0.0; 2]);
        let b = g.add(noise(8.0, 0.2), [0.0; 2]);
        let other = g.add(NodeKind::Pattern(PatternParams::for_kind(PatternKind::Checker)), [0.0; 2]);
        let kept = g.nodes[&other].kind.clone();
        let before = g.nodes[&a].kind.clone();
        if let NodeKind::Noise(n) = &mut g.nodes.get_mut(&a).unwrap().kind {
            n.amount = 0.25;
        }
        g.nodes.get_mut(&a).unwrap().pins.push("amount".into());
        spread(&mut g, a, &[b, other], &before, &[], &BTreeSet::new());
        assert_eq!(g.nodes[&other].kind, kept);
        assert!(g.nodes[&other].pins.is_empty());
        let NodeKind::Noise(n) = &g.nodes[&b].kind else { panic!() };
        assert_eq!(n.amount, 0.25);
        assert_eq!(g.nodes[&b].pins, ["amount"]);
        // Two kinds selected: the mixed settings say nothing about the other kind's fields.
        assert!(mixed(&g, &[a, other]).settings.is_empty());
    }

    #[test]
    fn a_clicked_setting_is_copied_even_unchanged_and_pins_follow() {
        let mut g = Graph::default();
        let a = g.add(noise(4.0, 0.5), [0.0; 2]);
        let b = g.add(noise(8.0, 0.2), [0.0; 2]);
        g.nodes.get_mut(&a).unwrap().pins = vec!["scale".into(), "jitter".into()];
        g.nodes.get_mut(&b).unwrap().pins = vec!["jitter".into(), "octaves".into()];
        let before = g.nodes[&a].kind.clone();
        let pins_before = g.nodes[&a].pins.clone();
        g.nodes.get_mut(&a).unwrap().pins.retain(|p| p != "jitter");
        spread(&mut g, a, &[b], &before, &pins_before, &set(&["scale"]));
        let NodeKind::Noise(n) = &g.nodes[&b].kind else { panic!() };
        assert_eq!((n.scale, n.roughness), (4.0, 0.2));
        assert_eq!(g.nodes[&b].pins, ["octaves"], "the hidden pin is hidden on the others too; their own stay");
    }

    #[test]
    fn copying_into_another_shape_takes_the_whole_value_and_a_variant_change_is_copied_whole() {
        let mut g = Graph::default();
        let a = g.add(NodeKind::Curve { points: vec![[0.0, 0.0], [1.0, 1.0]], mode: crate::graph::CurveMode::Linear }, [0.0; 2]);
        let b = g.add(NodeKind::Curve { points: vec![[0.0, 1.0]], mode: crate::graph::CurveMode::Cubic }, [0.0; 2]);
        let before = g.nodes[&a].kind.clone();
        if let NodeKind::Curve { points, .. } = &mut g.nodes.get_mut(&a).unwrap().kind {
            points[1] = [1.0, 0.5];
        }
        spread(&mut g, a, &[b], &before, &[], &BTreeSet::new());
        let NodeKind::Curve { points, mode } = &g.nodes[&b].kind else { panic!() };
        assert_eq!((points.as_slice(), *mode), ([[0.0, 0.0], [1.0, 0.5]].as_slice(), crate::graph::CurveMode::Cubic));

        let x = g.add(NodeKind::Float(1.0), [0.0; 2]);
        let y = g.add(NodeKind::Float(2.0), [0.0; 2]);
        g.nodes.get_mut(&x).unwrap().kind = NodeKind::Vec3([1.0; 3]);
        spread(&mut g, x, &[y], &NodeKind::Float(1.0), &[], &BTreeSet::new());
        assert_eq!(g.nodes[&y].kind, NodeKind::Vec3([1.0; 3]));
    }

    #[test]
    fn switching_the_pattern_kind_gives_the_others_that_kinds_defaults() {
        let mut g = Graph::default();
        let a = g.add(NodeKind::Pattern(PatternParams::for_kind(PatternKind::Checker)), [0.0; 2]);
        let mut odd = PatternParams::for_kind(PatternKind::Checker);
        odd.counts = [3.0; 3];
        odd.seed = Some(9);
        let b = g.add(NodeKind::Pattern(odd), [0.0; 2]);
        let before = g.nodes[&a].kind.clone();
        if let NodeKind::Pattern(p) = &mut g.nodes.get_mut(&a).unwrap().kind {
            p.switch_kind(PatternKind::Honeycomb);
        }
        spread(&mut g, a, &[b], &before, &[], &BTreeSet::new());
        let NodeKind::Pattern(p) = &g.nodes[&b].kind else { panic!() };
        let mut want = PatternParams::for_kind(PatternKind::Honeycomb);
        want.seed = Some(9);
        assert_eq!(*p, want);
    }

    #[test]
    fn a_reset_gives_every_node_all_the_first_nodes_settings() {
        use crate::landscape_erosion::Erosion;
        let mut g = Graph::default();
        let a = g.add(NodeKind::Erosion(Erosion { rain: 0.5, ..Default::default() }), [0.0; 2]);
        let b = g.add(NodeKind::Erosion(Erosion { rain: 0.7, iterations: Erosion::default().iterations + 9, ..Default::default() }), [0.0; 2]);
        let before = g.nodes[&a].kind.clone();
        g.nodes.get_mut(&a).unwrap().kind = NodeKind::Erosion(Erosion::default());
        spread(&mut g, a, &[b], &before, &[], &set(&[""]));
        assert_eq!(g.nodes[&b].kind, g.nodes[&a].kind, "the iterations the first node already had reach the other too");
        // A Blur node is another sort of Erosion: not written.
        let blur = g.add(NodeKind::Erosion(Erosion { kind: crate::landscape_erosion::ErosionKind::Blur, ..Default::default() }), [0.0; 2]);
        let kept = g.nodes[&blur].kind.clone();
        spread(&mut g, a, &[blur], &before, &[], &set(&[""]));
        assert_eq!(g.nodes[&blur].kind, kept);
    }

    #[test]
    fn a_setting_the_first_node_leaves_out_is_left_out_on_the_others() {
        let from: Value = serde_json::json!({ "a": 1 });
        let mut to: Value = serde_json::json!({ "a": 2, "b": 3 });
        copy_path(&from, &mut to, "b");
        assert_eq!(to, serde_json::json!({ "a": 2 }));
    }

    /// The panels' copies go through JSON: every node the add menus make must read back as itself.
    #[test]
    fn every_node_reads_back_from_its_settings() {
        for kind in crate::editor::every_kind() {
            let mut copy = kind.clone();
            copy_settings(&kind, &mut copy, &set(&[""]));
            assert_eq!(copy, kind);
        }
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::graph::{NoiseKind, NoiseParams, PatternKind, PatternOutput, PatternParams, WorleyMetric};
    use eframe::egui;
    use egui_kittest::{Harness, kittest::Queryable};

    /// True when `key` names a value in `settings`.
    fn names_a_setting(settings: &Value, key: &str) -> bool {
        let mut value = settings;
        for segment in key.split('/').filter(|s| !s.is_empty()) {
            let next = match value {
                Value::Object(map) => map.get(segment),
                Value::Array(items) => segment.parse::<usize>().ok().and_then(|i| items.get(i)),
                _ => None,
            };
            let Some(next) = next else { return false };
            value = next;
        }
        true
    }

    /// Every node of the add menus, plus the settings that show more rows.
    fn samples() -> Vec<NodeKind> {
        let mut out = crate::editor::every_kind();
        out.push(NodeKind::Noise(NoiseParams { kind: NoiseKind::Worley, fractal: true, ..Default::default() }));
        for kind in PatternKind::ALL {
            for output in [PatternOutput::Distance, PatternOutput::Shape, PatternOutput::CellValue] {
                for variant in 0..4 {
                    let mut p = PatternParams::for_kind(kind);
                    (p.output, p.variant, p.mode2d) = (output, variant, true);
                    out.push(NodeKind::Pattern(p));
                }
            }
        }
        out.push(NodeKind::Erosion(crate::landscape_erosion::Erosion { kind: crate::landscape_erosion::ErosionKind::Wind, ..Default::default() }));
        out.push(NodeKind::Scatter(crate::scatter::ScatterParams { ring: true, ring_centre: Some([0.0; 2]), ..Default::default() }));
        out.push(NodeKind::LoadSdf(crate::sdf_node::LoadSdfParams { fit: true, snap: true, ..Default::default() }));
        out.push(NodeKind::Random { vals: [0.0, 1.0], seed: Some(1) });
        out.push(NodeKind::SurfaceMeasure { unit: 1.0, radius: 0.02 });
        out.push(NodeKind::Bake(crate::bake::Settings { custom: vec!["Mask".into()], ..Default::default() }));
        out.push(NodeKind::LoadMesh(crate::meshgraph::LoadMeshParams { path: "a.sdf".into(), ..Default::default() }));
        out
    }

    /// A key that names nothing would never be drawn as mixed, whatever the nodes hold.
    #[test]
    fn every_settings_key_names_a_setting_of_its_node() {
        let mut all = BTreeSet::new();
        for kind in samples() {
            let (_, settings) = payload(&kind);
            let title = crate::editor::title(&kind);
            let mut h = Harness::builder().with_accessibility_check(false).with_size(egui::Vec2::new(500.0, 900.0)).build_ui_state(|ui, kind: &mut NodeKind| {
                egui_extras::install_image_loaders(ui.ctx());
                crate::props::node_props(ui, kind, &mut Vec::new(), &[]);
            }, kind);
            let drawn = record_keys(|| _ = h.run());
            for (key, _) in drawn {
                assert!(names_a_setting(&settings, &key), "{title}: \"{key}\" is not one of its settings: {settings}");
                all.insert(key);
            }
        }
        for key in ["", "scale", "counts/0", "combine/mode", "detail_stages/2/amount", "ring_centre", "points"] {
            assert!(all.contains(key), "\"{key}\" was drawn");
        }
    }

    type Selection = (Graph, Vec<NodeId>);

    fn panel(graph: Graph, ids: Vec<NodeId>) -> Harness<'static, Selection> {
        Harness::builder().with_size(egui::Vec2::new(500.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(|ui, (graph, ids): &mut Selection| {
            egui_extras::install_image_loaders(ui.ctx());
            crate::props::multi_node_props(ui, graph, ids, &[], true);
        }, (graph, ids))
    }

    /// A mouse click (press and release) at `at`.
    fn click_at(h: &mut Harness<'static, Selection>, at: egui::Pos2) {
        h.hover_at(at);
        h.step();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.step();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.run();
    }

    fn worley(g: &Graph, id: NodeId) -> &NoiseParams {
        let NodeKind::Noise(n) = &g.nodes[&id].kind else { panic!("not a noise node") };
        n
    }

    #[test]
    fn two_nodes_that_differ_are_marked_and_then_edited_together() {
        let mut g = Graph::default();
        let a = g.add(NodeKind::Noise(NoiseParams { kind: NoiseKind::Worley, metric: WorleyMetric::Euclidean, distortion: 0.5, ..Default::default() }), [0.0; 2]);
        let b = g.add(NodeKind::Noise(NoiseParams { kind: NoiseKind::Worley, metric: WorleyMetric::Manhattan, distortion: 1.5, ..Default::default() }), [0.0; 2]);
        g.nodes.get_mut(&a).unwrap().label = Some("one".into());
        let mut h = panel(g, vec![a, b]);
        let drawn = record_keys(|| _ = h.run());
        for (key, mixed) in [("distortion", true), ("metric", true), ("scale", false), ("jitter", false)] {
            assert!(drawn.contains(&(key.to_string(), mixed)), "{key} drawn as mixed: {mixed}; drawn: {drawn:?}");
        }

        // Clicking the metric the first node already has gives it to the other one.
        let at = h.get_by_label("Euclidean").rect().center();
        click_at(&mut h, at);
        assert_eq!(worley(&h.state().0, b).metric, WorleyMetric::Euclidean);

        // Pressing the distortion slider's rail near its left end sets both.
        let r = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "distortion").rect();
        click_at(&mut h, egui::Pos2::new(r.left() - 90.0, r.center().y));
        let (g, _) = h.state();
        let (da, db) = (worley(g, a).distortion, worley(g, b).distortion);
        assert!(da < 0.5 && da == db, "both nodes get the new distortion: {da} and {db}");
        assert_eq!(worley(g, b).scale, worley(g, a).scale);

        let drawn = record_keys(|| _ = h.run());
        assert!(drawn.iter().all(|(_, mixed)| !mixed), "nothing differs any more: {drawn:?}");
        assert_eq!(h.state().0.nodes[&b].label, None, "the labels were not touched");
    }

    #[test]
    fn nodes_of_two_kinds_show_the_count_and_keep_their_settings() {
        let mut g = Graph::default();
        let a = g.add(NodeKind::Noise(NoiseParams::default()), [0.0; 2]);
        let b = g.add(NodeKind::Pattern(PatternParams::for_kind(PatternKind::Checker)), [0.0; 2]);
        let before = g.clone();
        let mut h = panel(g, vec![a, b]);
        let drawn = record_keys(|| _ = h.run());
        assert!(drawn.is_empty(), "no settings panel: {drawn:?}");
        h.get_by_label("2 nodes of 2 kinds");
        assert!(h.state().0 == before);
    }
}
