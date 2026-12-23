//! A short, name-based JSON spec for `.sdf` files, for agents and scripts: `geode --build shapes.json out.sdf` writes a file,
//! `geode --describe out.sdf` reads one back as the same spec. The file format itself is SDF Modeler's and is not changed:
//! everything here is sugar that expands to ordinary shape, group and spline nodes (a preset becomes a group of plain shapes).
//!
//! ```json
//! { "shapes": [
//!   { "name": "body", "brush": "sphere", "at": [0, 1, 0], "size": [2, 1, 1], "color": "#cc1020" },
//!   { "preset": "wheel", "at": [1, 0.5, 0.4], "radius": 0.5, "width": 0.25 },
//!   { "brush": "cylinder", "from": [0, 1, 0], "to": [1, 2, 0], "radius": 0.05, "round": 1 }
//! ] }
//! ```
//!
//! Spec angles are degrees (the file stores radians); everything else is in file units, Y-up. A shape's `size` is its full
//! extent (a sphere's radii are `size / 2`). Cylinders, prisms and polygons run along their local Y axis.

use crate::sdf_file::{Assembly, Layer, Node, SdfFile};
use serde_json::{json, Map, Value};

const BRUSHES: [&str; 6] = ["sphere", "cube", "cylinder", "prism", "polygon", "lathe"];
const MODES: [&str; 11] = ["add", "sub", "intersect", "paint", "push", "avoid", "emboss", "deboss", "shell", "seam", "none"];
const PRESETS: [&str; 6] = ["capsule", "torus", "tube", "wheel", "rounded_box", "disc"];

/// Spec keys that are not stored parameters of a node.
const SPEC_KEYS: [&str; 25] = [
    "profile", "name", "hidden", "brush", "preset", "children", "points", "at", "size", "rotate", "axis", "from", "to", "radius", "length", "diameter", "color", "mirror", "repeat", "major", "minor", "wall", "width", "tyre_color", "rim_color",
];

// ---- schema -------------------------------------------------------------------------------------------------------

/// The `.sdf` part of `--schema`: brushes, modes, every parameter with its default, presets and the conventions.
pub fn schema() -> Value {
    let describe_params = |node: &Node| -> Value {
        let mut m = Map::new();
        for (k, v) in &node.params {
            m.insert(k.clone(), v.clone());
        }
        Value::Object(m)
    };
    json!({
        "about": "Spec for .sdf files (SDF Modeler 0.6 format, unchanged): {\"shapes\": [ <shape>, ... ], \"resolution\": 6, \"layer\": {...}}. `geode --build spec.json out.sdf`, `geode --describe out.sdf`, `geode --preview out.sdf out.png [--view iso|front|side|top|back] [--highlight NAME]`.",
        "conventions": [
            "Y is up. Units are the file's own (SDF Modeler shows them as metres). Angles in a spec are DEGREES (the file stores radians, rotation order Rz·Ry·Rx).",
            "`size` is the FULL extent of a shape (a sphere's radii and a cube's half extents are size/2). A number means a uniform size.",
            "Cylinder, prism and polygon run along their local Y axis: `size` = [diameter, length, diameter]. Use `axis` (x|y|z) to point that axis elsewhere, or `from` and `to` (two points) with `radius` to put a cylinder between them (with round 1 the ends are sphere centres, i.e. a capsule from point to point).",
            "Shapes combine front to back in list order; each shape's `mode` (add, sub, intersect, paint, ...) applies to everything before it in its group. `blend` is the smooth (or chamfer) width of that join. `seam` leaves the body whole and cuts a groove of the blend's shape where the shape's surface crosses it (nothing at blend 0; Geode-only: SDF Modeler does not know it).",
            "A capsule is a cylinder with round 1. A torus is a cylinder with round 1 minus a smaller cylinder with a blend (preset \"torus\"). A hollow tube is a cylinder minus a cylinder (preset \"tube\").",
            "Shapes list in `shapes` order; a `children` list makes a group (own position, rotation, size) whose members are placed in the group's frame. `mirror` (\"x\", \"z\", \"xz\") mirrors a shape or group across the plane through its parent's origin. A shape's mirror folds the coordinate to its absolute value: put the shape on the POSITIVE side only (x > 0 for mirror x), a shape placed on the negative side vanishes. A group's mirror also keeps the positive side of the plane and mirrors it (what the group has past the plane is dropped, so a cut is not refilled by the reflection); the group itself may sit anywhere.",
            "Prefer rounding every shape a little (`round`, `blend`): hard primitives look like blocks.",
            "After every change run `geode --preview` and read the picture; `geode --validate` also reports bounds, shapes buried inside others and pieces that float apart.",
        ],
        "brushes": {
            "sphere": "An ellipsoid with radii size/2. round, bevel, cone and thickness do nothing.",
            "cube": "A box with rounded edges: round 0..1 rounds all edges (1 on a square section = capsule-like pill), bevel rounds the vertical edges, cone tapers toward +Y (0..1), thickness < 1 hollows it (a tube open at both ends).",
            "cylinder": "A cylinder along Y: round 0..1 rounds the rim (1 = capsule), bevel rounds the rim further.",
            "prism": "A triangular prism along Y; round and bevel round the edges.",
            "polygon": "A regular n-gon prism along Y: points = sides, star 0..1 makes a star, round and bevel round the edges.",
            "lathe": "A profile turned around the local Y axis: `profile` [[radius, height], ...] (heights increasing, 2 to 22 points) through which the radius runs as a smooth curve that never overshoots; radius 0 at an end closes it to a point (an onion dome's tip), a radius above 0 leaves a flat end. Exact distance to the smooth curve (no facets at any zoom); per point about half a 10-point spline's cost. Heights are relative to `at`: put `at` at the middle of the profile, not at the ground, so its bounds stay tight. `size` scales the profile (X the radius, Y the height; default 1 = the profile's own units). No round, bevel or repeat; mirror works (one lathe mirrored xz makes four). Geode-only: SDF Modeler cannot open a file with a lathe.",
        },
        "modes": MODES,
        "shape_keys": {
            "name": "label shown in the app and in --validate messages",
            "brush": BRUSHES,
            "preset": PRESETS,
            "at": "[x, y, z] position (the shape's centre)",
            "size": "number or [x, y, z] full extent; `length` and `diameter` are shorthands for [diameter, length, diameter]",
            "rotate": "[x, y, z] degrees; not together with axis, from or to",
            "axis": "x | y | z: the direction the shape's long (Y) axis points",
            "from": "[x, y, z] start point; with `to` and `radius`: a cylinder between the two points",
            "color": "[r, g, b] 0..1 or \"#rrggbb\"",
            "mirror": "\"x\", \"y\", \"z\" or a combination such as \"xz\"; on a group (or preset made of several shapes) it keeps the positive side of the plane and mirrors that, so build one side (\"xz\" = 4 images)",
            "repeat": "{\"linear\": [nx, ny, nz], \"steps\": [sx, sy, sz]} or {\"radial\": n, \"radius\": r, \"axis\": \"x|y|z\"}; a shape placed with from/to is copied about the PARENT's axis instead (repeat.radius must be 0 or left out; linear steps shift from and to); on a group every copy of the group is evaluated (linear: centred on `at`, steps in the group's units; radial: each copy `radius` from `at`, turned about `axis`; odd linear copies are not flipped, unlike a shape's); the Composer shows the group's own Repetition and Symmetry settings, at most 4096 copies in all (more and they are ignored)",
            "children": "a list of shapes: makes this a group",
            "profile": "lathe only: [[radius, height], ...], heights increasing",
            "points": "a list of [x, y, z, radius]: makes this a spline (a tube of varying radius through the points); `curvature` 0..1, `spline_behavior` precise|smooth",
            "hidden": "true to leave it out of the field",
            "other": "any stored parameter of the node (see shape_params), e.g. round, bevel, blend, mode, thickness, cone, star, points",
        },
        "shape_params": describe_params(&crate::composer::new_shape("cube")),
        "group_params": describe_params(&crate::composer::new_group()),
        "spline_params": describe_params(&crate::composer::new_spline()),
        "presets": {
            "capsule": "from, to, radius (or at, length, diameter, axis). A cylinder with round 1.",
            "torus": "at, major (ring radius, default 1), minor (tube radius, default 0.25), axis (the ring's axis, default y), blend (how round the inner wall is, default minor/2).",
            "tube": "A hollow cylinder: at, radius (outer, default 0.25), wall (default radius/4), length (default 1), axis, or from/to.",
            "wheel": "A tyre, rim and hub: at, radius (default 0.5), width (default radius/2), axis (default z), color (tyre), tyre_color, rim_color.",
            "rounded_box": "A cube with round 0.3 unless given: at, size.",
            "disc": "A flat cylinder: at, radius, length (thickness), axis.",
        },
        "layer": "{\"name\", \"roughness\", \"metallic\", \"emissive\", \"ior\", \"transparency\", \"position\", \"rotate\", \"scale\"}: the single layer of the file; all optional. For several layers use \"layers\": [{\"name\": ..., \"shapes\": [...], ...layer keys}, ...] instead of shapes and layer.",
        "example": {
            "shapes": [
                { "name": "body", "brush": "sphere", "at": [0, 1, 0], "size": [2, 1, 1], "color": "#cc1020", "round": 0.3 },
                { "preset": "wheel", "name": "front wheel", "at": [0.8, 0.5, 0], "radius": 0.5 },
                { "brush": "cylinder", "name": "fork", "from": [0.8, 0.5, 0.2], "to": [0.5, 1.3, 0.2], "radius": 0.04, "round": 1, "mirror": "z" }
            ]
        },
    })
}

