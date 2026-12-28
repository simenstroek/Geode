//! The `.geode` math-function export: the graph as a flat, ordered op list plus test vectors.
//! The format is specified in docs/geode-format.md; samplers (blender/geode) implement it.

use crate::export::Output;
use crate::graph::{Graph, MathOp, NodeId, NodeKind, NoiseKind, WorleyFeature};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const VERSION: u32 = 1;
/// The first TEST_RES³ test points are one tile's grid centres.
pub const TEST_RES: u32 = 6;

fn kind_name(k: NoiseKind) -> &'static str {
    match k {
        NoiseKind::Perlin => "perlin",
        NoiseKind::Simplex => "simplex",
        NoiseKind::Worley => "worley",
        NoiseKind::White => "white",
        NoiseKind::Blue => "blue",
    }
}

/// The first component of the format's `hash3((0, 0, 0), seed)`, which the Random node reads (`random_range` in noise.wgsl).
fn random01(seed: u32) -> f32 {
    let step = |v: u32| v.wrapping_mul(1664525).wrapping_add(1013904223);
    let mix = |v: &mut [u32; 3]| {
        v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[2]));
        v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
        v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
    };
    let mut v = [step(seed.wrapping_mul(0x9E3779B9)), step(0), step(0)];
    mix(&mut v);
    v = v.map(|x| x ^ (x >> 16));
    mix(&mut v);
    v[0] as f32 / 4294967295.0
}

/// `g` with the nodes that are short for others written out in the format's own ops: a Position with its own scale, a
/// Random node (one number per seed) and a Colour Select. Muted ones only pass their input on and stay as they are.
fn written_out(g: &Graph, seed: u32) -> Graph {
    let math = |op, a, b, c| NodeKind::Math { op, a, b, c };
    let mut out = g.clone();
    for (&id, n) in g.nodes.iter().filter(|(_, n)| !n.muted) {
        match &n.kind {
            NodeKind::Position { scale } if *scale != [1.0; 3] || g.edges.iter().any(|e| e.to == id) => {
                let (p, by) = (out.add(NodeKind::position(), [0.0; 2]), out.add(NodeKind::Combine { vals: *scale }, [0.0; 2]));
                for e in out.edges.iter_mut().filter(|e| e.to == id) {
                    e.to = by;
                }
                out.nodes.get_mut(&id).unwrap().kind = math(MathOp::Multiply, 0.0, 0.0, 0.0);
                out.connect(p, id, 0);
                out.connect(by, id, 1);
            }
            NodeKind::Random { vals, seed: own } => {
                // The shader holds a seed of its own as a float.
                let seed = own.map_or(seed.wrapping_mul(0x9E3779B9).wrapping_add(id.wrapping_mul(0x85EBCA6B)), |s| s as f32 as u32);
                // Mix, not Lerp: its inputs are floats, as the limits are, also when a vector is wired in.
                for e in out.edges.iter_mut().filter(|e| e.to == id) {
                    e.port += 1;
                }
                out.nodes.get_mut(&id).unwrap().kind = NodeKind::Mix { vals: [random01(seed), vals[0], vals[1]], clamp: false };
            }
            NodeKind::ColorSelect { color, threshold, softness } => {
                let to = out.add(NodeKind::Vec3(*color), [0.0; 2]);
                let away = out.add(math(MathOp::Distance, 0.0, 0.0, 0.0), [0.0; 2]);
                let left = out.add(math(MathOp::Subtract, threshold + softness, 0.0, 0.0), [0.0; 2]);
                let share = out.add(math(MathOp::Divide, 0.0, softness.max(1e-6), 0.0), [0.0; 2]);
                for e in out.edges.iter_mut().filter(|e| e.to == id) {
                    e.to = away;
                }
                out.nodes.get_mut(&id).unwrap().kind = math(MathOp::Clamp, 0.0, 0.0, 1.0);
                out.connect(to, away, 1);
                out.connect(away, left, 1);
                out.connect(left, share, 0);
                out.connect(share, id, 0);
            }
            _ => {}
        }
    }
    out
}

