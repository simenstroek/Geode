//! The details-panel controls of the mesh graph nodes.

use crate::graph::NodeKind;
use eframe::egui;

thread_local! {
    /// The folder of the mesh graph being edited: relative paths of its nodes are relative to it.
    static BASE: std::cell::RefCell<std::path::PathBuf> = std::cell::RefCell::new(std::path::PathBuf::from("."));
}

thread_local! {
    /// While the Mesh graph draws a node's settings: how many centimetres one unit of its field is, so lengths can show in metres.
    static UNIT_CM: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

pub fn set_unit_cm(unit: Option<f32>) {
    UNIT_CM.with(|u| u.set(unit));
}

/// A length in the field's units as metres for display ("45000" is "450 m" for a field in centimetres); empty outside the Mesh graph.
pub fn metres(v: f32) -> String {
    let Some(unit) = UNIT_CM.with(|u| u.get()) else { return String::new() };
    let m = v * unit / 100.0;
    if m.abs() >= 1000.0 { format!("= {:.2} km", m / 1000.0) } else if m.abs() >= 10.0 { format!("= {m:.0} m") } else { format!("= {m:.1} m") }
}

/// Tells the node settings which folder relative paths belong to (the mesh graph's).
pub fn set_base(dir: std::path::PathBuf) {
    BASE.with(|b| *b.borrow_mut() = dir);
}

pub(crate) fn base() -> std::path::PathBuf {
    BASE.with(|b| b.borrow().clone())
}

/// A text field with a Browse button; `filter` is the file dialog's name and extensions, empty for a folder.
pub(crate) fn path_row(ui: &mut egui::Ui, id: &str, path: &mut String, hint: &str, filter: Option<(&str, &[&str])>) {
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(path).hint_text(hint).desired_width(150.0).id_salt(id));
        if ui.button("Browse…").clicked() {
            let start = std::path::Path::new(path.as_str()).parent().map(|p| p.to_path_buf());
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = start.filter(|d| d.is_dir()) {
                dialog = dialog.set_directory(dir);
            } else if filter.is_none() {
                dialog = crate::library::dialog(crate::library::Kind::Bake, dialog);
            }
            let picked = match filter {
                Some((name, extensions)) => dialog.add_filter(name, extensions).pick_file(),
                None => dialog.pick_folder(),
            };
            if let Some(p) = picked {
                *path = p.to_string_lossy().into_owned();
            }
        }
    });
}