// ---- small helpers --------------------------------------------------------------------------------------------------

fn nums(v: &Value, n: usize, what: &str) -> Result<Vec<f64>> {
    let items = v.as_array().ok_or(format!("{what} must be a list of {n} numbers"))?;
    if items.len() != n {
        return Err(format!("{what} must have {n} numbers, not {}", items.len()));
    }
    items.iter().map(|x| x.as_f64().ok_or(format!("{what} must hold numbers"))).collect()
}

fn vec3(v: &Value, what: &str) -> Result<[f64; 3]> {
    let a = nums(v, 3, what)?;
    Ok([a[0], a[1], a[2]])
}

type Result<T> = std::result::Result<T, String>;

fn splat_or_vec3(v: &Value, what: &str) -> Result<[f64; 3]> {
    match v.as_f64() {
        Some(x) => Ok([x; 3]),
        None => vec3(v, what),
    }
}

fn colour(v: &Value) -> Result<[f64; 3]> {
    if let Some(s) = v.as_str() {
        let h = s.trim_start_matches('#');
        if h.len() == 6 {
            if let Ok(n) = u32::from_str_radix(h, 16) {
                return Ok([(n >> 16 & 255) as f64 / 255.0, (n >> 8 & 255) as f64 / 255.0, (n & 255) as f64 / 255.0]);
            }
        }
        return Err(format!("color \"{s}\" is not #rrggbb"));
    }
    vec3(v, "color")
}

fn rad(d: [f64; 3]) -> [f64; 3] {
    d.map(f64::to_radians)
}

fn deg(r: [f64; 3]) -> [f64; 3] {
    r.map(|x| (x.to_degrees() * 1e4).round() / 1e4)
}

/// Euler angles (radians, `Rz · Rx`) that turn the local Y axis toward `dir`.
fn y_toward(dir: [f64; 3]) -> [f64; 3] {
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if len < 1e-12 {
        return [0.0; 3];
    }
    let d = dir.map(|x| x / len);
    let alpha = d[2].clamp(-1.0, 1.0).asin();
    let gamma = if d[0].abs() < 1e-12 && d[1].abs() < 1e-12 { 0.0 } else { (-d[0]).atan2(d[1]) };
    [alpha, 0.0, gamma]
}

fn axis_rotation(axis: &str) -> Result<[f64; 3]> {
    match axis {
        "y" => Ok([0.0; 3]),
        "x" => Ok([0.0, 0.0, -std::f64::consts::FRAC_PI_2]),
        "z" => Ok([std::f64::consts::FRAC_PI_2, 0.0, 0.0]),
        other => Err(format!("axis must be x, y or z, not \"{other}\"")),
    }
}

/// Numbers compare by value (0 and 0.0 are the same), arrays and objects element by element.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => (x.as_f64().unwrap_or(0.0) - y.as_f64().unwrap_or(0.0)).abs() < 1e-9,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q)),
        _ => a == b,
    }
}

// ---- build --------------------------------------------------------------------------------------------------------

/// Placement of a shape or group, from `at`, `size`, `rotate`, `axis`, `from`/`to` and friends.
struct Placement {
    length: Option<f64>,
    radius: Option<f64>,
}

fn place(node: &mut Node, o: &Map<String, Value>, ctx: &str) -> Result<Placement> {
    let mut out = Placement { length: None, radius: None };
    if let Some(v) = o.get("at") {
        node.position = vec3(v, &format!("{ctx}: at"))?;
    }
    if let Some(v) = o.get("size") {
        node.scale = splat_or_vec3(v, &format!("{ctx}: size"))?;
    }
    let diameter = o.get("diameter").map(|v| v.as_f64().ok_or(format!("{ctx}: diameter must be a number"))).transpose()?;
    let length = o.get("length").map(|v| v.as_f64().ok_or(format!("{ctx}: length must be a number"))).transpose()?;
    if diameter.is_some() || length.is_some() {
        node.scale = [diameter.unwrap_or(node.scale[0]), length.unwrap_or(node.scale[1]), diameter.unwrap_or(node.scale[2])];
    }
    let exclusive = ["rotate", "axis", "from"].iter().filter(|k| o.contains_key(**k)).count();
    if exclusive > 1 {
        return Err(format!("{ctx}: use only one of rotate, axis and from/to"));
    }
    if let Some(v) = o.get("rotate") {
        node.rotation = rad(vec3(v, &format!("{ctx}: rotate"))?);
    }
    if let Some(v) = o.get("axis") {
        node.rotation = axis_rotation(v.as_str().ok_or(format!("{ctx}: axis must be \"x\", \"y\" or \"z\""))?).map_err(|e| format!("{ctx}: {e}"))?;
    }
    if let Some(from) = o.get("from") {
        let to = o.get("to").ok_or(format!("{ctx}: from needs to"))?;
        let (a, b) = (vec3(from, &format!("{ctx}: from"))?, vec3(to, &format!("{ctx}: to"))?);
        let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len < 1e-9 {
            return Err(format!("{ctx}: from and to are the same point"));
        }
        let r = match o.get("radius").and_then(Value::as_f64) {
            Some(r) => r,
            None if o.contains_key("diameter") => diameter.unwrap_or(0.1) / 2.0,
            None => return Err(format!("{ctx}: from/to needs a radius")),
        };
        node.position = [0, 1, 2].map(|i| (a[i] + b[i]) / 2.0);
        node.rotation = y_toward(d);
        // With round 1 the caps count toward the length: make the points the sphere centres of the capsule.
        let round = o.get("round").and_then(Value::as_f64).or_else(|| node.number("round")).unwrap_or(0.0);
        let total = if round >= 0.999 { len + 2.0 * r } else { len };
        node.scale = [2.0 * r, total, 2.0 * r];
        out.length = Some(len);
        out.radius = Some(r);
    } else if o.contains_key("to") {
        return Err(format!("{ctx}: to needs from"));
    }
    if let Some(v) = o.get("color") {
        node.color = colour(v).map_err(|e| format!("{ctx}: {e}"))?;
    }
    if let Some(v) = o.get("name") {
        node.name = v.as_str().ok_or(format!("{ctx}: name must be text"))?.to_string();
    }
    if let Some(v) = o.get("hidden") {
        node.hidden = v.as_bool().ok_or(format!("{ctx}: hidden must be true or false"))?;
    }
    Ok(out)
}

fn check_choice(key: &str, v: &Value, ctx: &str) -> Result<()> {
    let choices: &[&str] = match key {
        "mode" => &MODES,
        "brush" => &BRUSHES,
        "repeat_mode" => &["linear", "radial"],
        "repeat_axis" => &["x", "y", "z"],
        "spline_behavior" => &["precise", "smooth"],
        _ => return Ok(()),
    };
    match v.as_str() {
        Some(s) if choices.contains(&s) => Ok(()),
        _ => Err(format!("{ctx}: {key} must be one of {}", choices.join(", "))),
    }
}

/// Stored parameters, mirrors and repeats: checked against the node's own defaults.
fn apply_params(node: &mut Node, o: &Map<String, Value>, ctx: &str) -> Result<()> {
    if let Some(m) = o.get("mirror") {
        let s = m.as_str().ok_or(format!("{ctx}: mirror must be text such as \"xz\""))?;
        for c in s.chars() {
            if !matches!(c, 'x' | 'y' | 'z') {
                return Err(format!("{ctx}: mirror takes the letters x, y and z"));
            }
            node.params.insert(format!("mirror_{c}"), true.into());
        }
    }
    if let Some(r) = o.get("repeat") {
        let r = r.as_object().ok_or(format!("{ctx}: repeat must be an object"))?;
        if let Some(n) = r.get("linear") {
            node.params.insert("repeat_mode".into(), "linear".into());
            node.params.insert("linear_repeats".into(), json!(nums(n, 3, &format!("{ctx}: repeat.linear"))?));
            if let Some(s) = r.get("steps") {
                node.params.insert("steps".into(), json!(nums(s, 3, &format!("{ctx}: repeat.steps"))?));
            }
        } else if let Some(n) = r.get("radial") {
            node.params.insert("repeat_mode".into(), "radial".into());
            node.params.insert("radial_repeats".into(), n.clone());
            for (from, to) in [("radius", "radius"), ("axis", "repeat_axis")] {
                if let Some(v) = r.get(from) {
                    node.params.insert(to.into(), v.clone());
                }
            }
        } else {
            return Err(format!("{ctx}: repeat needs \"linear\" or \"radial\""));
        }
    }
    for (k, v) in o {
        if SPEC_KEYS.contains(&k.as_str()) && !(k == "points" && v.is_number()) {
            continue;
        }
        let key = if k == "behaviour" || k == "behavior" { "spline_behavior" } else { k.as_str() };
        let Some(default) = node.params.get(key) else {
            let mut valid: Vec<String> = node.params.keys().cloned().collect();
            valid.extend(SPEC_KEYS.iter().map(|s| s.to_string()));
            return Err(format!("{ctx}: unknown setting \"{k}\" for a {} (valid: {})", node.kind, valid.join(", ")));
        };
        check_choice(key, v, ctx)?;
        let ok = match default {
            Value::Bool(_) => v.is_boolean(),
            Value::Number(_) => v.is_number(),
            Value::String(_) => v.is_string(),
            Value::Array(a) => v.as_array().is_some_and(|b| b.len() == a.len() && b.iter().all(Value::is_number)),
            _ => true,
        };
        if !ok {
            return Err(format!("{ctx}: setting \"{k}\" has the wrong type (default {default})"));
        }
        node.params.insert(key.to_string(), v.clone());
    }
    Ok(())
}