/// Why a node cannot be written, for the kinds that need more than a formula of the position.
fn refusal(kind: &NodeKind) -> Option<String> {
    use NodeKind as K;
    let why = match kind {
        K::Float(_) | K::Vec3(_) | K::Position { .. } | K::Radial(_) | K::Math { .. } | K::Remap { .. } | K::Separate | K::Combine { .. } | K::Mix { .. } | K::Curve { .. }
        | K::Grid { .. } | K::Pattern(_) | K::Noise(_) | K::Normal { .. } | K::Reroute | K::NamedReroute { .. } | K::NamedRerouteUse { .. } => return None,
        K::LoadSdf(_) => "it reads shapes from a file; export a texture or a volume instead",
        _ => "it only works inside Geode",
    };
    Some(format!("the {} node has no .geode form: {why}", crate::editor::title(kind)))
}

/// The op list for everything upstream of the outputs, in evaluation order (inputs first).
/// `seed` is the global seed; each noise op carries its resolved seed.
pub fn ops(g: &Graph, seed: u32) -> Result<Value, String> {
    let lowered = written_out(&g.lowered(), seed);
    let g = &lowered;
    // A reference to what feeds an input: the op id, or for one output of a Separate node the id of the
    // single-component `separate` op written for it (1000000 + 3 * node + port).
    let reference = |to: NodeId, port: usize| g.input_from(to, port).map(|(src, fp)| if matches!(g.nodes[&src].kind, NodeKind::Separate) { 1_000_000 + src as u64 * 3 + fp.min(2) as u64 } else { src as u64 });
    let out = |k: NodeKind| g.find(|n| *n == k).and_then(|o| reference(o, 0));
    let (density, normal, color) = (out(NodeKind::OutDensity), out(NodeKind::OutNormal), out(NodeKind::OutColor));
    let mut order = Vec::new();
    let (mut seen, mut visiting) = (BTreeSet::new(), BTreeSet::new());
    for o in [NodeKind::OutDensity, NodeKind::OutNormal, NodeKind::OutColor] {
        if let Some((root, _)) = g.find(|n| *n == o).and_then(|o| g.input_from(o, 0)) {
            topo(g, root, &mut seen, &mut visiting, &mut order)?;
        }
    }
    if let Some(why) = order.iter().find_map(|id| refusal(&g.nodes[id].kind)) {
        return Err(why);
    }
    let input = |id: NodeId, port: usize| reference(id, port).map_or(Value::Null, |s| json!(s));
    // A setting: its number, or what is wired into its pin.
    let pin = |id: NodeId, name: &str, value: Value| g.nodes[&id].exposed().find(|(_, p)| p.name == name).and_then(|(port, _)| reference(id, port)).map_or(value, |s| json!({"node": s}));
    let per_axis = |id: NodeId, counts: &[f32; 3]| Value::Array(["count_x", "count_y", "count_z"].iter().zip(counts).map(|(name, v)| pin(id, name, json!(v))).collect());
    let ops: Vec<Value> = order
        .iter()
        .map(|&id| {
            if matches!(g.nodes[&id].kind, NodeKind::Separate) {
                // One single-component op per output in use.
                let mut used: Vec<usize> = g.edges.iter().filter(|e| e.from == id).map(|e| e.from_port.min(2)).collect();
                used.sort();
                used.dedup();
                return Value::Array(
                    used.into_iter()
                        .map(|fp| {
                            let name = ["x", "y", "z"][fp];
                            json!({"op": "separate", "vector": input(id, 0), "component": name, "id": 1_000_000 + id as u64 * 3 + fp as u64, "type": "float"})
                        })
                        .collect(),
                );
            }
            let ty = if g.yields_vector(id) { "vector" } else { "float" };
            let mut op = match &g.nodes[&id].kind {
                NodeKind::Position { .. } => json!({"op": "position"}), // a scaled one is written out above
                NodeKind::Radial(r) => json!({"op": "radial", "position": input(id, 0), "mode": if r.mode == crate::graph::RadialMode::Spherical { "spherical" } else { "cylindrical" }, "center": r.center, "axis": r.axis}),
                // A passthrough, written as adding zero.
                NodeKind::NamedReroute { .. } | NodeKind::NamedRerouteUse { .. } => unreachable!("readers look through named reroutes"),
                NodeKind::Reroute => json!({"op": "math", "fn": "add", "a": input(id, 0), "b": 0.0}),
                NodeKind::Float(v) => json!({"op": "value", "value": v}),
                NodeKind::Vec3(v) => json!({"op": "value", "value": v}),
                NodeKind::Math { op, a, b, c } => {
                    let f = match op {
                        MathOp::Add => "add",
                        MathOp::Subtract => "subtract",
                        MathOp::Multiply => "multiply",
                        MathOp::Divide => "divide",
                        MathOp::Min => "min",
                        MathOp::Max => "max",
                        MathOp::Power => "power",
                        MathOp::SmoothMin => "smooth_min",
                        MathOp::SmoothMax => "smooth_max",
                        MathOp::Dot => "dot",
                        MathOp::Distance => "distance",
                        MathOp::Length => "length",
                        MathOp::Absolute => "absolute",
                        MathOp::Ridge => "ridge",
                        MathOp::Floor => "floor",
                        MathOp::Fract => "fract",
                        MathOp::Sine => "sine",
                        MathOp::Sqrt => "sqrt",
                        MathOp::Modulo => "modulo",
                        MathOp::Greater => "greater",
                        MathOp::Lerp => "lerp",
                        MathOp::InverseLerp => "inverse_lerp",
                        MathOp::Clamp => "clamp",
                    };
                    // An unconnected operand is its constant.
                    let operand = |port, c: f32| reference(id, port).map_or(json!(c), |s| json!({"node": s}));
                    let mut o = json!({"op": "math", "fn": f, "a": operand(0, *a), "b": operand(1, *b)});
                    if op.is_ternary() {
                        o["k"] = operand(2, *c);
                    }
                    o
                }
                NodeKind::Remap { vals, clamp } => {
                    let operand = |port: usize| reference(id, port).map_or(json!(vals[port]), |s| json!({"node": s}));
                    json!({"op": "remap", "value": operand(0), "from_min": operand(1), "from_max": operand(2),
                           "to_min": operand(3), "to_max": operand(4), "clamp": clamp})
                }
                NodeKind::Separate => unreachable!("written above"),
                NodeKind::Combine { vals } => {
                    let operand = |port: usize| reference(id, port).map_or(json!(vals[port]), |s| json!({"node": s}));
                    json!({"op": "combine", "x": operand(0), "y": operand(1), "z": operand(2)})
                }
                NodeKind::Mix { vals, clamp } => {
                    let operand = |port: usize| reference(id, port).map_or(json!(vals[port]), |s| json!({"node": s}));
                    json!({"op": "mix", "factor": operand(0), "a": operand(1), "b": operand(2), "clamp": clamp})
                }
                NodeKind::Curve { points, mode } => {
                    let sorted = crate::graph::curve_points(points);
                    json!({"op": "curve", "value": reference(id, 0).map_or(json!(0.0), |s| json!({"node": s})), "points": sorted, "mode": mode.label().to_lowercase()})
                }
                NodeKind::Grid { counts, corners, cubic, .. } => {
                    let mut o = json!({"op": "grid", "position": input(id, 0), "counts": per_axis(id, counts), "reference": if *corners { "corner" } else { "center" }});
                    // Only when set, so older samplers keep working on older graphs.
                    if *cubic {
                        o["shape"] = json!("cubic");
                    }
                    o
                }
                NodeKind::Pattern(p) => {
                    let output = match p.output {
                        crate::graph::PatternOutput::Distance => "distance",
                        crate::graph::PatternOutput::Shape => "shape",
                        crate::graph::PatternOutput::CellValue => "cell_value",
                    };
                    json!({"op": "pattern", "kind": p.kind.file_name(), "position": input(id, 0), "counts": per_axis(id, &p.counts), "mode2d": p.mode2d,
                           "axis": p.axis, "steps": pin(id, "steps", json!(p.steps)), "gap": pin(id, "gap", json!(p.gap)), "bevel": pin(id, "bevel", json!(p.bevel)), "output": output,
                           "variant": p.variant, "radius": pin(id, "radius", json!(p.radius)), "profile": p.profile, "dir": p.dir,
                           "width": pin(id, "width", json!(p.width)), "softness": pin(id, "softness", json!(p.softness)), "iterations": pin(id, "iterations", json!(p.iterations)), "seed": p.seed.unwrap_or(seed)})
                }
                NodeKind::Normal { flip } => json!({"op": "normal", "field": input(id, 0), "flip": flip}),
                NodeKind::Noise(n) => {
                    let mut o = json!({
                        "op": "noise", "kind": kind_name(n.kind), "position": input(id, 0),
                        "scale": pin(id, "scale", json!(n.scale)), "normalize": n.normalize,
                        "octaves": if n.kind.has_octaves() { pin(id, "octaves", json!(n.octaves_used())) } else { json!(1) },
                        "lacunarity": pin(id, "lacunarity", json!(n.lacunarity)), "roughness": pin(id, "roughness", json!(n.roughness)),
                        "distortion": pin(id, "distortion", json!(n.distortion)), "seed": n.seed.unwrap_or(seed),
                    });
                    if n.kind == NoiseKind::Worley {
                        o["feature"] = json!(match n.feature {
                            WorleyFeature::F1 => "f1",
                            WorleyFeature::F2 => "f2",
                            WorleyFeature::F2MinusF1 => "f2_minus_f1",
                            WorleyFeature::CellValue => "cell_value",
                            WorleyFeature::Edges => "edges",
                        });
                        // Only when they differ from the defaults, so older samplers keep working on older graphs.
                        if n.metric != crate::graph::WorleyMetric::Euclidean {
                            o["metric"] = json!(if n.metric == crate::graph::WorleyMetric::Manhattan { "manhattan" } else { "chebyshev" });
                        }
                        let jitter = pin(id, "jitter", json!(n.jitter));
                        if jitter != json!(1.0) {
                            o["jitter"] = jitter;
                        }
                    }
                    o
                }
                _ => unreachable!("refused or written out above"),
            };
            op["id"] = json!(id);
            op["type"] = json!(ty);
            op
        })
        .flat_map(|v| match v {
            Value::Array(ops) => ops,
            op => vec![op],
        })
        .collect();
    let mut file = json!({"format": "geode", "version": VERSION, "ops": ops, "outputs": {"density": density, "normal": normal}});
    // Only when there is one, so older samplers keep working on older graphs.
    if color.is_some() {
        file["outputs"]["color"] = json!(color);
    }
    Ok(file)
}