/// Controls for the mesh graph node kinds; false when `kind` is not one of them.
pub fn props(ui: &mut egui::Ui, kind: &mut NodeKind) -> bool {
    let image = matches!(kind, NodeKind::OutImage(_));
    match kind {
        NodeKind::LoadMesh(p) if p.landscape || crate::landscape_field::is_heightmap(&p.path) => {
            if p.landscape {
                ui.weak("A terrain from a Landscape project, z up: the project is exported to a heightmap when the graph runs (again after the project is saved). The field is the height above it. Wire it to a Remesh: that makes the terrain in chunks of about the Remesh's triangle count each, cut from one lattice so neighbours meet exactly. Add Load Mesh / Load SDF nodes with a union to put objects on it, and a noise graph to add 3D detail.");
                crate::setting_ui(ui, "path", |ui| path_row(ui, "landscape path", &mut p.path, "a .landscape file", Some(("Landscape project", &["landscape"]))));
            } else {
                ui.weak("A terrain: a heightmap PNG from the Landscape tab (its .json sidecar must sit next to it) as the ground, z up. The field is the height above it. Wire it to a Remesh: that makes the terrain in chunks of about the Remesh's triangle count each, cut from one lattice so neighbours meet exactly. Add Load Mesh / Load SDF nodes with a union to put objects on it, and a noise graph to add 3D detail.");
                crate::setting_ui(ui, "path", |ui| path_row(ui, "terrain path", &mut p.path, "heightmap .png", Some(("Heightmap", &["png"]))));
            }
            let d = crate::meshgraph::LoadMeshParams::default();
            crate::setting(ui, "chunks", &mut p.chunks, d.chunks, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(1..=32).prefix("chunks ").suffix(" per side")).on_hover_text("The terrain is cut into this many chunks along each side; a run writes one file per chunk and map, named ending _row_column."));
            let layers = crate::landscape_field::sidecar_layers(&crate::meshgraph::resolve_in(&base(), &p.path));
            if crate::multiedit::is_mixed("path") {
                ui.weak("The selected nodes load different terrains: select one to choose its paint layers.");
            } else if layers.is_empty() {
                ui.weak(if p.landscape { "No paint layers yet: they show here after the first run, when the project has Layer nodes." } else { "No paint layers beside this heightmap (the Landscape tab writes them when its graph has Layer nodes)." });
            } else {
                ui.label("paint layers to load:");
                crate::setting_ui(ui, "maps", |ui| ui.horizontal_wrapped(|ui| {
                    for (name, _) in &layers {
                        let mut on = p.maps.contains(name);
                        if ui.checkbox(&mut on, name).on_hover_text("Loaded beside the heights: Scatter's density map and Terrain layer nodes can read it. Each costs as much video memory as the heights.").changed() {
                            if on { p.maps.push(name.clone()) } else { p.maps.retain(|m| m != name) }
                        }
                    }
                }));
            }
            crate::setting(ui, "unit_cm", &mut p.unit_cm, d.unit_cm, |ui, v| _ = ui.add(crate::numexpr::drag_at_least(v, 0.0001).update_while_editing(false).range(0.0001f32..=1.0e6f32).speed(0.5).prefix("1 unit = ").suffix(" cm")).on_hover_text("The unit of the field: 100 for metres, 1 for centimetres (Unreal). Other meshes in the graph must use the same unit."));
            true
        }
        NodeKind::LoadMesh(p) => {
            if p.sdf || p.path.to_lowercase().ends_with(".sdf") {
                ui.weak("An SDF Modeler composition (made in the SDF Composer tab) as a field: its signed distance, negative inside. It is sampled on a grid and turned into a mesh first, Z up like SDF Modeler's exports, so the file's own detail is limited by the samples below.");
                crate::setting_ui(ui, "path", |ui| path_row(ui, "sdf path", &mut p.path, "a .sdf file", Some(("SDF Modeler file", &["sdf"]))));
            } else {
                ui.weak("A mesh file as a field: its signed distance, negative inside, in the units of the file.");
                ui.weak("A path of {batch} reads the mesh file of a headless batch run (--mesh-graph with --batch-dir).");
                crate::setting_ui(ui, "path", |ui| path_row(ui, "mesh path", &mut p.path, "mesh file or {batch}", Some(("Mesh", &["obj", "ply", "stl", "gltf", "glb", "fbx", "sdf", "png"]))));
            }
            let d = crate::meshgraph::LoadMeshParams::default();
            crate::setting(ui, "resolution", &mut p.resolution, d.resolution, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(32..=512).suffix(" samples")).on_hover_text("Resolution of the distance grid the mesh is baked into."));
            crate::setting(ui, "padding", &mut p.padding, d.padding, |ui, v| _ = ui.add(crate::numexpr::drag_at_least(v, 0.1).update_while_editing(false).range(0.1f32..=4.0f32).speed(0.01).prefix("padding ")).on_hover_text("Room around the mesh in the grid, in units of the mesh's radius: displacement cannot reach past it."));
            crate::setting(ui, "unit_cm", &mut p.unit_cm, d.unit_cm, |ui, v| _ = ui.add(crate::numexpr::drag_at_least(v, 0.0001).update_while_editing(false).range(0.0001f32..=1.0e6f32).speed(0.5).prefix("1 unit = ").suffix(" cm")).on_hover_text("The size of one unit of this file: 100 for a file in metres, 1 for centimetres (Unreal and many FBX files). Noise Graph nodes work in metres, so their frequency and amplitude are scaled to the file's units."));
            crate::setting(ui, "combine/mode", &mut p.combine.mode, d.combine.mode, |ui, v| {
                egui::ComboBox::from_id_salt("combine mode").selected_text(v.label()).show_ui(ui, |ui| {
                    for m in crate::meshsdf::CombineMode::ALL {
                        ui.selectable_value(v, m, m.label());
                    }
                });
            });
            if p.combine.mode.is_smooth() {
                crate::setting(ui, "combine/smooth", &mut p.combine.smooth, d.combine.smooth, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=0.5).text("blend width")));
            }
            true
        }
        NodeKind::NoiseGraph(p) => {
            ui.weak("A noise graph used as a node. The file is the source of truth; an embedded copy is kept for when it is missing. Value is its density, Colour what is wired into its Colour Output (as it is: amplitude and use do not change it), for a Bake's colour map or an image pin.");
            crate::setting_ui(ui, "file", |ui| path_row(ui, "noise graph path", &mut p.file, "noise graph file", Some(("Noise graph", &["noisegraph"]))));
            let d = crate::meshgraph::NoiseGraphParams::default();
            crate::setting(ui, "frequency", &mut p.frequency, d.frequency, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).speed(0.01).prefix("frequency × ")).on_hover_text("The noise graph sees the position times this: tiles per unit of the mesh file."));
            crate::setting(ui, "amplitude", &mut p.amplitude, d.amplitude, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).speed(0.001).prefix("amplitude × ")).on_hover_text("The graph's density output times this: its size in units of the mesh file. Positive pushes the surface outward where the noise graph's density is positive, as in the noise graph tab."));
            crate::setting(ui, "use", &mut p.use_, d.use_, |ui, v| {
                use crate::meshgraph::NoiseUse;
                egui::ComboBox::from_label("use").selected_text(format!("{v:?}")).show_ui(ui, |ui| {
                    ui.selectable_value(v, NoiseUse::Displacement, "Displacement").on_hover_text("Added to a distance: minus amplitude × density, scaled to the file's units, so the surface moves out where the density is positive.");
                    ui.selectable_value(v, NoiseUse::Value, "Value").on_hover_text("A plain value for masks, mix factors and colours: amplitude × density (a 0 to 1 noise graph stays 0 to 1 at amplitude 1).");
                });
            });
            crate::setting_ui(ui, "detached", |ui| {
                if p.detached {
                    ui.colored_label(crate::tone::WARNING, "Detached: this graph lives in the mesh graph only.");
                    if ui.button("Re-attach to the file").clicked() {
                        p.detached = false;
                    }
                } else if !p.embedded.is_empty() && ui.button("Detach (keep only the embedded copy)").on_hover_text("Edits to the file no longer change this mesh graph.").clicked() {
                    p.detached = true;
                }
            });
            let full = crate::meshgraph::resolve_in(&base(), &p.file);
            match crate::meshgraph::noise_graph_source(p, &base()) {
                _ if crate::multiedit::active() => _ = ui.weak("The embedded copies are each node's own: select one node to refresh its copy."),
                Ok(_) if !p.detached && !p.file.is_empty() && std::fs::metadata(&full).is_ok() => {
                    if ui.button("Refresh embedded copy").on_hover_text("Saving the mesh graph does this too.").clicked()
                        && let Ok(text) = std::fs::read_to_string(&full) {
                            p.embedded = text;
                        }
                    ui.weak(if p.embedded.is_empty() { "No embedded copy yet." } else { "An embedded copy is stored in the mesh graph." });
                }
                Ok(_) => _ = ui.colored_label(crate::tone::WARNING, "The file is missing: using the embedded copy."),
                Err(e) => _ = ui.colored_label(crate::tone::FAILURE, e),
            }
            true
        }
        NodeKind::Remesh { triangles, adaptivity, mesher, auto_detail, symmetry } => {
            ui.weak("The surface of the field as a triangle mesh. Adaptive (the default) makes even triangles, small where the surface bends and large where it is flat.");
            crate::setting(ui, "mesher", mesher, crate::graph::Mesher::Adaptive, |ui, v| {
                egui::ComboBox::from_id_salt("remesh mesher").selected_text(v.label()).show_ui(ui, |ui| {
                    for m in crate::graph::Mesher::ALL {
                        ui.selectable_value(v, m, m.label());
                    }
                }).response.on_hover_text("Adaptive: curvature-following, well-shaped triangles. Surface nets: a regular grid (what the Composer exports), fast. Marching tetrahedra: a regular grid that is always closed. Dual contouring: a regular grid that keeps corners and creases sharp (hard-surface shapes). The grid ones need the surface to be thicker than a cell.");
            });
            crate::setting(ui, "triangles", triangles, 5000, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(200..=2_000_000).speed(100.0).suffix(if *auto_detail { " triangles (sphere)" } else { " triangles" })));
            crate::setting(ui, "auto_detail", auto_detail, false, |ui, v| _ = ui.checkbox(v, "scale by shape complexity").on_hover_text("Measures how much the shape bends on a coarse version of it (fine surface noise left out) and scales the triangle count: a sphere gets the count above, a plainer shape fewer, a lumpy or complex one up to four times more. Each mesh of a batch gets its own count."));
            ui.add_enabled_ui(*mesher == crate::graph::Mesher::Adaptive, |ui| {
                crate::setting(ui, "adaptivity", adaptivity, 1.0, |ui, v| _ = ui.add(crate::numexpr::slider(v, 0.0..=1.0).text("adaptivity")).on_hover_text("0 gives triangles of one size everywhere; 1 lets them be a quarter of that size on tight curves and five times larger on flat ground."));
            });
            crate::symmetry::ui(ui, symmetry, Ok(()));
            true
        }
        NodeKind::QuadMesh(p) => {
            crate::sdf_quads::props(ui, p);
            true
        }
        NodeKind::AutoUv(uv) => {
            let d = crate::uvgen::UvParams::default();
            ui.weak("An overlap-free atlas of islands in the 0 to 1 square.");
            use crate::uvgen::UvMethod;
            let mut method = uv.method();
            // No settings key: the method is stored as the `planar` and `patches` flags.
            ui.horizontal(|ui| {
                let v = &mut method;
                crate::props::reset_button(ui, v, d.method(), false);
                egui::ComboBox::from_label("unwrap")
                    .selected_text(match v {
                        UvMethod::Automatic => "Automatic",
                        UvMethod::Patches => "Patches",
                        UvMethod::Planar => "Planar (terrain)",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(v, UvMethod::Automatic, "Automatic").on_hover_text("xatlas cuts the islands where the surface bends, on any mesh.");
                        ui.selectable_value(v, UvMethod::Patches, "Patches").on_hover_text("The patches of a Quad Mesh with Shape patches are the islands (Subdivide and Displace keep them), neighbours joined where they flatten together. Remesh and the other meshers mark no patches.");
                        ui.selectable_value(v, UvMethod::Planar, "Planar (terrain)").on_hover_text("Projects a terrain chunk straight down onto its 0 to 1 square: instant at any size, and chunk i is UDIM tile 1001 + i. Only for a terrain (Load Mesh with a heightmap before the Remesh).");
                    });
            });
            uv.set_method(method);
            crate::setting(ui, "resolution", &mut uv.resolution, d.resolution, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(256..=8192).speed(32.0).suffix(" px atlas")));
            if method != UvMethod::Planar {
                crate::setting(ui, "padding", &mut uv.padding, d.padding, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(0..=64).prefix("padding ").suffix(" px")));
            }
            match method {
                UvMethod::Automatic => {
                    crate::setting(ui, "smoothing", &mut uv.smoothing, d.smoothing, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(0..=60).prefix("chart smoothing ")).on_hover_text("Rounds of smoothing of the surface the islands are cut from, and flattened from. A few rounds merge small bumps into larger islands on a noisy surface, but round the creases of a clean one: 0 for a quad mesh or anything with sharp edges."));
                    crate::setting(ui, "absorb_tiny", &mut uv.absorb_tiny, d.absorb_tiny, |ui, v| _ = ui.checkbox(v, "fold tiny islands into neighbours"));
                    crate::setting(ui, "relax", &mut uv.relax, d.relax, |ui, v| _ = ui.checkbox(v, "relax islands").on_hover_text("Flattens each island again on the surface as it is, so the chart smoothing above only decides where the islands are cut and does not bend them; an island keeps the first layout where that is less stretched. The atlas is packed again with the shape of each island. Off: xatlas's own layout and packing."));
    if !uv.relax {
    crate::setting(ui, "brute_force", &mut uv.brute_force, d.brute_force, |ui, v| _ = ui.checkbox(v, "best packing (slower; up to 50k triangles)"));
    }
                }
                UvMethod::Patches => {
                    crate::setting(ui, "join_patches", &mut uv.join_patches, d.join_patches, |ui, v| _ = ui.checkbox(v, "join neighbouring patches").on_hover_text("Two neighbouring patches become one island when they flatten together with no triangle turned over, no overlap and no more stretch than the limit below. Fewer seams, bigger islands. Tried pair by pair; slower on meshes with hundreds of patches."));
                    ui.add_enabled_ui(uv.join_patches, |ui| {
                        crate::setting(ui, "max_stretch", &mut uv.max_stretch, d.max_stretch, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(1.0..=4.0).speed(0.01).prefix("stretch up to ")).on_hover_text("The most a joined island may be stretched: 95% of its area stays within this, and so does the average. 1 is none (a surface that unrolls flat, like a cylinder wall or two faces of a box). 1.3: a visible but mild stretch (the Stretch view in the mesh view's options shows it); raise it for fewer, larger islands."));
                        crate::setting(ui, "min_border", &mut uv.min_border, d.min_border, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(0.0..=50.0).speed(0.5).prefix("shared border at least ").suffix(" %")).on_hover_text("Two patches join only along a border that is at least this share of the boundary of each, so islands do not grow long strips on thin bridges (which pack badly). 0 joins wherever it flattens; higher keeps more, smaller islands."));
                    });
                }
                UvMethod::Planar => {}
            }
            crate::symmetry::ui(ui, &mut Default::default(), Err("It unwraps a finished mesh into one atlas. Mirrored islands would lie on top of each other in the 0 to 1 square, which baked textures cannot use, so the whole mesh is unwrapped. Mirror the mesh upstream (Remesh or Quad Mesh symmetry) and unwrap after."));
            true
        }
        NodeKind::Bake(b) => {
            let d = crate::bake::Settings::default();
            ui.weak("Maps sampled from the field onto the mesh's UVs. Input 1 is the mesh (Auto UVs, or a Load Mesh with its own UVs), input 2 the field. One image output per map.");
            crate::setting_ui(ui, "size", |ui| egui::ComboBox::from_id_salt("bake size").selected_text(format!("{0} × {0}", b.size)).show_ui(ui, |ui| {
                for n in [512u32, 1024, 2048, 4096] {
                    ui.selectable_value(&mut b.size, n, format!("{n} × {n}"));
                }
            }));
            crate::setting(ui, "padding", &mut b.padding, d.padding, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(0..=64).prefix("padding ").suffix(" px")));
            crate::setting(ui, "samples", &mut b.samples, d.samples, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(1..=4).prefix("samples ").suffix(" per side")).on_hover_text("Anti-aliasing: the map is baked at this many times the size and averaged down (not above 4096 px in all)."));
            crate::setting_ui(ui, "channels", |ui| {
                for c in crate::bake::Channel::ALL {
                    let mut on = b.channels.contains(&c);
                    if ui.checkbox(&mut on, c.name()).changed() {
                        if on {
                            b.channels.push(c);
                            b.channels.sort_by_key(|c| crate::bake::Channel::ALL.iter().position(|x| x == c));
                        } else {
                            b.channels.retain(|x| *x != c);
                        }
                    }
                }
            });
            crate::setting_ui(ui, "green_up", |ui| ui.checkbox(&mut b.green_up, "normal map green up (Blender, Unity, glTF)"));
            crate::setting_ui(ui, "projection", |ui| {
                egui::ComboBox::from_id_salt("bake projection").selected_text(format!("projection: {}", b.projection.label())).show_ui(ui, |ui| {
                    for p in crate::bake::Projection::ALL {
                        ui.selectable_value(&mut b.projection, p, p.label());
                    }
                })
                .response
                .on_hover_text("How each texel finds the field's surface. Nearest point: for a mesh made from the field (Remesh, Quad Mesh). Rays along the normal: for a mesh the field sits on, such as a trim sheet's plane from Load Mesh; where a ray meets nothing the mesh's own normal stays. Auto: rays for a Load Mesh's mesh, else the nearest point.");
            });
            if b.projection != crate::bake::Projection::Nearest {
                crate::setting(ui, "reach", &mut b.reach, d.reach, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(0.0..=1.0e6).speed(0.01).prefix("ray reach ")).on_hover_text("Rays start this far out along the mesh's normal and look as far in (field units). 0: far enough for the field's whole box. Make it smaller to skip shapes that sit far above the surface."));
            }
            ui.separator();
            ui.weak("Custom maps: a field wired into an extra input is baked as a map (values 0 to 1), for example a mask you blend surfaces with. A field wired straight into an image pin (Combine channels, an Image output) is baked the same way without adding it here.");
            crate::setting_ui(ui, "custom", |ui| {
                let mut remove = None;
                for (i, name) in b.custom.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(name).desired_width(120.0));
                        if ui.small_button("×").on_hover_text("Remove this custom map").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    b.custom.remove(i);
                }
                if b.custom.len() < 6 && ui.button("Add custom map").clicked() {
                    b.custom.push(format!("Custom{}", b.custom.len() + 1));
                }
            });
            crate::setting_ui(ui, "color", |ui| {
                ui.horizontal(|ui| {
                    let mut on = !b.color.is_empty();
                    if ui.checkbox(&mut on, "colour map").on_hover_text("An RGB map from a colour (a vector field, 0 to 1) wired into the last input, after the custom ones; it is the last output. Adding a custom map later moves this input: wire the colour last.").changed() {
                        b.color = if on { "Colour".into() } else { String::new() };
                    }
                    if on {
                        ui.add(egui::TextEdit::singleline(&mut b.color).desired_width(120.0));
                    }
                });
            });
            true
        }
        NodeKind::Subdivide(p) => {
            use crate::subdivide::{SubdivideMethod, SubdivideParams};
            let d = SubdivideParams::default();
            ui.weak("More triangles from a mesh. Midpoint cuts every triangle into four and keeps the surface exactly; Smooth (Loop) also rounds it; Edge length splits only the edges longer than the limit, until none is, so big triangles end up as small as the small ones. Useful before a Displace.");
            crate::setting(ui, "method", &mut p.method, d.method, |ui, v| {
                egui::ComboBox::from_id_salt("subdivide method").selected_text(v.label()).show_ui(ui, |ui| {
                    for m in SubdivideMethod::ALL {
                        ui.selectable_value(v, m, m.label());
                    }
                });
            });
            if p.method == SubdivideMethod::EdgeLength {
                crate::setting(ui, "edge_length", &mut p.edge_length, d.edge_length, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(0.0001..=1000.0).speed(0.005).prefix("edges up to ")).on_hover_text("The longest edge left, in the mesh's units (those of the field it came from)."));
            } else {
                crate::setting(ui, "levels", &mut p.levels, d.levels, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(1..=8).prefix("levels ")).on_hover_text("Each level makes four times the triangles."));
            }
            crate::setting(ui, "max_triangles", &mut p.max_triangles, d.max_triangles, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).range(1000..=50_000_000).speed(1000.0).prefix("at most ").suffix(" triangles")).on_hover_text("A run that would make more triangles stops with an error instead."));
            crate::symmetry::ui(ui, &mut Default::default(), Err("Subdivide works on a mesh it is given: a symmetric input gives a symmetric result by itself, and the input cannot be cut in half without knowing where it is symmetric."));
            true
        }
        NodeKind::Displace(p) => {
            let d = crate::displace_mesh::DisplaceParams::default();
            ui.weak("Moves the vertices of the mesh (input 1) by a field (input 2). A number field (noise, Math) moves each vertex along its normal by (value - midlevel) x amount; a vector field moves it by the vector x amount. The mesh needs enough triangles for the detail: put a Subdivide before it.");
            crate::setting(ui, "amount", &mut p.amount, d.amount, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).speed(0.005).prefix("amount ")).on_hover_text("In the mesh's units per unit of the field's value."));
            crate::setting(ui, "midlevel", &mut p.midlevel, d.midlevel, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).speed(0.01).prefix("midlevel ")).on_hover_text("The number that leaves a vertex where it is. A vector field has no midlevel."));
            crate::symmetry::ui(ui, &mut Default::default(), Err("Displace moves the vertices of a finished mesh by a field: there is no half to mesh first, and the field is not known to be symmetric. Put the symmetry on the Remesh or Quad Mesh before it."));
            true
        }
        NodeKind::TransferUv => {
            ui.weak("Carries the UVs of a mesh file (the Mesh output of a Load Mesh whose file has UVs) or of an unwrapped mesh (Auto UVs, for a lower level of detail that shares the layout and the maps) onto another mesh that lies on the same surface, such as the Remesh output. Corners look for the closest point on the island under their triangle, so triangles are not stretched across seams; the new mesh's seams follow the source's.");
            crate::symmetry::ui(ui, &mut Default::default(), Err("It copies UVs between two finished meshes vertex by vertex: nothing is meshed here."));
            true
        }
        NodeKind::ImageSplit => {
            ui.weak("Splits an image into four grey images: red, green, blue and alpha (1 when the image has none).");
            true
        }
        NodeKind::ImageCombine => {
            ui.weak("Makes one image from four grey images. Unconnected channels are 0 (alpha 1). For example: a normal map's red and green, then occlusion in blue and a mask in alpha, with the blue of the normal rebuilt in the shader. A field can go straight into a channel: the Bake node behind the other channels bakes it on its mesh, limited to 0 to 1.");
            true
        }
        NodeKind::ImageLevels { scale, offset, invert } => {
            ui.weak("value × scale + offset, then inverted if ticked, limited to 0 to 1.");
            crate::setting(ui, "scale", scale, 1.0, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).speed(0.01).prefix("scale ")));
            crate::setting(ui, "offset", offset, 0.0, |ui, v| _ = ui.add(crate::numexpr::drag(v).update_while_editing(false).speed(0.01).prefix("offset ")));
            crate::setting(ui, "invert", invert, false, |ui, v| _ = ui.checkbox(v, "invert"));
            true
        }
        NodeKind::OutMesh(o) | NodeKind::OutImage(o) => {
            ui.weak(if image { "Writes the image." } else { "Writes the mesh (with UVs and normals when it has them)." });
            if image {
                crate::setting_ui(ui, "image", |ui| egui::ComboBox::from_id_salt("image format").selected_text(o.image.label()).show_ui(ui, |ui| {
                    for f in crate::bake::ImageFormat::ALL {
                        ui.selectable_value(&mut o.image, f, f.label());
                    }
                }));
            } else {
                // One choice stored in two settings: in the warning tone when either differs.
                crate::setting_ui(ui, "ply", |ui| crate::setting_ui(ui, "glb", |ui| ui.horizontal(|ui| {
                    let (mut ply, mut glb) = (o.ply, o.glb);
                    if ui.selectable_label(!ply && !glb, "OBJ").clicked() {
                        (ply, glb) = (false, false);
                    }
                    if ui.selectable_label(ply && !glb, "PLY (binary)").clicked() {
                        (ply, glb) = (true, false);
                    }
                    if ui.selectable_label(glb, "glTF (.glb)").clicked() {
                        (ply, glb) = (false, true);
                    }
                    (o.ply, o.glb) = (ply, glb);
                })));
                crate::setting_ui(ui, "quads", |ui| ui.add_enabled(!o.ply && !o.glb, egui::Checkbox::new(&mut o.quads, "write quads (OBJ)")).on_hover_text("Pairs triangles that make a flat, well-shaped quad into one quad; the rest stay triangles. Best on a dual contouring mesh without simplifying (the Remesh mesher 'Dual contouring, quads'): its triangles are halves of grid quads."));
                crate::setting_ui(ui, "centre", |ui| ui.checkbox(&mut o.centre, "pivot at centre").on_hover_text("Move the mesh so the middle of its bounding box is the origin: the point the mesh view turns around. Off: the field's own origin, for parts that must line up. Terrains are never moved."));
            }
            crate::setting_ui(ui, "folder", |ui| path_row(ui, "output folder", &mut o.folder, "folder (empty: library Bakes, else next to the graph)", None));
            crate::setting_ui(ui, "name", |ui| ui.horizontal(|ui| {
                ui.label("name");
                ui.add(egui::TextEdit::singleline(&mut o.name).desired_width(140.0));
            }));
            ui.weak(if image { "A map's name is added to the file name: name_normal_base.png, or put where a {map} tag is." } else { "An existing file with the same name is overwritten." });
            ui.weak(format!("Smart tags in the name: {}.", crate::meshgraph::TAG_HELP)).on_hover_text("Tags are replaced when the graph runs. In a batch (Run on files, or Run several times) {index}, {seed} or {timestamp} keep each run's files apart.");
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{kittest::Queryable, Harness};

    fn harness(kind: NodeKind) -> Harness<'static, NodeKind> {
        Harness::builder().with_size(egui::Vec2::new(500.0, 400.0)).with_step_dt(1.0 / 60.0).build_ui_state(|ui, kind: &mut NodeKind| {
            egui_extras::install_image_loaders(ui.ctx());
            props(ui, kind);
        }, kind)
    }

    /// `GEODE_PANEL_SDF=file.sdf cargo test --release quad_mesh_panel -- --ignored --nocapture`: the Quad Mesh panel with a file, for some frames.
    #[test]
    #[ignore = "reads a file named by GEODE_PANEL_SDF"]
    fn quad_mesh_panel_with_a_file_stays_quick() {
        let Ok(file) = std::env::var("GEODE_PANEL_SDF") else { return };
        let mut h = harness(NodeKind::QuadMesh(crate::sdf_quads::QuadMeshParams { file, ..Default::default() }));
        let start = std::time::Instant::now();
        for _ in 0..30 {
            h.step();
        }
        eprintln!("30 frames in {:?}", start.elapsed());
        assert!(start.elapsed().as_secs() < 5);
    }

    /// Typing into a node's number field (double-click, type, Enter) and moving a slider with the keyboard change the node.
    #[test]
    fn remesh_fields_can_be_typed_into_and_the_slider_moved() {
        let mut h = harness(NodeKind::Remesh { triangles: 20_000, adaptivity: 1.0, mesher: Default::default(), auto_detail: false, symmetry: Default::default() });
        h.run();
        h.get_by_label("triangles").click();
        h.run();
        h.get_by_label("triangles").type_text("5000");
        h.key_press(egui::Key::Enter);
        h.run();
        let NodeKind::Remesh { triangles, .. } = h.state() else { panic!() };
        assert_eq!(*triangles, 5000, "typing into the field sets it");
        // Pressing the slider's rail towards its left end lowers it.
        let r = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "adaptivity").rect();
        let at = egui::Pos2::new(r.left() - 90.0, r.center().y);
        h.hover_at(at);
        h.step();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.step();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.step();
        let NodeKind::Remesh { adaptivity, .. } = h.state() else { panic!() };
        assert!(*adaptivity < 0.9, "the slider moved: {adaptivity}");
    }
}