fn cylinder(name: &str, size: [f64; 3], at: [f64; 3], colour: [f64; 3], mode: &str, round: f64, blend: f64) -> Node {
    let mut n = crate::composer::new_shape("cylinder");
    n.name = name.into();
    n.scale = size;
    n.position = at;
    n.color = colour;
    n.params.insert("mode".into(), mode.into());
    n.params.insert("round".into(), round.into());
    n.params.insert("blend".into(), blend.into());
    n
}

fn num(o: &Map<String, Value>, key: &str, default: f64, ctx: &str) -> Result<f64> {
    match o.get(key) {
        None => Ok(default),
        Some(v) => v.as_f64().ok_or(format!("{ctx}: {key} must be a number")),
    }
}

/// A preset: a plain shape or a group of plain shapes.
fn preset(name: &str, o: &Map<String, Value>, ctx: &str) -> Result<Node> {
    let main = match o.get("color") {
        Some(v) => colour(v).map_err(|e| format!("{ctx}: {e}"))?,
        None => [0.8; 3],
    };
    let mut group = crate::composer::new_group();
    group.name = name.replace('_', " ");
    group.color = main;
    // The group takes the placement; its children are built in its own frame (Y is the preset's axis).
    let mut o2 = o.clone();
    if name == "wheel" && !o.contains_key("axis") && !o.contains_key("rotate") && !o.contains_key("from") {
        o2.insert("axis".into(), "z".into());
    }
    for k in ["size", "diameter", "length"] {
        o2.remove(k);
    }
    let p = place(&mut group, &o2, ctx)?;
    match name {
        "capsule" => {
            let mut c = crate::composer::new_shape("cylinder");
            c.params.insert("round".into(), 1.into());
            let mut o3 = o.clone();
            o3.entry("round").or_insert(1.into());
            place(&mut c, &o3, ctx)?;
            apply_params(&mut c, &o3, ctx)?;
            if c.name == "Cylinder" {
                c.name = "capsule".into();
            }
            return Ok(c);
        }
        "rounded_box" => {
            let mut c = crate::composer::new_shape("cube");
            let mut o3 = o.clone();
            o3.entry("round").or_insert(0.3.into());
            place(&mut c, &o3, ctx)?;
            apply_params(&mut c, &o3, ctx)?;
            if c.name == "Cube" {
                c.name = "rounded box".into();
            }
            return Ok(c);
        }
        "disc" => {
            let r = num(o, "radius", 0.5, ctx)?;
            let t = num(o, "length", r * 0.2, ctx)?;
            let mut c = cylinder("disc", [2.0 * r, t, 2.0 * r], [0.0; 3], main, "add", 0.2, 0.02);
            c.position = group.position;
            c.rotation = group.rotation;
            apply_params(&mut c, &o.iter().filter(|(k, _)| !matches!(k.as_str(), "radius" | "length")).map(|(k, v)| (k.clone(), v.clone())).collect(), ctx)?;
            if let Some(n) = o.get("name").and_then(Value::as_str) {
                c.name = n.into();
            }
            return Ok(c);
        }
        "torus" => {
            let (big, small) = (num(o, "major", 1.0, ctx)?, num(o, "minor", 0.25, ctx)?);
            if small >= big {
                return Err(format!("{ctx}: torus minor ({small}) must be smaller than major ({big})"));
            }
            let blend = num(o, "blend", small * 0.5, ctx)?;
            group.children = Some(vec![
                cylinder("outer", [2.0 * (big + small), 2.0 * small, 2.0 * (big + small)], [0.0; 3], main, "add", 1.0, 0.0),
                cylinder("hole", [2.0 * (big - small), 4.0 * small, 2.0 * (big - small)], [0.0; 3], main, "sub", 0.0, blend),
            ]);
            group.params.remove("blend");
        }
        "tube" => {
            let r = p.radius.unwrap_or(num(o, "radius", 0.25, ctx)?);
            let wall = num(o, "wall", r * 0.25, ctx)?;
            let len = p.length.unwrap_or(num(o, "length", 1.0, ctx)?);
            if wall >= r {
                return Err(format!("{ctx}: tube wall ({wall}) must be smaller than radius ({r})"));
            }
            group.children = Some(vec![
                cylinder("outer", [2.0 * r, len, 2.0 * r], [0.0; 3], main, "add", 0.1, 0.0),
                cylinder("bore", [2.0 * (r - wall), len + 0.2, 2.0 * (r - wall)], [0.0; 3], main, "sub", 0.0, 0.0),
            ]);
        }
        "wheel" => {
            let r = num(o, "radius", 0.5, ctx)?;
            let w = num(o, "width", r * 0.5, ctx)?;
            let tyre = match o.get("tyre_color") {
                Some(v) => colour(v)?,
                None if o.contains_key("color") => main,
                None => [0.08, 0.08, 0.09],
            };
            let rim = match o.get("rim_color") {
                Some(v) => colour(v)?,
                None => [0.55, 0.57, 0.6],
            };
            group.children = Some(vec![
                cylinder("tyre", [2.0 * r, w, 2.0 * r], [0.0; 3], tyre, "add", 0.5, 0.0),
                cylinder("rim", [1.3 * r, w * 1.03, 1.3 * r], [0.0; 3], rim, "add", 0.1, 0.0),
                cylinder("hub", [0.45 * r, w * 1.2, 0.45 * r], [0.0; 3], tyre, "add", 0.2, 0.0),
            ]);
        }
        other => return Err(format!("{ctx}: unknown preset \"{other}\" (presets: {})", PRESETS.join(", "))),
    }
    let rest: Map<String, Value> = o.iter().filter(|(k, _)| !matches!(k.as_str(), "major" | "minor" | "wall" | "width" | "tyre_color" | "rim_color" | "blend" | "radius" | "length")).map(|(k, v)| (k.clone(), v.clone())).collect();
    apply_params(&mut group, &rest, ctx)?;
    Ok(group)
}

/// The shapes of a list entry by entry; `nodes_from` may give several for one.
fn nodes_list(list: &[Value], what: &str) -> Result<Vec<Node>> {
    let mut out = Vec::new();
    for (i, v) in list.iter().enumerate() {
        out.extend(nodes_from(v, &format!("{what}[{i}]"))?);
    }
    Ok(out)
}

/// One spec entry as one or more nodes. A `repeat` on a shape placed with `from`/`to` becomes copies (a shape's repeat
/// turns about its own tilted axis, not the parent's).
fn nodes_from(v: &Value, ctx: &str) -> Result<Vec<Node>> {
    let o = v.as_object().ok_or(format!("{ctx}: a shape must be an object"))?;
    if let (Some(from), Some(to), Some(rep)) = (o.get("from"), o.get("to"), o.get("repeat")) {
        let rep = rep.as_object().ok_or(format!("{ctx}: repeat must be an object"))?;
        let (a, b) = (vec3(from, &format!("{ctx}: from"))?, vec3(to, &format!("{ctx}: to"))?);
        let copies: Vec<([f64; 3], [f64; 3])> = if let Some(n) = rep.get("radial") {
            if rep.get("radius").and_then(Value::as_f64).is_some_and(|r| r != 0.0) {
                return Err(format!("{ctx}: with from/to the points place the shape: leave out repeat.radius (or use 0); the copies turn about the parent's axis"));
            }
            let n = n.as_u64().filter(|n| (1..=256).contains(n)).ok_or(format!("{ctx}: repeat.radial must be a whole number from 1 to 256"))?;
            let axis = match rep.get("axis").and_then(Value::as_str).unwrap_or("x") {
                "x" => 0,
                "y" => 1,
                "z" => 2,
                _ => return Err(format!("{ctx}: repeat.axis must be x, y or z")),
            };
            let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
            let turn = |p: [f64; 3], k: u64| {
                let (s, c) = (std::f64::consts::TAU * k as f64 / n as f64).sin_cos();
                let mut q = p;
                q[u] = c * p[u] - s * p[w];
                q[w] = s * p[u] + c * p[w];
                q
            };
            (0..n).map(|k| (turn(a, k), turn(b, k))).collect()
        } else if let Some(n) = rep.get("linear") {
            let counts = nums(n, 3, &format!("{ctx}: repeat.linear"))?;
            let steps = match rep.get("steps") {
                Some(s) => nums(s, 3, &format!("{ctx}: repeat.steps"))?,
                None => vec![1.5; 3],
            };
            if counts.iter().any(|c| *c < 1.0 || c.fract() != 0.0) || counts.iter().product::<f64>() > 4096.0 {
                return Err(format!("{ctx}: repeat.linear needs whole counts of at least 1 (at most 4096 copies)"));
            }
            let mut out = Vec::new();
            for i in 0..counts[0] as u32 {
                for j in 0..counts[1] as u32 {
                    for k in 0..counts[2] as u32 {
                        let d = [i as f64 * steps[0], j as f64 * steps[1], k as f64 * steps[2]];
                        out.push((std::array::from_fn(|c| a[c] + d[c]), std::array::from_fn(|c| b[c] + d[c])));
                    }
                }
            }
            out
        } else {
            return Err(format!("{ctx}: repeat needs \"linear\" or \"radial\""));
        };
        let mut out = Vec::new();
        for (a, b) in copies {
            let mut one = o.clone();
            one.remove("repeat");
            one.insert("from".into(), json!(a));
            one.insert("to".into(), json!(b));
            out.extend(nodes_from(&Value::Object(one), ctx)?);
        }
        return Ok(out);
    }
    Ok(vec![node_from(v, ctx)?])
}