fn topo(g: &Graph, id: NodeId, seen: &mut BTreeSet<NodeId>, visiting: &mut BTreeSet<NodeId>, order: &mut Vec<NodeId>) -> Result<(), String> {
    if seen.contains(&id) {
        return Ok(());
    }
    if !visiting.insert(id) {
        return Err("graph has a cycle".into());
    }
    for port in 0..g.nodes[&id].kind.input_count() {
        if let Some((src, _)) = g.input_from(id, port) {
            topo(g, src, seen, visiting, order)?;
        }
    }
    visiting.remove(&id);
    seen.insert(id);
    order.push(id);
    Ok(())
}

/// Test points: one tile's grid centres, then points outside the unit tile and on its seams and
/// lattice lines, where wrapping and sign bugs live. Samplers run in object space, so coordinates
/// below 0 and above 1 matter as much as the tile itself.
pub fn test_points() -> Vec<[f32; 3]> {
    let n = TEST_RES;
    let mut pts: Vec<[f32; 3]> = (0..n * n * n).map(|i| [i % n, i / n % n, i / (n * n)].map(|c| (c as f32 + 0.5) / n as f32)).collect();
    // Every combination of seam and lattice coordinates, including exact zero and one.
    let edge = [-1.0, 0.0, 0.5, 1.0];
    for &z in &edge {
        for &y in &edge {
            for &x in &edge {
                pts.push([x, y, z]);
            }
        }
    }
    // Scattered points over [-2, 3]³ from a fixed generator.
    let mut s = 0x2545F491u32;
    let mut next = || {
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        (s >> 8) as f32 / (1u32 << 24) as f32 * 5.0 - 2.0
    };
    pts.extend((0..64).map(|_| [next(), next(), next()]));
    pts
}