fn node_from(v: &Value, ctx: &str) -> Result<Node> {
    let o = v.as_object().ok_or(format!("{ctx}: a shape must be an object"))?;
    if let Some(p) = o.get("preset") {
        return preset(p.as_str().ok_or(format!("{ctx}: preset must be text"))?, o, ctx);
    }
    let label = o.get("name").and_then(Value::as_str).unwrap_or("?").to_string();
    let ctx = format!("{ctx} ({label})");
    let ctx = ctx.as_str();
    if let Some(points) = o.get("points").filter(|p| !p.is_number()) {
        let mut spline = crate::composer::new_spline();
        let list = points.as_array().ok_or(format!("{ctx}: points must be a list of [x, y, z, radius]"))?;
        if list.len() < 2 {
            return Err(format!("{ctx}: a spline needs at least two points"));
        }
        let mut children = Vec::new();
        for (i, p) in list.iter().enumerate() {
            let a = nums(p, 4, &format!("{ctx}: points[{i}]"))?;
            children.push(crate::composer::new_control_point([a[0], a[1], a[2]], a[3] * 2.0));
        }
        spline.children = Some(children);
        place(&mut spline, o, ctx)?;
        apply_params(&mut spline, o, ctx)?;
        return Ok(spline);
    }
    if let Some(children) = o.get("children") {
        let mut group = crate::composer::new_group();
        group.children = Some(nodes_list(children.as_array().ok_or(format!("{ctx}: children must be a list"))?, &format!("{ctx}.children"))?);
        place(&mut group, o, ctx)?;
        apply_params(&mut group, o, ctx)?;
        return Ok(group);
    }
    let brush = o.get("brush").and_then(Value::as_str).ok_or(format!("{ctx}: a shape needs a brush ({}), a preset, children or points", BRUSHES.join(", ")))?;
    if !BRUSHES.contains(&brush) {
        return Err(format!("{ctx}: unknown brush \"{brush}\" (brushes: {})", BRUSHES.join(", ")));
    }
    let mut node = crate::composer::new_shape(brush);
    if brush == "lathe" {
        if o.contains_key("repeat") {
            return Err(format!("{ctx}: a lathe cannot repeat; use mirror, or one lathe per copy"));
        }
        if let Some(profile) = o.get("profile") {
            node.set("profile", lathe_profile(profile, ctx)?);
        }
    } else if o.contains_key("profile") {
        return Err(format!("{ctx}: profile is for the lathe brush"));
    }
    place(&mut node, o, ctx)?;
    apply_params(&mut node, o, ctx)?;
    Ok(node)
}

/// A lathe's `profile`, checked: 2 to `LATHE_PROFILE_POINTS` points `[radius, height]`, radii at least 0, heights increasing.
fn lathe_profile(v: &Value, ctx: &str) -> Result<Value> {
    let list = v.as_array().ok_or(format!("{ctx}: profile must be a list of [radius, height]"))?;
    let most = crate::sdf_model::LATHE_PROFILE_POINTS;
    if list.len() < 2 || list.len() > most {
        return Err(format!("{ctx}: a profile has 2 to {most} points, not {}", list.len()));
    }
    let mut last = f64::NEG_INFINITY;
    for (i, p) in list.iter().enumerate() {
        let a = nums(p, 2, &format!("{ctx}: profile[{i}]"))?;
        if a[0] < 0.0 {
            return Err(format!("{ctx}: profile[{i}] has a negative radius"));
        }
        if a[1] <= last {
            return Err(format!("{ctx}: profile heights must increase (profile[{i}] is [radius, height])"));
        }
        last = a[1];
    }
    Ok(v.clone())
}

/// A file from a spec (see the module docs); mistakes are rejected with a message naming the shape.
pub fn build(spec: &Value) -> Result<SdfFile> {
    if let Value::Object(o) = spec {
        // Several layers: each entry is a one-layer spec of its own ({name, shapes, ...}), in drawing order.
        if let Some(layers) = o.get("layers") {
            if o.keys().any(|k| !matches!(k.as_str(), "layers" | "resolution" | "about")) {
                return Err("a spec with \"layers\" has only layers, resolution and about; put shapes in each layer".into());
            }
            let layers = layers.as_array().filter(|l| !l.is_empty()).ok_or("\"layers\" must be a non-empty list")?;
            let mut file: Option<SdfFile> = None;
            for (i, entry) in layers.iter().enumerate() {
                let mut entry = entry.as_object().ok_or(format!("layers[{i}] must be an object"))?.clone();
                let shapes = entry.remove("shapes").ok_or(format!("layers[{i}] needs a \"shapes\" list"))?;
                let mut one = Map::new();
                one.insert("shapes".into(), shapes);
                one.insert("layer".into(), Value::Object(entry));
                if let Some(r) = o.get("resolution") {
                    one.insert("resolution".into(), r.clone());
                }
                let mut built = build(&Value::Object(one)).map_err(|e| format!("layers[{i}]: {e}"))?;
                match &mut file {
                    None => file = Some(built),
                    Some(f) => {
                        built.layers[0].assembly = f.assemblies.len();
                        f.assemblies.append(&mut built.assemblies);
                        f.layers.append(&mut built.layers);
                    }
                }
            }
            return Ok(file.expect("at least one layer"));
        }
        for k in o.keys() {
            if !matches!(k.as_str(), "shapes" | "resolution" | "layer" | "about") {
                return Err(format!("unknown key \"{k}\" (the spec has shapes, resolution, layer, or layers)"));
            }
        }
    }
    let (shapes, o) = match spec {
        Value::Array(_) => (spec.clone(), Map::new()),
        Value::Object(o) => (o.get("shapes").cloned().ok_or("the spec needs a \"shapes\" list")?, o.clone()),
        _ => return Err("the spec must be an object with a \"shapes\" list".into()),
    };
    let list = shapes.as_array().ok_or("\"shapes\" must be a list")?;
    let nodes = nodes_list(list, "shapes")?;
    let mut layer = Layer { name: "Layer".into(), assembly: 0, hidden: false, position: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3], extra: Map::new() };
    for (k, v) in [("roughness", json!(0.3)), ("metallic", json!(0)), ("emissive", json!(0)), ("ior", json!(1)), ("transparency", json!(0)), ("image", json!("")), ("image_opacity", json!(1))] {
        layer.extra.insert(k.into(), v);
    }
    if let Some(l) = o.get("layer") {
        let l = l.as_object().ok_or("layer must be an object")?;
        for (k, v) in l {
            match k.as_str() {
                "name" => layer.name = v.as_str().ok_or("layer name must be text")?.into(),
                "position" => layer.position = vec3(v, "layer position")?,
                "scale" => layer.scale = splat_or_vec3(v, "layer scale")?,
                "rotate" => layer.rotation = rad(vec3(v, "layer rotate")?),
                "roughness" | "metallic" | "emissive" | "ior" | "transparency" | "image_opacity" if v.is_number() => {
                    layer.extra.insert(k.clone(), v.clone());
                }
                _ => return Err(format!("unknown layer key \"{k}\" (name, roughness, metallic, emissive, ior, transparency, position, rotate, scale)")),
            }
        }
    }
    let resolution = o.get("resolution").map(|r| r.as_u64().ok_or("resolution must be a whole number")).transpose()?.unwrap_or(6) as u32;
    Ok(SdfFile {
        version: [0, 6, 1],
        environment: json!({ "use_lightmap": false, "lightmap": "", "lightmap_rotation": 0, "luminance": 1, "color": [0.327, 0.333, 0.34] }),
        assemblies: vec![Assembly { resolution, shapes: nodes, extra: Map::new() }],
        layers: vec![layer],
        extra: Map::new(),
    })
}

// ---- describe -----------------------------------------------------------------------------------------------------

fn describe_node(n: &Node) -> Value {
    let mut o = Map::new();
    o.insert("name".into(), n.name.clone().into());
    let base = match n.kind.as_str() {
        "group" => crate::composer::new_group(),
        "spline" => crate::composer::new_spline(),
        _ => crate::composer::new_shape(n.text("brush").unwrap_or("cube")),
    };
    if n.kind == "shape" {
        o.insert("brush".into(), n.text("brush").unwrap_or("cube").into());
    }
    if n.hidden {
        o.insert("hidden".into(), true.into());
    }
    if n.position != [0.0; 3] {
        o.insert("at".into(), json!(n.position));
    }
    if n.scale != [1.0; 3] && n.kind != "spline" {
        o.insert("size".into(), json!(n.scale));
    }
    if n.rotation != [0.0; 3] {
        o.insert("rotate".into(), json!(deg(n.rotation)));
    }
    o.insert("color".into(), json!(n.color));
    for (k, v) in &n.params {
        if k == "brush" || base.params.get(k).is_some_and(|d| same(d, v)) {
            continue;
        }
        o.insert(k.clone(), v.clone());
    }
    match n.kind.as_str() {
        "group" => {
            o.insert("children".into(), Value::Array(n.children().iter().map(describe_node).collect()));
        }
        "spline" => {
            let pts: Vec<Value> = n.children().iter().map(|c| json!([c.position[0], c.position[1], c.position[2], c.scale[0] / 2.0])).collect();
            o.insert("points".into(), Value::Array(pts));
        }
        _ => {}
    }
    Value::Object(o)
}

/// One layer as a spec entry: `shapes` (its assembly's) plus the layer's own keys, flat as `build` reads them in `layers`.
fn describe_layer(file: &SdfFile, layer: &Layer, flat: bool) -> Map<String, Value> {
    let mut o = Map::new();
    let assembly = file.assemblies.get(layer.assembly).or(file.assemblies.first());
    o.insert("shapes".into(), assembly.map_or(json!([]), |a| Value::Array(a.shapes.iter().map(describe_node).collect())));
    let mut lo = Map::new();
    if layer.name != "Layer" || flat {
        lo.insert("name".into(), layer.name.clone().into());
    }
    if layer.position != [0.0; 3] {
        lo.insert("position".into(), json!(layer.position));
    }
    if layer.rotation != [0.0; 3] {
        lo.insert("rotate".into(), json!(deg(layer.rotation)));
    }
    if layer.scale != [1.0; 3] {
        lo.insert("scale".into(), json!(layer.scale));
    }
    for (k, d) in [("roughness", 0.3), ("metallic", 0.0), ("emissive", 0.0), ("ior", 1.0), ("transparency", 0.0)] {
        if let Some(v) = layer.extra.get(k).and_then(Value::as_f64) {
            if (v - d).abs() > 1e-9 {
                lo.insert(k.into(), v.into());
            }
        }
    }
    if flat {
        o.extend(lo);
    } else if !lo.is_empty() {
        o.insert("layer".into(), Value::Object(lo));
    }
    o
}

/// A file as a spec: `build(&describe(f))` gives the same shapes back. One layer: `shapes` and `layer`; several: `layers`.
pub fn describe(file: &SdfFile) -> Value {
    let resolution = file.assemblies.first().map_or(6, |a| a.resolution);
    let mut o = if file.layers.len() > 1 {
        let mut o = Map::new();
        o.insert("layers".into(), Value::Array(file.layers.iter().map(|l| Value::Object(describe_layer(file, l, true))).collect()));
        o
    } else {
        file.layers.first().map_or_else(|| Map::from_iter([("shapes".to_string(), json!([]))]), |l| describe_layer(file, l, false))
    };
    if resolution != 6 {
        o.insert("resolution".into(), resolution.into());
    }
    if file.assemblies.iter().any(|a| a.resolution != resolution) {
        o.insert("about".into(), "the layers have different resolutions; only the first is kept".into());
    }
    Value::Object(o)
}

// ---- analysis (validate) --------------------------------------------------------------------------------------------

fn node_at<'a>(file: &'a SdfFile, assembly: usize, path: &[usize]) -> Option<&'a Node> {
    let mut list = &file.assemblies.get(assembly)?.shapes;
    let mut node = None;
    for &i in path {
        let n = list.get(i)?;
        node = Some(n);
        list = n.children.as_ref().map_or(&EMPTY, |c| c);
    }
    node
}

static EMPTY: Vec<Node> = Vec::new();

/// The box around what the field really fills: `file_scene` bounds count every shape at full size, even where an intersect
/// clips it, so a pointed arch cut from two big cylinders reports a box ten times too large. Sampled on a 72-cell grid.
pub fn tight_bounds(fields: &[crate::sdf_model::LayerField], lo: [f64; 3], hi: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    use rayon::prelude::*;
    let longest = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(1e-9);
    let cell = longest / 72.0;
    let dims = [0, 1, 2].map(|a| ((hi[a] - lo[a]) / cell).ceil() as usize + 1);
    let visible: Vec<&crate::sdf_model::LayerField> = fields.iter().filter(|f| !f.hidden).collect();
    let total = dims[0] * dims[1] * dims[2];
    let found: Option<([f64; 3], [f64; 3])> = (0..total)
        .into_par_iter()
        .filter_map(|i| {
            let (x, y, z) = (i % dims[0], i / dims[0] % dims[1], i / (dims[0] * dims[1]));
            let p = [lo[0] + x as f64 * cell, lo[1] + y as f64 * cell, lo[2] + z as f64 * cell];
            let d = visible.iter().filter_map(|f| f.distance(p)).fold(f64::MAX, f64::min);
            (d < cell * 0.75).then_some((p, p))
        })
        .reduce_with(|a, b| ([0, 1, 2].map(|k| a.0[k].min(b.0[k])), [0, 1, 2].map(|k| a.1[k].max(b.1[k]))));
    match found {
        Some((a, b)) => ([0, 1, 2].map(|k| (a[k] - cell).max(lo[k])), [0, 1, 2].map(|k| (b[k] + cell).min(hi[k]))),
        None => (lo, hi),
    }
}

/// One layer's distances on a grid fitted to it, 96 cells along its longest side.
struct LayerGrid {
    origin: [f64; 3],
    cell: f64,
    dims: [usize; 3],
    d: Vec<f32>,
}

impl LayerGrid {
    fn new(field: &crate::sdf_model::LayerField) -> Option<LayerGrid> {
        use rayon::prelude::*;
        let (lo, hi) = field.world_bounds()?;
        let (lo, hi) = tight_bounds(std::slice::from_ref(field), lo, hi);
        let cell = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max).max(1e-6) / 96.0;
        let origin = lo.map(|v| v - 2.0 * cell);
        let dims = [0, 1, 2].map(|a| ((hi[a] - lo[a]) / cell).ceil() as usize + 5);
        let mut grid = LayerGrid { origin, cell, dims, d: Vec::new() };
        grid.d = (0..dims[0] * dims[1] * dims[2]).into_par_iter().map(|i| field.distance(grid.point(i)).unwrap_or(f64::MAX) as f32).collect();
        Some(grid)
    }

    fn xyz(&self, i: usize) -> [usize; 3] {
        [i % self.dims[0], i / self.dims[0] % self.dims[1], i / (self.dims[0] * self.dims[1])]
    }

    fn point(&self, i: usize) -> [f64; 3] {
        let at = self.xyz(i);
        [0, 1, 2].map(|a| self.origin[a] + at[a] as f64 * self.cell)
    }

    /// How much of cell `i` lies inside, 0 to 1.
    fn fill(&self, i: usize) -> f64 {
        (0.5 - self.d[i] as f64 / self.cell).clamp(0.0, 1.0)
    }

    /// The volume that `keep` lets through, and its centre.
    fn volume(&self, keep: impl Fn([f64; 3]) -> bool + Sync) -> (f64, Option<[f64; 3]>) {
        use rayon::prelude::*;
        let [v, x, y, z] = (0..self.d.len())
            .into_par_iter()
            .filter_map(|i| {
                let (f, p) = (self.fill(i), self.point(i));
                (f > 0.0 && keep(p)).then(|| [f, f * p[0], f * p[1], f * p[2]])
            })
            .reduce(|| [0.0; 4], |a, b| [0, 1, 2, 3].map(|k| a[k] + b[k]));
        (v * self.cell.powi(3), (v > 0.0).then(|| [x / v, y / v, z / v]))
    }

    /// On which axes the layer is its own mirror image in the plane through the file's origin, to within `tolerance`.
    fn mirrored(&self, field: &crate::sdf_model::LayerField, tolerance: f64) -> [bool; 3] {
        use rayon::prelude::*;
        [0, 1, 2].map(|a| {
            (0..self.d.len()).into_par_iter().filter(|&i| (self.d[i] as f64).abs() < self.cell).all(|i| {
                let mut p = self.point(i);
                p[a] = -p[a];
                field.distance(p).is_some_and(|d| (d - self.d[i] as f64).abs() <= tolerance)
            })
        })
    }

    /// The surface area: the cells near the surface, each weighed by how fast the distance changes there.
    fn area(&self) -> f64 {
        use rayon::prelude::*;
        let step = [1, self.dims[0], self.dims[0] * self.dims[1]];
        let band = 1.5 * self.cell;
        let sum: f64 = (0..self.d.len())
            .into_par_iter()
            .filter(|&i| (self.d[i] as f64).abs() < band && (0..3).all(|a| (1..self.dims[a] - 1).contains(&self.xyz(i)[a])))
            .map(|i| {
                let slope = (0..3).map(|a| ((self.d[i + step[a]] - self.d[i - step[a]]) as f64 / (2.0 * self.cell)).powi(2)).sum::<f64>().sqrt();
                slope * (1.0 + (std::f64::consts::PI * self.d[i] as f64 / band).cos()) / (2.0 * band)
            })
            .sum();
        sum * self.cell.powi(3)
    }
}