/// The full file: ops plus test vectors (`density`, and `color` when there is one, at `test_points()`, from the GPU evaluator).
pub fn file(g: &Graph, seed: u32, eval_points: impl Fn(&[[f32; 3]], Output) -> Vec<f32>) -> Result<String, String> {
    let mut v = ops(g, seed)?;
    let points = test_points();
    v["tests"] = json!({"points": points, "density": eval_points(&points, Output::Density)});
    if !v["outputs"]["color"].is_null() {
        v["tests"]["color"] = json!(eval_points(&points, Output::Color).chunks(3).collect::<Vec<_>>());
    }
    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every node the noise graph's menu offers exports, but for the one that reads a file.
    #[test]
    fn every_noise_graph_node_but_load_sdf_can_be_written() {
        for (label, kind) in crate::editor::noise_palette() {
            if matches!(kind, NodeKind::OutDensity | NodeKind::OutNormal | NodeKind::OutColor) {
                continue;
            }
            let mut g = Graph::default();
            let (n, o) = (g.add(kind.clone(), [0.0; 2]), g.add(NodeKind::OutDensity, [0.0; 2]));
            g.connect(n, o, 0);
            match ops(&g, 1) {
                Ok(_) => assert!(!matches!(kind, NodeKind::LoadSdf(_)), "{label}"),
                Err(e) => assert!(matches!(kind, NodeKind::LoadSdf(_)) && e.contains("export a texture"), "{label}: {e}"),
            }
        }
    }

    #[test]
    fn a_wired_setting_is_a_reference_and_the_colour_is_an_output() {
        let mut g = Graph::default_graph();
        let v = g.add(NodeKind::Float(3.0), [0.0; 2]);
        let port = g.nodes[&1].kind.param_pins().iter().position(|p| p.name == "roughness").unwrap() + 1;
        g.nodes.get_mut(&1).unwrap().pins.push("roughness".into());
        g.connect(v, 1, port);
        assert!(ops(&g, 1).unwrap()["outputs"].get("color").is_none());
        let color = g.add(NodeKind::OutColor, [0.0; 2]);
        g.connect(1, color, 0);
        let file = ops(&g, 1).unwrap();
        assert_eq!(file["outputs"]["color"], 1);
        let noise = file["ops"].as_array().unwrap().iter().find(|o| o["op"] == "noise").unwrap();
        assert_eq!((&noise["roughness"], &noise["scale"]), (&json!({"node": v}), &json!(4.0)));
    }

    #[test]
    fn ops_are_ordered_and_seeds_resolved() {
        let mut g = Graph::default_graph(); // 0 Position → 1 Noise → 2 OutDensity
        let m = g.add(NodeKind::Math { op: MathOp::Multiply, a: 0.0, b: 2.0, c: 0.5 }, [0.0; 2]);
        g.connect(1, m, 0);
        g.connect(m, 2, 0);
        let v = ops(&g, 7).unwrap();
        let ids: Vec<_> = v["ops"].as_array().unwrap().iter().map(|o| o["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [0, 1, m as u64]);
        assert_eq!(v["ops"][1]["seed"], 7);
        assert_eq!(v["ops"][1]["position"], 0);
        assert_eq!(v["ops"][2]["a"], json!({"node": 1}));
        assert_eq!(v["ops"][2]["b"], 2.0);
        assert_eq!(v["ops"][0]["type"], "vector");
        assert_eq!(v["outputs"]["density"], m);
        assert!(v["outputs"]["normal"].is_null());
    }

    /// Every op the writer emits for random graphs is a documented op, with unique ids and inputs defined earlier.
    #[test]
    fn random_graphs_export_documented_ops_in_order() {
        let doc = include_str!("../docs/geode-format.md");
        let mut state = 0x1234_5678_9ABC_DEF1u64;
        let mut rnd = move |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        for _ in 0..300 {
            let g = crate::codegen::random_graph(&mut rnd);
            let v = ops(&g, 1).unwrap();
            let mut defined = BTreeSet::new();
            for o in v["ops"].as_array().unwrap() {
                let name = o["op"].as_str().unwrap();
                assert!(doc.contains(&format!("### `{name}`")), "op {name} is not documented");
                if name == "math" {
                    let f = o["fn"].as_str().unwrap();
                    assert!(doc.contains(&format!("`{f}`")), "math fn {f} is not documented");
                }
                for key in ["a", "b", "k", "x", "y", "z", "vector", "position", "value", "factor", "field", "from_min", "from_max", "to_min", "to_max"] {
                    // Operands are {"node": id}; position and field are plain ids.
                    let id = o.get(key).and_then(|x| x.get("node").and_then(|n| n.as_u64()).or_else(|| if matches!(key, "position" | "field" | "vector") { x.as_u64() } else { None }));
                    if let Some(id) = id {
                        assert!(defined.contains(&id), "{name}.{key} reads node {id} before it is defined");
                    }
                }
                assert!(defined.insert(o["id"].as_u64().unwrap()), "duplicate id");
            }
        }
    }
}