/// How well the shape rolls as a wheel: the best of the three axes, and for it the axle's `center`, the `radius` (the axle's
/// greatest height above the ground in a turn) and `smoothness`, its least height over its greatest: 1 for a circle, 0.71 for
/// a square.
// shortcut: only the file's own axes are tried, so a wheel modelled at a slant scores low; search directions if that matters.
fn roll(grids: &[&LayerGrid]) -> Option<Value> {
    use rayon::prelude::*;
    const TURN: usize = 96; // a multiple of 6 and 8 corners
    let angle = |k: usize| (k as f64 / TURN as f64 * std::f64::consts::TAU).sin_cos();
    let best = [0, 1, 2]
        .into_iter()
        .filter_map(|axis| {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            // How far the shape reaches in each direction. A point inside has a ball of its distance round it inside too.
            let reach = grids
                .iter()
                .map(|g| {
                    (0..g.d.len())
                        .into_par_iter()
                        .filter(|&i| g.d[i] <= 0.0 && g.d[i] as f64 > -2.0 * g.cell)
                        .fold(
                            || [f64::MIN; TURN],
                            |mut far, i| {
                                let p = g.point(i);
                                for (k, f) in far.iter_mut().enumerate() {
                                    let (sin, cos) = angle(k);
                                    *f = f.max(p[u] * cos + p[v] * sin - g.d[i] as f64);
                                }
                                far
                            },
                        )
                        .reduce(|| [f64::MIN; TURN], |a, b| std::array::from_fn(|k| a[k].max(b[k])))
                })
                .reduce(|a, b| std::array::from_fn(|k| a[k].max(b[k])))?;
            if reach[0] == f64::MIN {
                return None;
            }
            // The axle: the point that leaves the least sway in the reach (its first harmonic).
            let (mut cu, mut cv) = (0.0, 0.0);
            for (k, r) in reach.iter().enumerate() {
                let (sin, cos) = angle(k);
                cu += 2.0 / TURN as f64 * r * cos;
                cv += 2.0 / TURN as f64 * r * sin;
            }
            let height = |k: usize| reach[k] - cu * angle(k).1 - cv * angle(k).0;
            let (low, high) = (0..TURN).map(height).fold((f64::MAX, f64::MIN), |(a, b), h| (a.min(h), b.max(h)));
            let ends = grids.iter().flat_map(|g| (0..g.d.len()).filter(|&i| g.d[i] <= 0.0).map(|i| g.point(i)[axis])).fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)));
            let mut center = [0.0; 3];
            (center[axis], center[u], center[v]) = (0.5 * (ends.0 + ends.1), cu, cv);
            Some((low.max(0.0) / high, high, axis, center))
        })
        .reduce(|a, b| if b.0 > a.0 { b } else { a })?;
    Some(json!({ "axis": (["x", "y", "z"][best.2]), "smoothness": best.0, "radius": best.1, "center": best.3 }))
}

/// The volume, area and centre of every visible layer, in the file's units. `net_volume` and `center` leave out what a layer
/// with less volume also fills, so a hoop sunk into a barrel counts once, as the hoop's. `symmetry` (of a layer, and of all of
/// them) is the `mode` the Remesh and Quad Mesh nodes take: shape only, not colours, to a thousandth of the longest side.
pub fn measure(file: &SdfFile) -> Value {
    let fields = crate::sdf_model::layer_fields(file);
    let grids: Vec<_> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| {
            let grid = LayerGrid::new(f);
            let volume = grid.as_ref().map_or(0.0, |g| g.volume(|_| true).0);
            (f, grid, volume)
        })
        .collect();
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for g in grids.iter().filter_map(|(_, g, _)| g.as_ref()) {
        for i in (0..g.d.len()).filter(|&i| g.d[i] <= 0.0) {
            let p = g.point(i);
            for a in 0..3 {
                lo[a] = lo[a].min(p[a] - 0.5 * g.cell);
                hi[a] = hi[a].max(p[a] + 0.5 * g.cell);
            }
        }
    }
    let tolerance = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max) * 1e-3;
    let mode = |axes: [bool; 3]| crate::symmetry::Symmetry::ALL.into_iter().find(|s| s.axes() == axes).unwrap_or_default();
    let mut all = [true; 3];
    let layers: Vec<Value> = grids
        .iter()
        .enumerate()
        .map(|(n, (field, grid, volume))| {
            // Equal volumes: the earlier layer keeps the space, so it still counts once.
            let smaller: Vec<_> = grids.iter().enumerate().filter(|(m, (_, _, v))| *m != n && (*v, *m) < (*volume, n)).map(|(_, (f, _, _))| *f).collect();
            let (net, center) = grid.as_ref().map_or((0.0, None), |g| g.volume(|p| !smaller.iter().any(|f| f.distance(p).is_some_and(|d| d <= 0.0))));
            let mirrored = grid.as_ref().map_or([true; 3], |g| g.mirrored(field, tolerance));
            all = [0, 1, 2].map(|a| all[a] && mirrored[a]);
            json!({ "name": field.name, "volume": volume, "net_volume": net, "area": grid.as_ref().map_or(0.0, LayerGrid::area), "center": center, "symmetry": mode(mirrored) })
        })
        .collect();
    let bounds = (lo[0] <= hi[0]).then_some([lo, hi]);
    let roll = roll(&grids.iter().filter_map(|(_, g, _)| g.as_ref()).collect::<Vec<_>>());
    json!({ "bounds": bounds, "symmetry": mode(all), "roll": roll, "layers": layers })
}

/// What a file measures: `(info lines, warnings)`. Bounds, counts, pieces that do not touch the rest, shapes whose surface
/// never reaches the result (buried or cut away).
pub fn analyse(file: &SdfFile) -> (Vec<String>, Vec<String>) {
    use rayon::prelude::*;
    let (mut info, mut warnings) = (Vec::new(), Vec::new());
    let fields = crate::sdf_model::layer_fields(file);
    let leaves: usize = fields.iter().map(|f| f.leaf_paths().len()).sum();
    info.push(format!("{} layer(s), {} shape(s)", file.layers.len(), leaves));
    let Some((lo, hi)) = crate::sdf_model::file_scene(&fields, None).bounds else {
        warnings.push("nothing to draw".into());
        return (info, warnings);
    };
    let (lo, hi) = tight_bounds(&fields, lo, hi);
    let size = [0, 1, 2].map(|a| hi[a] - lo[a]);
    info.push(format!("bounds x {:.3}..{:.3}, y {:.3}..{:.3}, z {:.3}..{:.3} (size {:.3} x {:.3} x {:.3}; y is up)", lo[0], hi[0], lo[1], hi[1], lo[2], hi[2], size[0], size[1], size[2]));
    let longest = size.iter().cloned().fold(0.0, f64::max).max(1e-6);
    let cell = longest / 72.0;
    let pad = cell * 2.0;
    let origin = [0, 1, 2].map(|a| lo[a] - pad);
    let dims = [0, 1, 2].map(|a| ((size[a] + 2.0 * pad) / cell).ceil() as usize + 1);
    let total = dims[0] * dims[1] * dims[2];
    let point = |i: usize| -> [f64; 3] {
        let (x, y, z) = (i % dims[0], i / dims[0] % dims[1], i / (dims[0] * dims[1]));
        [origin[0] + x as f64 * cell, origin[1] + y as f64 * cell, origin[2] + z as f64 * cell]
    };
    let visible: Vec<&crate::sdf_model::LayerField> = fields.iter().filter(|f| !f.hidden).collect();
    let dist = |p: [f64; 3]| visible.iter().filter_map(|f| f.distance(p)).fold(f64::MAX, f64::min);
    let d: Vec<f32> = (0..total).into_par_iter().map(|i| dist(point(i)) as f32).collect();
    // Pieces: flood fill of the cells within half a cell of the surface or inside.
    let occupied: Vec<bool> = d.iter().map(|&v| (v as f64) < cell * 0.5).collect();
    let mut label = vec![0u32; total];
    let mut sizes: Vec<(usize, [usize; 3])> = Vec::new();
    for start in 0..total {
        if !occupied[start] || label[start] != 0 {
            continue;
        }
        let id = sizes.len() as u32 + 1;
        let (mut stack, mut count, mut sum) = (vec![start], 0usize, [0usize; 3]);
        label[start] = id;
        while let Some(i) = stack.pop() {
            count += 1;
            let (x, y, z) = (i % dims[0], i / dims[0] % dims[1], i / (dims[0] * dims[1]));
            sum = [sum[0] + x, sum[1] + y, sum[2] + z];
            for (dx, dy, dz) in [(1i64, 0i64, 0i64), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                let (nx, ny, nz) = (x as i64 + dx, y as i64 + dy, z as i64 + dz);
                if nx < 0 || ny < 0 || nz < 0 || nx >= dims[0] as i64 || ny >= dims[1] as i64 || nz >= dims[2] as i64 {
                    continue;
                }
                let j = nx as usize + ny as usize * dims[0] + nz as usize * dims[0] * dims[1];
                if occupied[j] && label[j] == 0 {
                    label[j] = id;
                    stack.push(j);
                }
            }
        }
        sizes.push((count, [sum[0] / count, sum[1] / count, sum[2] / count]));
    }
    if sizes.len() > 1 {
        let main = sizes.iter().map(|s| s.0).max().unwrap_or(0);
        let mut loose: Vec<String> = Vec::new();
        for (count, c) in &sizes {
            if *count != main {
                let at = [0, 1, 2].map(|a| origin[a] + c[a] as f64 * cell);
                loose.push(format!("{} cells at ({:.2}, {:.2}, {:.2})", count, at[0], at[1], at[2]));
            }
        }
        warnings.push(format!("{} separate pieces: the main body and {} that do not touch it: {}", sizes.len(), loose.len(), loose.join("; ")));
    } else {
        info.push("one connected piece".into());
    }
    // Shapes whose own surface never shows in the result.
    for (li, (field, layer)) in fields.iter().zip(&file.layers).enumerate() {
        let _ = li;
        if field.hidden {
            continue;
        }
        let modes = field.node_modes();
        for path in field.leaf_paths() {
            let Some((_, mode)) = modes.iter().find(|(p, _)| *p == path) else { continue };
            if *mode != crate::sdf_model::Mode::Add {
                continue;
            }
            let (mut surface, mut shown) = (0usize, 0usize);
            let scale = field.layer_scale();
            let counts: Vec<(usize, usize)> = (0..total)
                .into_par_iter()
                .filter_map(|i| {
                    let p = point(i);
                    let own = field.node_distance(&path, field.to_assembly(p))? * scale;
                    if own.abs() < cell * 0.5 {
                        Some((1, usize::from((d[i] as f64).abs() < cell * 0.75)))
                    } else {
                        None
                    }
                })
                .collect();
            for (s, v) in counts {
                surface += s;
                shown += v;
            }
            if surface >= 4 && shown == 0 {
                let name = node_at(file, layer.assembly, &path).map_or("?".to_string(), |n| n.name.clone());
                warnings.push(format!("shape \"{name}\" never reaches the surface: it is buried inside other shapes or cut away"));
            }
        }
    }
    (info, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_builds_and_round_trips() {
        let spec = json!({ "shapes": [
            { "name": "body", "brush": "sphere", "at": [0, 1, 0], "size": [2, 1, 1], "color": "#cc1020" },
            { "preset": "wheel", "at": [1, 0.5, 0.4] },
            { "preset": "torus", "at": [0, 3, 0], "major": 1.0, "minor": 0.2 },
            { "brush": "cylinder", "from": [0, 1, 0], "to": [1, 2, 0], "radius": 0.05, "round": 1, "mirror": "z" },
            { "name": "arm", "points": [[0, 0, 0, 0.1], [1, 1, 0, 0.05]] },
            { "name": "g", "at": [0, 0, 1], "rotate": [0, 45, 0], "children": [ { "brush": "cube", "size": 0.5, "mode": "sub", "blend": 0.1 } ] },
            { "name": "dome", "brush": "lathe", "at": [2, 1, 0], "profile": [[0.5, -0.5], [0.6, 0], [0.2, 0.4], [0, 0.6]], "mirror": "x" },
            { "name": "plain lathe", "brush": "lathe", "at": [-2, 1, 0] }
        ]});
        let f = build(&spec).unwrap();
        let dome = &f.assemblies[0].shapes[6];
        assert_eq!(dome.params["profile"], json!([[0.5, -0.5], [0.6, 0], [0.2, 0.4], [0, 0.6]]));
        // Only a lathe stores a profile.
        assert!(f.assemblies[0].shapes[0].params.get("profile").is_none());
        let again = build(&describe(&f)).unwrap();
        assert!(same(&describe(&f), &describe(&again)), "{}
{}", describe(&f), describe(&again));
        let text = f.to_json();
        assert!(SdfFile::from_json(&text).is_ok());
        let (_, warnings) = analyse(&f);
        assert!(warnings.iter().all(|w| !w.contains("nothing")), "{warnings:?}");
    }

    #[test]
    fn mistakes_are_named() {
        let err = |v: Value| build(&v).unwrap_err();
        assert!(err(json!({ "shapes": [{ "brush": "blob" }] })).contains("unknown brush"));
        assert!(err(json!({ "shapes": [{ "brush": "cube", "rond": 1 }] })).contains("unknown setting \"rond\""));
        assert!(err(json!({ "shapes": [{ "brush": "cube", "mode": "plus" }] })).contains("mode must be one of"));
        assert!(err(json!({ "shapes": [{ "brush": "cube", "rotate": [0, 0, 1], "axis": "x" }] })).contains("only one of"));
        assert!(err(json!({ "shapes": [{ "brush": "cube", "from": [0, 0, 0], "to": [1, 0, 0] }] })).contains("radius"));
        assert!(err(json!({ "shapes": [{ "preset": "gizmo" }] })).contains("unknown preset"));
        assert!(err(json!({ "shapez": [] })).contains("unknown key"));
        assert!(err(json!({ "shapes": [{ "brush": "lathe", "profile": [[1, 0]] }] })).contains("2 to 22 points"));
        assert!(err(json!({ "shapes": [{ "brush": "lathe", "profile": [[1, 0], [1, 0]] }] })).contains("heights must increase"));
        assert!(err(json!({ "shapes": [{ "brush": "lathe", "profile": [[-1, 0], [1, 1]] }] })).contains("negative radius"));
        assert!(err(json!({ "shapes": [{ "brush": "lathe", "repeat": { "radial": 4 } }] })).contains("cannot repeat"));
        assert!(err(json!({ "shapes": [{ "brush": "cube", "profile": [[1, 0], [1, 1]] }] })).contains("lathe"));
    }

    #[test]
    fn from_to_points_the_cylinder_between_the_points() {
        let f = build(&json!({ "shapes": [{ "brush": "cylinder", "from": [0, 0, 0], "to": [2, 0, 0], "radius": 0.1 }] })).unwrap();
        let n = &f.assemblies[0].shapes[0];
        assert_eq!(n.position, [1.0, 0.0, 0.0]);
        let m = crate::sdf_model::euler_matrix(n.rotation);
        // The local Y axis (second column) lies along +X.
        assert!((m[0][1] - 1.0).abs() < 1e-9 && m[1][1].abs() < 1e-9 && m[2][1].abs() < 1e-9, "{m:?}");
        assert!((n.scale[1] - 2.0).abs() < 1e-9);
    }

    #[test]
    fn a_buried_shape_and_a_floating_one_are_reported() {
        let f = build(&json!({ "shapes": [
            { "brush": "sphere", "size": 2.0 },
            { "name": "hidden ball", "brush": "sphere", "size": 0.5 },
            { "name": "far ball", "brush": "sphere", "at": [4, 0, 0], "size": 1.0 }
        ]})).unwrap();
        let (_, warnings) = analyse(&f);
        assert!(warnings.iter().any(|w| w.contains("hidden ball") && w.contains("buried")), "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("separate pieces")), "{warnings:?}");
    }

    #[test]
    fn measure_gives_volume_area_and_counts_an_overlap_once() {
        use std::f64::consts::PI;
        let hard = |mut s: Value| {
            s["round"] = json!(0);
            s["blend"] = json!(0);
            s
        };
        let f = build(&json!({"layers": [
            {"name": "Box", "shapes": [hard(json!({"brush": "cube", "at": [1, 0, 0], "size": [2, 1, 1]}))]},
            {"name": "Ball", "shapes": [hard(json!({"brush": "sphere", "at": [1.5, 0, 0], "size": 0.6}))]},
            {"name": "Speck", "shapes": [hard(json!({"brush": "sphere", "at": [9, 0, 0], "size": 0.02}))]}]}))
        .unwrap();
        let m = measure(&f);
        let near = |v: &Value, want: f64, share: f64| assert!((v.as_f64().unwrap() - want).abs() < share * want, "{v} is not {want}: {m}");
        let ball = PI * 0.6f64.powi(3) / 6.0;
        near(&m["layers"][0]["volume"], 2.0, 0.02);
        near(&m["layers"][0]["net_volume"], 2.0 - ball, 0.02);
        near(&m["layers"][0]["area"], 10.0, 0.04);
        near(&m["layers"][1]["volume"], ball, 0.02);
        near(&m["layers"][1]["net_volume"], ball, 0.02);
        near(&m["layers"][1]["area"], PI * 0.36, 0.04);
        near(&m["layers"][2]["volume"], PI * 0.02f64.powi(3) / 6.0, 0.03);
        near(&m["layers"][0]["center"][0], (2.0 - ball * 1.5) / (2.0 - ball), 0.01);
        near(&m["bounds"][1][0], 9.01, 0.001);
        assert!(m["bounds"][0][0].as_f64().unwrap().abs() < 0.03, "{m}");
    }

    #[test]
    fn measure_scores_how_a_shape_rolls() {
        let roll = |shapes: Value| measure(&build(&json!({ "shapes": shapes })).unwrap())["roll"].clone();
        let is = |v: &Value, want: f64, by: f64| assert!((v.as_f64().unwrap() - want).abs() < by, "{v} is not {want}");
        // A wheel off the origin, with an axle stub that is off to one side of its middle.
        let wheel = roll(json!([{"brush": "cylinder", "axis": "z", "at": [3, 1, 0], "size": [2, 0.3, 2], "round": 0}, {"brush": "cylinder", "axis": "z", "at": [3, 1, 0.3], "size": [0.2, 0.5, 0.2], "round": 0}]));
        assert_eq!(wheel["axis"], "z");
        is(&wheel["smoothness"], 1.0, 0.02);
        is(&wheel["radius"], 1.0, 0.03);
        is(&wheel["center"][0], 3.0, 0.02);
        is(&wheel["center"][1], 1.0, 0.02);
        is(&wheel["center"][2], 0.2, 0.03);
        // A merry-go-round lies flat and rolls about its upright axis; a box bumps along on its corners.
        assert_eq!(roll(json!([{"brush": "cylinder", "size": [2, 0.5, 2], "round": 0}]))["axis"], "y");
        let square = roll(json!([{"brush": "cube", "size": [1, 0.2, 1], "round": 0}]));
        assert_eq!(square["axis"], "y");
        is(&square["smoothness"], 0.707, 0.02);
        let octagon = roll(json!([{"brush": "polygon", "points": 8, "size": [2, 0.4, 2], "round": 0, "bevel": 0}]));
        is(&octagon["smoothness"], 0.924, 0.02);
    }

    #[test]
    fn measure_finds_the_mirror_planes() {
        let modes = |shapes: Value| measure(&build(&json!({ "shapes": shapes })).unwrap())["symmetry"].clone();
        let body = json!({"brush": "cube", "size": [2, 1, 1.5], "round": 0});
        assert_eq!(modes(json!([body])), "XYZ");
        assert_eq!(modes(json!([body, {"brush": "cube", "at": [0, 0.7, 0], "size": [0.5, 0.6, 0.5]}])), "XZ");
        // One rivet, 2% of the box, spoils a plane; its twin mends it.
        let rivet = |x: f64| json!({"brush": "sphere", "at": [x, 0.3, 0.75], "size": 0.04, "blend": 0});
        assert_eq!(modes(json!([body, rivet(0.6)])), "None");
        assert_eq!(modes(json!([body, rivet(0.6), rivet(-0.6)])), "X");
        assert_eq!(modes(json!([{"brush": "sphere", "at": [3, 0, 0], "size": 1}])), "YZ");
    }

    #[test]
    fn layers_become_layers_of_one_file() {
        let spec = json!({"layers": [
            {"name": "Rock", "shapes": [{"brush": "sphere", "at": [0, 0, 0], "size": 2}]},
            {"name": "Tower", "roughness": 0.6, "shapes": [{"brush": "cube", "at": [0, 1, 0], "size": 1}, {"brush": "sphere", "at": [0, 2, 0], "size": 1}]}]});
        let f = build(&spec).unwrap();
        assert_eq!(f.layers.iter().map(|l| (l.name.as_str(), l.assembly)).collect::<Vec<_>>(), [("Rock", 0), ("Tower", 1)]);
        assert_eq!(f.assemblies[1].shapes.len(), 2);
        assert_eq!(f.layers[1].extra["roughness"], json!(0.6));
        assert!(build(&json!({"layers": [], "shapes": []})).is_err());
    }
    /// A group's mirror is its positive side folded about the parent's planes, also for a group turned and
    /// moved off the plane.
    #[test]
    fn a_mirrored_group_is_united_with_its_reflection() {
        let field = |spec: &Value| crate::sdf_model::LayerField::for_assembly(&build(spec).unwrap(), 0).unwrap();
        let tower = |mirror: &str| json!({ "name": "tower", "at": [2, 0, 1], "rotate": [0, 30, 0], "mirror": mirror, "blend": 0,
            "children": [{ "brush": "cube", "at": [0.3, 0.5, 0.1], "size": [0.6, 1.0, 0.4], "round": 0, "blend": 0 }] });
        let f = build(&json!({ "shapes": [tower("xz")] })).unwrap();
        let group = &f.assemblies[0].shapes[0];
        assert_eq!(f.assemblies[0].shapes.len(), 1);
        assert_eq!((group.flag("mirror_x"), group.flag("mirror_y"), group.flag("mirror_z")), (Some(true), Some(false), Some(true)));
        // The same four towers written out: each reflection is the tower with its position and turn reflected.
        let plain = |x: f64, z: f64, turn: f64| json!({ "at": [x, 0, z], "rotate": [0, turn, 0], "blend": 0,
            "children": [{ "brush": "cube", "at": [0.3, 0.5, 0.1], "size": [0.6, 1.0, 0.4], "round": 0, "blend": 0 }] });
        let mirrored = field(&json!({ "shapes": [tower("xz")] }));
        let single = field(&json!({ "shapes": [plain(2.0, 1.0, 30.0)] }));
        // On the unmirrored side the field is the single tower's or nearer.
        for i in 0..9 {
            for j in 0..9 {
                for k in 0..9 {
                    let p = [-3.0 + 0.75 * i as f64, -0.5 + 0.2 * j as f64, -3.0 + 0.75 * k as f64];
                    let (m, s) = (mirrored.assembly_distance(p).unwrap(), single.assembly_distance(p).unwrap());
                    assert!(m <= s + 1e-9, "{p:?}: mirrored {m} is farther than the single tower {s}");
                    let reflected = [-p[0], p[1], p[2]];
                    let m2 = mirrored.assembly_distance(reflected).unwrap();
                    assert!((m - m2).abs() < 1e-9, "not symmetric about x at {p:?}");
                }
            }
        }
    }

    #[test]
    fn a_mirrored_group_is_cut_at_the_plane() {
        // A base that crosses the plane with a carve on the positive side: the image must not refill the carve.
        let sill = json!({ "name": "sill", "mirror": "x", "blend": 0, "children": [
            { "brush": "cube", "size": [2.0, 0.4, 1.0], "round": 0, "blend": 0 },
            { "brush": "cube", "at": [0.5, 0.1, 0], "size": [0.6, 0.3, 0.4], "mode": "sub", "round": 0, "blend": 0 }] });
        let f = crate::sdf_model::LayerField::for_assembly(&build(&json!({ "shapes": [sill] })).unwrap(), 0).unwrap();
        for p in [[0.5, 0.1, 0.0], [-0.5, 0.1, 0.0]] {
            assert!(f.assembly_distance(p).unwrap() > 0.0, "{p:?} should be in the carve");
        }
        for p in [[0.5, -0.1, 0.0], [-0.5, -0.1, 0.0], [0.05, 0.1, 0.0], [-0.05, 0.1, 0.0]] {
            assert!(f.assembly_distance(p).unwrap() < 0.0, "{p:?} should be solid");
        }
    }

    #[test]
    fn repeat_on_a_from_to_cylinder_makes_copies_about_the_parent_axis() {
        let f = build(&json!({ "shapes": [{ "brush": "cylinder", "from": [1, 0, 0], "to": [1, 1, 0], "radius": 0.1,
            "repeat": { "radial": 3, "radius": 0, "axis": "y" } }] })).unwrap();
        let shapes = &f.assemblies[0].shapes;
        assert_eq!(shapes.len(), 3);
        for n in shapes {
            assert!((n.position[0].hypot(n.position[2]) - 1.0).abs() < 1e-9);
        }
        assert!((shapes[1].position[0] + 0.5).abs() < 1e-9);
        let bad = json!({ "shapes": [{ "brush": "cylinder", "from": [1, 0, 0], "to": [1, 1, 0], "radius": 0.1, "repeat": { "radial": 3, "radius": 2 } }] });
        assert!(build(&bad).unwrap_err().contains("repeat.radius"));
    }

    /// A group's repeat gives the same field as the same repeat on a shape (checked with a lopsided box, so a copy turned
    /// the wrong way shows), and the group keeps its own frame.
    #[test]
    fn repeat_on_a_group_matches_repeat_on_a_shape() {
        let field = |spec: &Value| crate::sdf_model::LayerField::for_assembly(&build(spec).unwrap(), 0).unwrap();
        let box_ = json!({ "brush": "cube", "at": [0, 0, 0], "size": [0.5, 0.2, 0.1], "round": 0, "blend": 0 });
        let repeats = [
            json!({ "radial": 5, "radius": 1.0, "axis": "x" }),
            json!({ "radial": 5, "radius": 1.0, "axis": "y" }),
            json!({ "radial": 5, "radius": 1.0, "axis": "z" }),
            json!({ "linear": [3, 2, 1], "steps": [1.0, 0.8, 1.0] }),
        ];
        for repeat in repeats {
            let mut shape = box_.clone();
            shape["repeat"] = repeat.clone();
            let group = json!({ "children": [box_.clone()], "repeat": repeat, "blend": 0 });
            let (a, b) = (field(&json!({ "shapes": [shape] })), field(&json!({ "shapes": [group] })));
            for i in 0..9 {
                for j in 0..9 {
                    for k in 0..9 {
                        let p = [-1.4 + 0.35 * i as f64, -1.4 + 0.35 * j as f64, -1.4 + 0.35 * k as f64];
                        let (da, db) = (a.assembly_distance(p).unwrap(), b.assembly_distance(p).unwrap());
                        // A linear shape repeat flips odd cells; the box is symmetric, so only turned copies can differ.
                        assert!((da - db).abs() < 1e-6, "{repeat} at {p:?}: shape {da}, group {db}");
                    }
                }
            }
        }
    }

    #[test]
    fn describe_keeps_every_layer() {
        let spec = json!({"layers": [
            {"name": "Rock", "shapes": [{"brush": "sphere", "at": [0, 0, 0], "size": 2}]},
            {"name": "Dome", "roughness": 0.6, "shapes": [{"brush": "lathe", "at": [0, 2, 0], "profile": [[0.5, -0.5], [0.6, 0], [0, 0.6]]}]}]});
        let f = build(&spec).unwrap();
        let d = describe(&f);
        assert_eq!(d["layers"].as_array().unwrap().len(), 2);
        assert_eq!(d["layers"][1]["roughness"], json!(0.6));
        assert_eq!(d["layers"][1]["shapes"][0]["profile"], json!([[0.5, -0.5], [0.6, 0], [0, 0.6]]));
        assert!(same(&d, &describe(&build(&d).unwrap())));
    }
}
