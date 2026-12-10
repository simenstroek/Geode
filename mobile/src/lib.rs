//! Geode Mobile spike (docs/android-plan.md, phases 1 and 2): a chunk-meshed viewport of a bundled `.sdf`, and an input
//! tab that lists every pointer/touch event, to see whether egui on Android gets pen hover, pressure, the side button
//! and pen-vs-finger.

use eframe::egui;
use eframe::egui_wgpu;

// The desktop's model and file code, shared as is until the core crate split (phase 0).
#[path = "../../src/sdf_file.rs"]
pub mod sdf_file;
#[path = "../../src/sdf_model.rs"]
pub mod sdf_model;
#[path = "../../src/icons.rs"]
pub mod icons;
#[path = "../../src/composer_reference.rs"]
pub mod composer_reference;
// What composer_reference.rs reads meshes with.
mod effects;
mod mesh;
mod meshformats;
mod browser;
pub mod chunks;
pub mod edit;
mod files;
pub mod gpu_sampler;
pub mod panels;
mod phone;
mod power;
mod reference;
mod shading;
pub mod viewport;

#[derive(PartialEq)]
enum Tab {
    View,
    Input,
}

pub struct Spike {
    tab: Tab,
    log: Vec<String>,
    view: Option<viewport::Viewport>,
    error: Option<String>,
    /// The last save's outcome.
    status: Option<String>,
    browser: browser::Browser,
    /// The name being typed for Save as.
    save_as: Option<String>,
    /// The path written down as the one to open next launch.
    remembered: std::path::PathBuf,
    /// When the open file was last compared with the one on disk, and whether the window had the focus.
    disk_checked: f64,
    focused: bool,
    resolution: usize,
    /// Kinds of input seen at least once on the Input tab.
    seen: Vec<String>,
    /// The shape tree drawer is open.
    tree_open: bool,
    /// The upright phone's bottom sheet.
    sheet: phone::Sheet,
    panels: panels::Panels,
    reference: reference::State,
    /// The soft keyboard was asked to show.
    keyboard: bool,
    /// The system bars were asked to hide, and nothing has brought them back since.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    fullscreen: bool,
    /// At most how many frames a second while something moves, and when the last one was drawn.
    power: power::Power,
    drawn: std::time::Instant,
}

/// The interface's scale for a screen of `size` points at the system's own scale. A phone on its side gets the tablet's
/// layout drawn smaller; upright it has a layout of its own (phone.rs) at full size.
// shortcut: buttons end up about 4 mm on a sideways phone; give it a layout if it gets used that way.
fn ui_scale(size: egui::Vec2) -> f32 {
    if size.x.min(size.y) < 600.0 && !phone::is_upright(size) { 0.65 } else { 1.0 }
}

/// How long to wait before drawing, `since` after the last frame. 5 ms short of the cap's period, so a frame that comes
/// a little early is not pushed past the display's next refresh.
fn cap_wait(cap: u32, since: std::time::Duration) -> std::time::Duration {
    std::time::Duration::from_secs_f64(1.0 / f64::from(cap)).saturating_sub(since + std::time::Duration::from_millis(5))
}

/// The app's own folder, the library until another is chosen (browser.rs): on Android on shared storage
/// (`Android/data/no.geode.mobile/files`, reachable over USB without a permission); on desktop `GEODE_MOBILE_FILES`, else
/// `mobile_files` in the working directory.
static FILES_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn files_dir() -> std::path::PathBuf {
    FILES_DIR.get_or_init(|| std::env::var_os("GEODE_MOBILE_FILES").map(Into::into).unwrap_or_else(|| "mobile_files".into())).clone()
}

/// Where a bundled example is saved: `name.sdf`, else `name 2.sdf`, `name 3.sdf` ... the first that is not taken.
fn example_save_path(dir: &std::path::Path, name: &str, taken: impl Fn(&std::path::Path) -> bool) -> std::path::PathBuf {
    let first = dir.join(format!("{name}.sdf"));
    if !taken(&first) {
        return first;
    }
    (2..).map(|n| dir.join(format!("{name} {n}.sdf"))).find(|p| !taken(p)).unwrap()
}

/// The app folder for tests: one for the whole run and never removed, since tests run side by side.
#[cfg(test)]
fn test_files_dir() {
    let _ = FILES_DIR.set(std::env::temp_dir().join(format!("geode_mobile_app_{}", std::process::id())));
    std::fs::create_dir_all(files_dir()).unwrap();
}

/// A GPU without a window, for tests that need the viewport.
#[cfg(test)]
fn test_render_state() -> egui_wgpu::RenderState {
    let config = egui_wgpu::WgpuConfiguration { wgpu_setup: options().wgpu_options.wgpu_setup, ..Default::default() };
    pollster::block_on(async {
        let instance = config.wgpu_setup.new_instance().await;
        egui_wgpu::RenderState::create(&config, &instance, None, Default::default()).await
    }).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_save_never_targets_a_taken_name() {
        let dir = std::path::Path::new("d");
        let none = |_: &std::path::Path| false;
        assert_eq!(example_save_path(dir, "ToyRobot", none), dir.join("ToyRobot.sdf"));
        let one = |p: &std::path::Path| p == dir.join("ToyRobot.sdf");
        assert_eq!(example_save_path(dir, "ToyRobot", one), dir.join("ToyRobot 2.sdf"));
        let two = |p: &std::path::Path| p == dir.join("ToyRobot.sdf") || p == dir.join("ToyRobot 2.sdf");
        assert_eq!(example_save_path(dir, "ToyRobot", two), dir.join("ToyRobot 3.sdf"));
    }

    #[test]
    fn phones_are_scaled_down_and_tablets_are_not() {
        let size = egui::vec2;
        // S25 Ultra sideways and upright, Tab S7 FE both ways.
        assert_eq!(ui_scale(size(832.0, 384.0)), 0.65);
        assert_eq!(ui_scale(size(384.0, 832.0)), 1.0);
        assert!(phone::is_upright(size(384.0, 832.0)) && !phone::is_upright(size(832.0, 384.0)));
        assert_eq!(ui_scale(size(1280.0, 800.0)), 1.0);
        assert!(!phone::is_upright(size(800.0, 1280.0)));
    }

    #[test]
    fn the_cap_waits_out_most_of_a_frame_and_never_after_a_pause() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(cap_wait(30, ms(10)).as_millis(), 18);
        assert_eq!(cap_wait(60, ms(0)).as_millis(), 11);
        for cap in power::CAPS {
            assert_eq!(cap_wait(cap, ms(40)), ms(0));
        }
    }

    /// A finger swiping up or down over the inspector scrolls it, even when it starts on a number field, and leaves the
    /// document alone; the same drag with the mouse (or pen), and a finger's sideways drag, change the number.
    #[test]
    fn a_finger_swipe_over_a_number_scrolls_and_changes_nothing() {
        let rs = test_render_state();
        let dir = std::env::temp_dir().join(format!("geode_swipe_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        test_files_dir();
        let mut app = Spike::empty();
        let file = sdf_file::SdfFile::from_json(viewport::EXAMPLES[1].1).unwrap();
        app.open(&rs, edit::Doc::new("Swipe", file, dir.join("Swipe.sdf")));
        let node = panels::rows(&app.view.as_ref().unwrap().doc.file)[1].node.clone();
        app.view.as_mut().unwrap().select_ref(&rs, node);
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |app: &mut Spike, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            // Short, so the inspector has something to scroll.
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 600.0))), time: Some(time), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone()))).textures_delta.clear();
        };
        // A press, a drag by `by` and a release, as egui-winit sends them: a finger's with touch events as well.
        let mut drag = |app: &mut Spike, finger: bool, from: egui::Pos2, by: egui::Vec2| {
            let touch = |phase, pos| egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(1), phase, pos, force: None };
            let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            let mut send = |app: &mut Spike, phase, pos, mut events: Vec<egui::Event>| {
                if finger {
                    events.insert(0, touch(phase, pos));
                }
                frame(app, events);
            };
            send(app, egui::TouchPhase::Start, from, vec![egui::Event::PointerMoved(from), button(from, true)]);
            for i in 1..=8 {
                let at = from + by * (i as f32 / 8.0);
                send(app, egui::TouchPhase::Move, at, vec![egui::Event::PointerMoved(at)]);
            }
            send(app, egui::TouchPhase::End, from + by, vec![button(from + by, false), egui::Event::PointerGone]);
            // Past any fling.
            for _ in 0..90 {
                frame(app, Vec::new());
            }
        };
        // The Position row's X field, where it is now.
        let field = || {
            let row: egui::Rect = ctx.data(|d| d.get_temp(egui::Id::unique(("row", "Position")))).unwrap();
            egui::pos2(row.left() + row.width() / 6.0, row.center().y)
        };
        // Frames to lay the panels out.
        drag(&mut app, false, egui::pos2(800.0, 5.0), egui::Vec2::ZERO);
        let before = app.view.as_ref().unwrap().doc.file.clone();
        let start = field();
        for by in [egui::vec2(0.0, -80.0), egui::vec2(15.0, -80.0)] {
            drag(&mut app, true, field(), by);
            let v = app.view.as_ref().unwrap();
            assert!(v.doc.file == before && !v.doc.can_undo() && !v.doc.dirty, "a finger swipe by {by:?} changed the document");
        }
        assert!(field().y < start.y - 40.0, "the panel did not scroll: {start:?} to {:?}", field());
        // Back down, to the top.
        drag(&mut app, true, egui::pos2(start.x, 300.0), egui::vec2(0.0, 280.0));
        assert!(app.view.as_ref().unwrap().doc.file == before, "swiping back changed the document");
        assert!((field().y - start.y).abs() < 1.0, "the panel did not scroll back: {start:?} to {:?}", field());
        drag(&mut app, true, field(), egui::vec2(60.0, 0.0));
        assert!(app.view.as_ref().unwrap().doc.file != before, "a finger's sideways drag did not change the number");
        assert!(app.view.as_mut().unwrap().doc.undo());
        assert!(app.view.as_ref().unwrap().doc.file == before, "the drag was not one undo step");
        drag(&mut app, false, field(), egui::vec2(0.0, -80.0));
        assert!(app.view.as_ref().unwrap().doc.file != before, "the mouse drag did not change the number");
        assert!(app.view.as_mut().unwrap().doc.undo());
        app.view.as_mut().unwrap().reload(&rs);
        // The colour picker: open it with a tap on the swatch; a swipe up over its square scrolls and picks nothing.
        let row = |label| ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique(("row", label))));
        drag(&mut app, true, row("Color").unwrap().center(), egui::Vec2::ZERO);
        assert!(app.view.as_ref().unwrap().doc.file == before, "opening the picker changed the document");
        let square = row("Color").unwrap().center_bottom() + egui::vec2(0.0, 60.0);
        assert!(row("RGB").is_some_and(|r| r.top() > square.y), "the picker did not open");
        drag(&mut app, true, square, egui::vec2(0.0, -80.0));
        assert!(app.view.as_ref().unwrap().doc.file == before, "a swipe over the picker changed the colour");
        // The square, where the scroll left it: above the hue bar and the RGB row.
        drag(&mut app, false, row("RGB").unwrap().center_top() - egui::vec2(0.0, 100.0), egui::vec2(40.0, 20.0));
        assert!(app.view.as_ref().unwrap().doc.file != before, "a mouse drag on the picker changed nothing");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The reference is drawn in the view only: the saved file and the library picture are the same with it shown.
    #[test]
    fn a_shown_reference_is_not_saved_or_pictured() {
        let rs = test_render_state();
        let dir = std::env::temp_dir().join(format!("geode_reference_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        test_files_dir();
        let path = dir.join("Snowman.sdf");
        std::fs::write(&path, viewport::EXAMPLES[1].1).unwrap();
        let mut app = Spike::empty();
        app.open(&rs, edit::Doc::open(&path).unwrap());
        let picture = |app: &mut Spike| {
            let v = app.view.as_mut().unwrap();
            v.doc.written = true;
            v.finish_meshing(&rs);
            v.write_thumbnail(&rs);
            std::fs::read(browser::thumbnail_path(&path)).unwrap()
        };
        let without = picture(&mut app);
        // In front of the model, where it would be seen.
        app.reference.settings.visible = true;
        app.reference.settings.offset = [0.0, -2.0, 1.5];
        let ctx = egui::Context::default();
        for i in 0..4 {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))), time: Some(f64::from(i) * 10.0), ..Default::default() };
            ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone()))).textures_delta.clear();
        }
        let shown = app.reference.shown().expect("the bundled human loads");
        assert!(shown.mesh.triangle_count() > 1000);
        assert!((shown.bounds().1[1] - shown.bounds().0[1] - shown.settings.height).abs() < 1e-3);
        assert!(!app.view.as_ref().unwrap().doc.dirty);
        // Beside the snowman (2.5 wide, its foot at -2.36), on the same floor.
        let at = app.view.as_ref().unwrap().beside(app.reference.width(5.0), 5.0).unwrap();
        assert!(at[0] > 1.26 + 1.0 && at[0] < 4.0 && (at[1] + 2.36).abs() < 0.1, "{at:?}");
        assert_eq!(picture(&mut app), without, "the reference is in the library picture");
        let v = app.view.as_mut().unwrap();
        v.doc.checkpoint();
        v.doc.touch();
        v.doc.save().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), viewport::EXAMPLES[1].1);
        // A model that cannot be read is reported, not drawn.
        app.reference.settings.path = dir.join("missing.obj");
        assert!(app.reference.shown().is_none() && app.reference.error().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A press on a shape that is not selected yet selects it, which opens the inspector in the middle of the drag. The
    /// drag must go on, and after the release the meshes (colours too) must be those of a full remesh.
    #[test]
    fn a_drag_that_selects_its_shape_follows_the_pen_and_ends_at_full_resolution() {
        drag_a_shape("tablet", egui::vec2(1600.0, 1000.0), phone::Sheet::Closed);
    }

    /// The same on an upright phone, with the sheet closed and with the inspector in it.
    #[test]
    fn a_drag_on_an_upright_phone_does_not_move_the_view() {
        drag_a_shape("phone", egui::vec2(384.0, 832.0), phone::Sheet::Closed);
        drag_a_shape("sheet", egui::vec2(384.0, 832.0), phone::Sheet::Properties);
    }

    /// Turning the phone swaps layouts and keeps the document, its edits and the selection.
    #[test]
    fn turning_the_phone_keeps_the_selection_and_edits() {
        let rs = test_render_state();
        test_files_dir();
        let mut app = Spike::empty();
        let file = sdf_file::SdfFile::from_json(viewport::EXAMPLES[1].1).unwrap();
        app.open(&rs, edit::Doc::new("Turn", file, std::env::temp_dir().join(format!("geode_turn_{}.sdf", std::process::id()))));
        let node = panels::rows(&app.view.as_ref().unwrap().doc.file)[1].node.clone();
        let v = app.view.as_mut().unwrap();
        v.select_ref(&rs, node);
        v.doc.checkpoint();
        v.edit_selected(&rs, |n| {
            n.position[1] += 0.5;
            true
        });
        let (selected, file) = (v.selected.clone(), v.doc.file.clone());
        let ctx = egui::Context::default();
        let mut time = 0.0;
        for sheet in [phone::Sheet::Closed, phone::Sheet::Shapes, phone::Sheet::Properties] {
            app.sheet = sheet;
            for (w, h) in [(384.0, 832.0), (832.0, 384.0), (384.0, 832.0)] {
                for _ in 0..3 {
                    time += 1.0 / 60.0;
                    let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h))), time: Some(time), ..Default::default() };
                    ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone()))).textures_delta.clear();
                }
                let v = app.view.as_ref().unwrap();
                assert!(v.selected == selected && v.doc.file == file && v.doc.can_undo(), "{sheet:?} at {w}x{h}");
                // The view has the width of an upright screen; sideways the side panels take theirs.
                assert!(w > h || (v.rect.width() - w).abs() < 20.0, "{sheet:?} at {w}x{h}: view {:?}", v.rect);
            }
        }
    }

    /// A finger on a row scrolls the list and changes nothing; a drag from a row's handle moves the node, one undo step.
    #[test]
    fn a_row_is_dragged_by_its_handle_only() {
        let rs = test_render_state();
        test_files_dir();
        let mut app = Spike::empty();
        let file = sdf_file::SdfFile::from_json(viewport::EXAMPLES[1].1).unwrap();
        app.open(&rs, edit::Doc::new("Drag", file, std::env::temp_dir().join(format!("geode_drag_{}.sdf", std::process::id()))));
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut run = |app: &mut Spike, events: Vec<egui::Event>| {
            time += 0.05;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))), time: Some(time), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone()))).textures_delta.clear();
        };
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let before = app.view.as_ref().unwrap().doc.file.clone();
        let rows: Vec<panels::Row> = panels::rows(&before).into_iter().filter(|r| r.node.is_some()).collect();
        let at = |what: &str, label: &str| ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique((what, &label.to_string())))).unwrap();
        let (first, third) = (rows[0].label.clone(), rows[2].label.clone());
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut drag = |app: &mut Spike, from: egui::Pos2, to: egui::Pos2| {
            run(app, vec![egui::Event::PointerMoved(from), button(from, true)]);
            for i in 1..=6 {
                run(app, vec![egui::Event::PointerMoved(from + (to - from) * (i as f32 / 6.0))]);
            }
            // A finger lifting also takes the pointer away.
            run(app, vec![button(to, false), egui::Event::PointerGone]);
            run(app, Vec::new());
        };
        let to = at("tree row", &third).center_bottom() - egui::vec2(0.0, 3.0);
        drag(&mut app, at("tree row", &first).center(), to);
        let v = app.view.as_ref().unwrap();
        assert!(v.doc.file == before && !v.doc.can_undo(), "the row itself does not drag");
        let to = at("tree row", &third).center_bottom() - egui::vec2(0.0, 3.0);
        drag(&mut app, at("handle", &first).center(), to);
        let v = app.view.as_mut().unwrap();
        assert!(v.doc.file != before, "dragged by the handle");
        assert_eq!(v.selected_name().map(|_| ()), Some(()));
        assert!(v.doc.undo() && v.doc.file == before && !v.doc.can_undo(), "one undo step");
    }

    /// A name field tapped in the upright phone's sheet ends up in the top half, clear of the soft keyboard.
    #[test]
    fn a_name_field_stays_above_the_phones_keyboard() {
        let rs = test_render_state();
        test_files_dir();
        let mut app = Spike::empty();
        let file = sdf_file::SdfFile::from_json(viewport::EXAMPLES[1].1).unwrap();
        app.open(&rs, edit::Doc::new("Keys", file, std::env::temp_dir().join(format!("geode_keys_{}.sdf", std::process::id()))));
        app.sheet = phone::Sheet::Properties;
        let node = panels::rows(&app.view.as_ref().unwrap().doc.file)[1].node.clone();
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |app: &mut Spike, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(384.0, 832.0))), time: Some(time), events, ..Default::default() };
            ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone()))).textures_delta.clear();
        };
        // With a shape selected (its Name field), then with none (the layer's).
        for pick in [node, None] {
            ctx.memory_mut(|m| m.stop_text_input());
            app.view.as_mut().unwrap().select_ref(&rs, pick.clone());
            for _ in 0..30 {
                frame(&mut app, Vec::new());
            }
            let row = || ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique(("row", "Name")))).unwrap();
            let at = row().center();
            assert!(at.y > 416.0, "the sheet is in the lower half: {at:?}");
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(&mut app, vec![egui::Event::PointerMoved(at), button(true)]);
            frame(&mut app, vec![button(false)]);
            for _ in 0..60 {
                frame(&mut app, Vec::new());
            }
            assert!(ctx.text_edit_focused(), "{pick:?}: the field did not take the focus");
            assert!(row().bottom() < 416.0 && row().top() > 40.0, "{pick:?}: the field is at {:?}", row());
        }
    }

    /// A press on a shape that is not selected yet selects it and drags it, on a screen of this size.
    /// A pen or finger held still on a shape opens its menu without moving anything; a drag does not open it. What the
    /// menu changes is one undo step each.
    #[test]
    fn a_held_press_opens_the_shapes_menu() {
        let rs = test_render_state();
        test_files_dir();
        let mut app = Spike::empty();
        let file = sdf_file::SdfFile::from_json(viewport::EXAMPLES[1].1).unwrap();
        app.open(&rs, edit::Doc::new("Snowman", file, std::env::temp_dir().join("geode_menu_never_saved.sdf")));
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |app: &mut Spike, after: f64, events: Vec<egui::Event>| {
            time += after;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))), time: Some(time), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone())));
            output.textures_delta.clear();
        };
        for _ in 0..3 {
            frame(&mut app, 0.02, Vec::new());
        }
        let rect = app.view.as_ref().unwrap().rect;
        let at = rect.center() + egui::vec2(0.0, rect.height() * 0.2);
        let touch = |phase, pos| egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(1), phase, pos, force: None };
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let press = |pos| vec![touch(egui::TouchPhase::Start, pos), egui::Event::PointerMoved(pos), button(pos, true)];
        let lift = |pos| vec![touch(egui::TouchPhase::End, pos), button(pos, false), egui::Event::PointerGone];
        // A drag: no menu, however long it lasts.
        frame(&mut app, 0.02, press(at));
        for i in 1..=8 {
            let p = at + egui::vec2(10.0 * i as f32, 0.0);
            frame(&mut app, 0.2, vec![touch(egui::TouchPhase::Move, p), egui::Event::PointerMoved(p)]);
        }
        frame(&mut app, 0.02, lift(at + egui::vec2(80.0, 0.0)));
        assert!(app.view.as_ref().unwrap().menu.is_none());
        app.view.as_mut().unwrap().select_ref(&rs, None);
        // Held still.
        frame(&mut app, 0.02, press(at));
        for _ in 0..6 {
            frame(&mut app, 0.2, Vec::new());
        }
        frame(&mut app, 0.02, lift(at));
        frame(&mut app, 0.02, Vec::new());
        let v = app.view.as_mut().unwrap();
        assert!(v.menu.is_some(), "no menu");
        assert_eq!(v.selected_name().as_deref(), Some("Bottom"));
        let before = v.doc.file.to_json();
        assert!(v.change_selected(&rs, |n| n.set("mode", "sub")));
        v.assert_same_as_full_remesh(&rs);
        assert!(v.doc.undo());
        v.reload(&rs);
        assert_eq!(v.doc.file.to_json(), before);
    }

    /// A pen hovering over a shape lights it without remeshing; away from it the light goes out.
    #[test]
    fn a_hovering_pointer_lights_the_shape_under_it() {
        let rs = test_render_state();
        test_files_dir();
        let mut app = Spike::empty();
        let file = sdf_file::SdfFile::from_json(viewport::EXAMPLES[1].1).unwrap();
        app.open(&rs, edit::Doc::new("Snowman", file, std::env::temp_dir().join("geode_hover_never_saved.sdf")));
        let ctx = egui::Context::default();
        let frame = |app: &mut Spike, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0))), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone())));
            output.textures_delta.clear();
        };
        for _ in 0..3 {
            frame(&mut app, Vec::new());
        }
        let rect = app.view.as_ref().unwrap().rect;
        let at = rect.center() + egui::vec2(0.0, rect.height() * 0.2);
        let edit = app.view.as_ref().unwrap().last_edit;
        for _ in 0..2 {
            frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        }
        assert_eq!(app.view.as_ref().unwrap().hover.as_deref(), Some("Bottom"));
        for _ in 0..2 {
            frame(&mut app, vec![egui::Event::PointerGone]);
        }
        let v = app.view.as_ref().unwrap();
        assert_eq!((v.hover.as_deref(), v.last_edit, v.selected.is_none()), (None, edit, true));
    }

    fn drag_a_shape(name: &str, screen: egui::Vec2, sheet: phone::Sheet) {
        let rs = test_render_state();
        let dir = std::env::temp_dir().join(format!("geode_drag_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        test_files_dir();
        let mut app = Spike::empty();
        let file = sdf_file::SdfFile::from_json(viewport::EXAMPLES[1].1).unwrap();
        app.open(&rs, edit::Doc::new("Snowman", file, dir.join("Snowman.sdf")));
        app.sheet = sheet;
        let ctx = egui::Context::default();
        let mut time = 0.0;
        // One frame `after` seconds later; returns how long the app is content to wait for the next without input.
        let mut run = |app: &mut Spike, after: f64, events: Vec<egui::Event>| {
            time += after;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), time: Some(time), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| app.frame(ui, Some(rs.clone())));
            output.textures_delta.clear();
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };
        let mut frame = |app: &mut Spike, events| run(app, 1.0 / 60.0, events);
        for _ in 0..3 {
            frame(&mut app, Vec::new());
        }
        let rect = app.view.as_ref().unwrap().rect;
        assert!(app.view.as_ref().unwrap().selected.is_none());
        let start = rect.center() + egui::vec2(0.0, rect.height() * 0.2);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        frame(&mut app, vec![egui::Event::PointerMoved(start), button(start, true)]);
        for i in 1..=8 {
            frame(&mut app, vec![egui::Event::PointerMoved(start + egui::vec2(10.0 * i as f32, 0.0))]);
        }
        let end = start + egui::vec2(80.0, 0.0);
        frame(&mut app, vec![button(end, false)]);
        for _ in 0..3 {
            frame(&mut app, Vec::new());
        }
        let v = app.view.as_mut().unwrap();
        assert_eq!(v.selected_name().as_deref(), Some("Bottom"));
        assert!((v.rect.center() - rect.center()).length() < 0.5 && (v.rect.size() - rect.size()).length() < 0.5, "selecting moved the view: {rect:?} to {:?}", v.rect);
        let (_, r) = v.selected.clone().unwrap();
        let moved = v.doc.node(&r).unwrap().position;
        assert!(moved[0].hypot(moved[2]) > 0.2, "the shape did not follow the pen: {moved:?}");
        v.assert_same_as_full_remesh(&rs);
        // The edit is not saved yet: one repaint is scheduled for the autosave, and after it none (nothing is drawn
        // while the view stands still).
        // (A few frames first, for egui's own settling.)
        let mut wait = std::time::Duration::ZERO;
        for _ in 0..4 {
            wait = run(&mut app, 0.2, Vec::new());
        }
        assert!(wait > std::time::Duration::ZERO && wait.as_secs_f64() <= edit::AUTOSAVE_S, "waiting for the autosave: {wait:?}");
        run(&mut app, edit::AUTOSAVE_S, Vec::new());
        assert!(dir.join("Snowman.sdf").exists(), "not autosaved");
        for _ in 0..4 {
            wait = run(&mut app, 0.5, Vec::new());
        }
        assert_eq!(wait, std::time::Duration::MAX, "an idle view asks for frames");
        // Another edit, and a sync app replaces the file before the autosave: the autosave must not write over it.
        let v = app.view.as_mut().unwrap();
        v.doc.checkpoint();
        assert!(v.edit_selected(&rs, |n| {
            n.position[1] += 0.5;
            true
        }));
        run(&mut app, 0.2, Vec::new());
        std::fs::write(dir.join("Snowman.sdf"), "from elsewhere").unwrap();
        for _ in 0..3 {
            run(&mut app, edit::AUTOSAVE_S, Vec::new());
        }
        assert!(app.view.as_ref().unwrap().doc.conflict, "the change on disk was not noticed");
        assert_eq!(std::fs::read_to_string(dir.join("Snowman.sdf")).unwrap(), "from elsewhere");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

impl Spike {
    /// With no file open yet.
    fn empty() -> Spike {
        Spike { tab: Tab::View, log: Vec::new(), view: None, error: None, status: None, browser: Default::default(), resolution: 160, seen: Vec::new(), tree_open: true, sheet: Default::default(), panels: Default::default(), reference: Default::default(), keyboard: false, fullscreen: false, save_as: None, remembered: Default::default(), disk_checked: 0.0, focused: true, power: Default::default(), drawn: std::time::Instant::now() }
    }

    pub fn new(cc: &eframe::CreationContext) -> Spike {
        let mut app = Spike::empty();
        app.power.caps = files::saved_caps();
        app.reference = reference::State::saved();
        refresh_access();
        // GEODE_MOBILE_DEMO=browser (desktop): start in the file browser.
        app.browser.open = std::env::var("GEODE_MOBILE_DEMO").is_ok_and(|d| d == "browser");
        // GEODE_MOBILE_SHEET=shapes|properties (desktop, with a phone-shaped window): start with the sheet open.
        app.sheet = match std::env::var("GEODE_MOBILE_SHEET").as_deref() {
            Ok("shapes") => phone::Sheet::Shapes,
            Ok("properties") => phone::Sheet::Properties,
            _ => Default::default(),
        };
        if let Some(rs) = &cc.wgpu_render_state {
            // GEODE_MOBILE_OPEN=file.sdf (desktop): open that file instead, for scripted checks.
            match std::env::var_os("GEODE_MOBILE_OPEN") {
                Some(path) => app.open_file(rs, std::path::Path::new(&path)),
                None => app.open_last(rs),
            }
        }
        app
    }

    fn save(&mut self) {
        let Some(v) = &mut self.view else { return };
        self.status = Some(match v.doc.save() {
            Ok(()) => format!("saved {}", v.doc.path.display()),
            Err(e) => e,
        });
    }

    /// Times a drag of whatever is in the middle of the view.
    fn bench(&mut self, rs: &egui_wgpu::RenderState) {
        let Some(v) = &mut self.view else { return };
        let rect = v.rect;
        self.status = Some(v.bench_drag(rs, rect).unwrap_or_else(|| "bench: nothing in the middle of the view".into()));
        #[cfg(target_os = "android")]
        log::info!("{}", self.status.as_deref().unwrap_or(""));
    }

    /// A bundled example, not yet a file. Saving it never targets an existing file.
    fn open_example(&mut self, rs: &egui_wgpu::RenderState, example: usize) {
        let (name, json) = viewport::EXAMPLES[example];
        if !self.flush() {
            return;
        }
        match sdf_file::SdfFile::from_json(json) {
            Ok(file) => self.open(rs, edit::Doc::new(name, file, example_save_path(&browser::sdf_dir(), name, |p| p.exists()))),
            Err(e) => self.error = Some(e),
        }
    }

    fn open_file(&mut self, rs: &egui_wgpu::RenderState, path: &std::path::Path) {
        if !self.flush() {
            return;
        }
        match edit::Doc::open(path) {
            Ok(doc) => self.open(rs, doc),
            // With a file open, it stays; the message goes in the status line.
            Err(e) if self.view.is_some() => self.status = Some(e),
            Err(e) => self.error = Some(e),
        }
    }

    fn open(&mut self, rs: &egui_wgpu::RenderState, doc: edit::Doc) {
        self.status = None;
        // The one being closed may have been saved just now.
        if let Some(v) = &mut self.view {
            v.write_thumbnail(rs);
        }
        // Snap, the gizmo's axes and the colour toggle stay as they were for the file opened next.
        let snap = self.view.as_ref().map(|v| (v.snap, v.snap_step, v.local_axes, v.show_colors));
        match viewport::Viewport::new(rs, doc, self.resolution) {
            Ok(mut v) => {
                if let Some((on, step, local, colors)) = snap {
                    (v.snap, v.snap_step, v.local_axes, v.show_colors) = (on, step, local, colors);
                }
                (self.view, self.error) = (Some(v), None);
            }
            Err(e) => {
                #[cfg(target_os = "android")]
                log::error!("{e}");
                (self.view, self.error) = (None, Some(e));
            }
        }
    }

    fn log_events(&mut self, ctx: &egui::Context) {
        ctx.input(|i| {
            for e in &i.raw.events {
                let line = match e {
                    egui::Event::PointerMoved(p) => format!("moved {:.0},{:.0} down={}", p.x, p.y, i.pointer.any_down()),
                    egui::Event::PointerButton { pos, button, pressed, .. } => {
                        format!("button {button:?} pressed={pressed} at {:.0},{:.0}", pos.x, pos.y)
                    }
                    egui::Event::Touch { device_id, id, phase, pos, force } => {
                        format!("touch {} dev={device_id:?} id={id:?} {phase:?} {:.0},{:.0} force={force:?}", tool_of(id.0), pos.x, pos.y)
                    }
                    egui::Event::PointerGone => "pointer gone".into(),
                    egui::Event::MouseWheel { delta, .. } => format!("wheel {delta:?}"),
                    egui::Event::Zoom(z) => format!("zoom {z:.3}"),
                    _ => continue,
                };
                if let egui::Event::Touch { id, .. } = e {
                    note(&mut self.seen, format!("{} touch", tool_of(id.0)));
                }
                if let egui::Event::PointerMoved(_) = e && !i.pointer.any_down() {
                    note(&mut self.seen, "hover move".into());
                }
                if self.log.last() != Some(&line) {
                    self.log.push(line);
                }
            }
        });
        let keep = 200;
        if self.log.len() > keep {
            self.log.drain(..self.log.len() - keep);
        }
    }
}

impl eframe::App for Spike {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.power.poll();
        std::thread::sleep(cap_wait(self.power.cap(), self.drawn.elapsed()));
        self.drawn = std::time::Instant::now();
        self.frame(ui, frame.wgpu_render_state().cloned());
    }

    /// The window is being closed: an edit still waiting for the autosave. (Android does not say; there the frame the
    /// patched winit draws as the focus goes saves it, in `keep_files`.)
    fn on_exit(&mut self) {
        self.flush();
    }

    /// How much of the window's bottom the system bar covers: the window reaches under it (Samsung's taskbar takes 102
    /// pixels of the tablet), and egui-winit only tells egui about such areas on iOS.
    #[cfg(target_os = "android")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // Android shows the bars again after another window or the keyboard had the focus.
        if input.focused && !self.keyboard {
            if !self.fullscreen {
                hide_system_bars();
            }
            self.fullscreen = true;
        } else {
            self.fullscreen = false;
        }
        let (Some(app), Some(screen)) = (ANDROID_APP.get(), input.screen_rect) else { return };
        // Zero until Android has laid the window out.
        let bottom = app.content_rect().bottom as f32 / ctx.pixels_per_point();
        if bottom > 0.0 {
            input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 { bottom: (screen.height() - bottom).max(0.0), ..Default::default() }));
        }
    }
}

impl Spike {
    /// One frame of the app (apart from `eframe`, so a test can run it).
    fn frame(&mut self, ui: &mut egui::Ui, rs: Option<egui_wgpu::RenderState>) {
        let ctx = ui.ctx().clone();
        // The screen in points shrinks as the zoom grows, so multiplied back: the answer does not depend on it.
        let size = ctx.input(|i| i.viewport_rect().size());
        let size = size * ctx.zoom_factor();
        ctx.set_zoom_factor(ui_scale(size));
        let upright = phone::is_upright(size);
        screenshot_check(&ctx);
        soft_keyboard(&ctx, &mut self.keyboard);
        if self.tab == Tab::Input {
            self.log_events(&ctx);
        }
        // Not opened yet (no renderer at start), or the renderer was made again since: the document (and its edits) is
        // kept and meshed again.
        if let Some(rs) = &rs {
            if self.view.as_ref().is_some_and(|_| !viewport::Viewport::alive(rs)) {
                let doc = self.view.take().unwrap().doc;
                self.open(rs, doc);
            } else if self.view.is_none() && self.error.is_none() {
                self.open_last(rs);
            }
        }
        let mut new_file = false;
        // Nothing under the system bar (egui's root Ui covers the whole window). Always there, even at height 0: a panel
        // that comes and goes changes the automatic ids of the widgets after it.
        let covered = ctx.input(|i| i.safe_area_insets()).0.bottom;
        egui::Panel::bottom("system bar").exact_size(covered).frame(egui::Frame::NONE).show_separator_line(false).show(ui, |_| {});
        let mut browse = false;
        egui::Panel::top("tabs").show(ui, |ui| {
            if upright {
                self.phone_header(ui, rs.as_ref(), &mut browse, &mut new_file);
                if self.tab == Tab::View && let Some(rs) = &rs {
                    self.file_rows(ui, rs);
                }
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if icons::text_tab(ui, "view_3d", "View", self.tab == Tab::View).clicked() {
                    self.tab = Tab::View;
                }
                if icons::text_tab(ui, "keyboard", "Input", self.tab == Tab::Input).clicked() {
                    self.tab = Tab::Input;
                }
                if self.tab != Tab::View || rs.is_none() {
                    return;
                }
                ui.separator();
                browse = icons::text_tab(ui, "library", "Files", self.browser.open).on_hover_text("Open, rename and delete files").clicked();
                let Some(v) = &mut self.view else { return };
                ui.add(egui::Label::new(egui::RichText::new(&v.doc.name).strong()).truncate()).on_hover_text(v.doc.path.display().to_string());
                ui.separator();
                if icons::button(ui, "new", "New", None, true).on_hover_text("New file with one sphere").clicked() {
                    new_file = true;
                }
                // Unsaved changes: the icon in the accent colour.
                let unsaved = v.doc.dirty.then(|| ui.visuals().selection.bg_fill);
                if icons::tinted_button(ui, "save", "Save", None, true, unsaved).on_hover_text("Save").clicked() {
                    self.save();
                }
                if icons::button(ui, "save_as", "Save as", Some(self.save_as.is_some()), true).on_hover_text("Save under a new name").clicked() {
                    self.save_as = match self.save_as {
                        Some(_) => None,
                        None => Some(String::new()),
                    };
                }
                let export = icons::button(ui, "export", "Export", None, true).on_hover_text("Export the visible layers as a mesh");
                egui::Popup::menu(&export).show(|ui| {
                    for (text, ply) in [("OBJ", false), ("PLY with colours", true)] {
                        if ui.add(egui::Button::new(text).min_size(egui::vec2(180.0, panels::ROW))).clicked() {
                            if let Some(v) = &self.view {
                                self.status = Some(v.export(&browser::export_dir(), ply));
                            }
                        }
                    }
                });
                if self.browser.open {
                    return;
                }
                if let Some(v) = &mut self.view {
                    let bulb = icons::button(ui, "lighting", "Render settings", None, true);
                    shading::menu(bulb, v);
                }
                ui.separator();
                if icons::button(ui, "group_row", "Shapes", Some(self.tree_open), true).on_hover_text("Show or hide the shape tree").clicked() {
                    self.tree_open = !self.tree_open;
                }
                if let Some(rs) = &rs && ui.add(egui::Button::image_and_text(icons::image("play", 16.0, ui.visuals().text_color()), "Bench")).clicked() {
                    self.bench(rs);
                }
            });
            if self.tab == Tab::View && self.browser.open && let Some(s) = &self.status {
                ui.label(s);
            }
            if self.tab == Tab::View && !self.browser.open && let Some(v) = &self.view {
                let mut line = format!(
                    "{}: {} chunks, {} triangles; meshed in {:.0} ms (samples {:.0}, nets {:.0}, upload {:.0})",
                    v.doc.name, v.chunks, v.triangles, v.timing.iter().sum::<f64>(), v.timing[0], v.timing[1], v.timing[2]
                );
                if let Some(left) = v.meshing() {
                    line = format!("{}: meshing, {left} chunks to go", v.doc.name);
                }
                if let Some((n, t)) = v.last_edit {
                    line += &format!("; last move: {n} chunks in {t:.0} ms");
                }
                if let Some((n, t)) = v.last_refine {
                    line += &format!(" (pen lift: {n} chunks in {t:.0} ms)");
                }
                if let Some(s) = v.selected_name() {
                    line += &if v.extra.is_empty() { format!("; selected {s}") } else { format!("; {s}") };
                }
                if let Some(h) = &v.hover {
                    line += &format!("; under pen: {h}");
                }
                if self.power.hot() {
                    line += &format!("; device hot: {} fps at most", self.power.cap());
                }
                if let Some(s) = &self.status {
                    line += &format!("; {s}");
                }
                ui.label(line);
            }
            if self.tab == Tab::View && let Some(rs) = &rs {
                self.file_rows(ui, rs);
            }
        });
        if browse {
            self.toggle_browser();
        }
        if new_file && let Some(rs) = &rs {
            self.new_file(rs, &browser::sdf_dir());
            self.browser.stale();
        }
        let view = self.tab == Tab::View && !self.browser.open;
        if view && let (Some(v), Some(rs)) = (&mut self.view, &rs) {
            demo_panels(&ctx, v, rs);
        }
        if view && upright && let Some(rs) = &rs {
            self.phone_panels(ui, rs);
        } else if view && let (Some(v), Some(rs)) = (&mut self.view, &rs) {
            // Both side panels resize by their edge, with a grab zone a finger can hit.
            ctx.all_styles_mut(|s| s.interaction.resize_grab_radius_side = 14.0);
            if self.tree_open {
                egui::Panel::left("tree").resizable(true).default_size(270.0).size_range(230.0..=460.0).show(ui, |ui| self.panels.tree(ui, v, rs));
            }
            // Always there, so the view (and what is in the middle of it) stays put when the selection changes.
            egui::Panel::right("inspector").resizable(true).default_size(290.0).size_range(280.0..=460.0).show(ui, |ui| {
                if v.selected.is_some() {
                    self.panels.inspector(ui, v, rs);
                } else {
                    v.holding = false;
                    self.panels.scene(ui, v, rs, &mut self.resolution, &mut self.power, &mut self.reference);
                }
            });
        }
        if view && let (Some(v), Some(rs)) = (&mut self.view, &rs) {
            panels::place_bar(&ctx, v);
            panels::shape_menu(&ctx, v, rs);
            if !upright {
                panels::camera_bar(&ctx, v);
            }
            // With the tree closed the thumb bar floats in the same corner.
            if !upright && !self.tree_open && v.rect.is_finite() {
                egui::Area::new(egui::Id::unique("floating thumb bar")).order(egui::Order::Foreground).fixed_pos(v.rect.left_bottom() + egui::vec2(8.0, -8.0)).pivot(egui::Align2::LEFT_BOTTOM).show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| panels::thumb_bar(ui, v, rs));
                });
            }
        }
        if view && upright {
            self.phone_overlays(&ctx);
        }
        // No margin round the 3D view: the lighting's background reaches the panels.
        let mut frame = egui::Frame::central_panel(ui.style());
        if view {
            frame.inner_margin = egui::Margin::ZERO;
        }
        egui::CentralPanel::default().frame(frame).show(ui, |ui| match self.tab {
            Tab::View if self.browser.open && let Some(rs) = &rs => self.browser_ui(ui, rs),
            Tab::View => match (&mut self.view, &rs) {
                (Some(v), Some(rs)) => {
                    v.set_reference(rs, self.reference.shown().as_ref());
                    v.ui(ui, rs);
                }
                _ => {
                    ui.label(self.error.as_deref().unwrap_or("no wgpu"));
                }
            },
            Tab::Input => {
                ui.label("Hover, press and drag with the pen, press its button, then try fingers.");
                ui.monospace(pen_line(&mut self.seen));
                ui.monospace(format!("seen: {}", self.seen.join(", ")));
                if ui.button("Clear").clicked() {
                    self.log.clear();
                    self.seen.clear();
                }
                if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                    ui.painter().circle_filled(p, 12.0, egui::Color32::from_rgb(255, 140, 0));
                }
                egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                    for l in &self.log {
                        ui.monospace(l);
                    }
                });
                ctx.request_repaint();
            }
        });
        self.keep_files(&ctx, rs.as_ref());
        // A big model is meshed over many frames; here, so it goes on whatever is on screen.
        if let (Some(v), Some(rs)) = (&mut self.view, &rs)
            && v.meshing().is_some()
        {
            v.work(rs);
            ctx.request_repaint();
        }
    }
}

/// Adds `what` to the list of things seen at least once.
fn note(seen: &mut Vec<String>, what: String) {
    if !seen.contains(&what) {
        seen.push(what);
    }
}

/// The patched winit's pen state (patches/winit), as one line; notes what it has shown at least once.
#[cfg(target_os = "android")]
fn pen_line(seen: &mut Vec<String>) -> String {
    let p = winit::platform::android::pen::state();
    for (on, what) in [
        (p.hovering, "hover state"),
        (p.button && p.hovering, "button while hovering"),
        (p.button && !p.hovering && p.pressure > 0.0, "button while touching"),
        (p.button2, "button2"),
        (p.tilt.abs() > 0.01, "tilt"),
        (p.tool == winit::platform::android::pen::Tool::Eraser, "eraser"),
    ] {
        if on {
            note(seen, what.into());
        }
    }
    format!(
        "pen: {:?} hover={} button={} button2={} pressure={:.3} distance={:.2} tilt={:.0}° orientation={:.0}° at {:.0},{:.0}",
        p.tool, p.hovering, p.button, p.button2, p.pressure, p.distance, p.tilt.to_degrees(), p.orientation.to_degrees(), p.x, p.y
    )
}

#[cfg(not(target_os = "android"))]
fn pen_line(_: &mut Vec<String>) -> String {
    "pen: (Android only)".into()
}

#[cfg(target_os = "android")]
fn tool_of(id: u64) -> String {
    format!("{:?}", winit::platform::android::pen::tool_of(id))
}

#[cfg(not(target_os = "android"))]
fn tool_of(_: u64) -> String {
    String::new()
}

/// Scripted checks of the tree and inspector (GEODE_MOBILE_DEMO on desktop), on the second frame: `select` selects the
/// shape in the middle of the view.
fn demo_panels(ctx: &egui::Context, v: &mut viewport::Viewport, rs: &egui_wgpu::RenderState) {
    let Ok(demo) = std::env::var("GEODE_MOBILE_DEMO") else { return };
    if ctx.cumulative_frame_nr() != 2 {
        return;
    }
    if demo == "select" || demo == "menu" {
        let at = v.rect.center();
        v.select_at(rs, at);
        v.menu = (demo == "menu").then_some(at);
    }
    // row:N selects the tree's row N, as a tap on it does.
    if let Some(n) = demo.strip_prefix("row:").and_then(|n| n.parse::<usize>().ok()) {
        let pick = panels::rows(&v.doc.file).into_iter().nth(n).and_then(|r| r.node);
        v.select_ref(rs, pick);
    }
    if demo == "export" {
        for ply in [false, true] {
            eprintln!("demo export: {}", v.export(&browser::export_dir(), ply));
        }
    }
    // hide:N taps row N's eye.
    if let Some(n) = demo.strip_prefix("hide:").and_then(|n| n.parse::<usize>().ok())
        && let Some(row) = panels::rows(&v.doc.file).into_iter().nth(n)
    {
        panels::toggle_hidden(v, rs, row.layer, row.node.as_ref());
        eprintln!("demo hide: {} triangles", v.triangles);
    }
    eprintln!("demo {demo}: selected {:?} {:?}", v.selected, v.selected_name());
    if demo == "context" {
        demo_context(v, rs);
    }
    // gizmo:move|plane|rotate|scale: that gizmo on the Head, one handle dragged by script.
    if let Some(mode) = demo.strip_prefix("gizmo:") {
        v.demo_gizmo(rs, mode);
    }
    // view:front|right|top|all|selected taps that camera button (all and selected from a panned, zoomed-in view).
    if demo == "front-rotate" {
        v.demo_front_rotate(rs);
    }
    if let Some(view) = demo.strip_prefix("view:") {
        match view {
            "front" => v.look(viewport::Side::Front),
            "right" => v.look(viewport::Side::Right),
            "top" => v.look(viewport::Side::Top),
            _ => {
                v.demo_wander();
                if view == "all" {
                    v.frame_all();
                } else if view == "selected" {
                    let head = panels::rows(&v.doc.file).into_iter().find(|r| r.label == "Head").and_then(|r| r.node);
                    v.select_ref(rs, head);
                    v.frame_selected();
                }
            }
        }
    }
    if demo == "tree" {
        demo_tree(v, rs);
    }
    if demo == "spline" {
        v.demo_spline(rs, files_dir().join("NightTestSpline.sdf"));
    }
    if demo == "place" {
        v.demo_place(rs, files_dir().join("NightTestPlace.sdf"));
    }
    // panel: the shape in the middle; each kind of inspector edit remeshed partially against a full remesh (equal
    // triangles: the partial remesh missed nothing), each undone; then blend 0.06 and size x1.25 kept and saved as
    // NightTestPanel.sdf.
    if demo == "inspector" {
        demo_inspector(v, rs);
    }
    if demo == "panel" {
        let at = v.rect.center();
        v.select_at(rs, at);
        let edits: [(&str, fn(&mut sdf_file::Node)); 6] = [
            ("mode sub", |n| n.set("mode", "sub")),
            ("mirror x", |n| n.set("mirror_x", true)),
            ("repeat 2 in x", |n| n.set("linear_repeats", serde_json::json!([2.0, 1.0, 1.0]))),
            ("brush sphere", |n| n.set("brush", "sphere")),
            ("round 0.4", |n| n.set("round", 0.4)),
            ("rotate y 30", |n| n.rotation[1] += 30f64.to_radians()),
        ];
        // The first node's operation is not used (nothing comes before it): the edits again on the third row's node.
        let body = v.selected.as_ref().map(|(_, r)| r.clone());
        let third = panels::rows(&v.doc.file).into_iter().nth(3).and_then(|r| r.node);
        for target in [third, body] {
            v.select_ref(rs, target);
            for (name, edit) in edits {
                demo_edit(v, rs, edit);
                let (partial, full) = v.partial_and_full(rs);
                eprintln!("demo panel: {:?} {name}: partial {partial}, full {full} {}", v.selected_name(), if partial == full { "same" } else { "DIFFERENT" });
                if v.doc.undo() {
                    v.reload(rs);
                }
            }
        }
        demo_edit(v, rs, |n| n.set("blend", 0.06));
        demo_edit(v, rs, |n| n.scale = n.scale.map(|s| s * 1.25));
        let (partial, full) = v.partial_and_full(rs);
        eprintln!("demo panel: blend and size: partial {partial}, full {full}; save {:?}", v.doc.save_as(files_dir().join("NightTestPanel.sdf")));
    }
}

/// `tree`: the Body moved down one place, the Eyes wrapped in a group, the Antenna moved into it, the Legs and Feet to a new
/// layer, a layer renamed; undone to the original and redone; saved as NightTestTree.sdf.
fn demo_tree(v: &mut viewport::Viewport, rs: &egui_wgpu::RenderState) {
    let original = v.doc.file.clone();
    let pick = |v: &mut viewport::Viewport, label: &str| {
        let row = panels::rows(&v.doc.file).into_iter().find(|r| r.node.is_some() && r.label == label).and_then(|r| r.node);
        v.select_ref(rs, row);
    };
    let show = |v: &viewport::Viewport, what: &str| eprintln!("demo tree: {what}: selected {:?} {:?}, {} triangles", v.selected.as_ref().map(|(_, r)| (r.layer, &r.path)), v.selected_name(), v.triangles);
    pick(v, "Body");
    v.restructure(rs, |d, r| d.reorder(r, true));
    show(v, "body down");
    pick(v, "Eyes");
    v.restructure(rs, |d, r| d.group_node(r));
    show(v, "eyes grouped");
    pick(v, "Antenna");
    v.restructure(rs, |d, r| d.indent(r));
    show(v, "antenna into the group");
    pick(v, "Legs");
    v.restructure(rs, |d, r| d.move_to_layer(r, 1));
    show(v, "legs to a new layer");
    pick(v, "Feet");
    v.restructure(rs, |d, r| d.move_to_layer(r, 1));
    show(v, "feet to that layer");
    v.doc.rename_layer(1, "Lower body");
    let edited = v.doc.file.clone();
    eprintln!("demo tree: save {:?}", v.doc.save_as(files_dir().join("NightTestTree.sdf")));
    while v.doc.undo() {}
    eprintln!("demo tree: undone to the original: {}", v.doc.file == original);
    while v.doc.redo() {}
    eprintln!("demo tree: redone: {}", v.doc.file == edited);
    v.reload(rs);
    // A layer hidden before the selection's: the selection stays on its node.
    pick(v, "Feet");
    panels::toggle_hidden(v, rs, 0, None);
    show(v, "first layer hidden");
    panels::toggle_hidden(v, rs, 0, None);
    show(v, "first layer shown");
    // Everything deleted, then a shape added to the empty file.
    pick(v, "Head");
    for _ in 0..40 {
        if v.selected.is_none() {
            let next = panels::rows(&v.doc.file).into_iter().find_map(|r| r.node);
            v.select_ref(rs, next);
        }
        if !v.delete_selected(rs) {
            break;
        }
    }
    show(v, "everything deleted");
    v.add_shape(rs, "sphere");
    show(v, "sphere in the empty file");
}

/// `context`: add a sphere and a cube (nothing selected, then the sphere), duplicate the cube, switch the copy to
/// subtract, delete the first cube, undo everything and redo it; saved as NightTestContext.sdf.
fn demo_context(v: &mut viewport::Viewport, rs: &egui_wgpu::RenderState) {
    let original = v.doc.file.clone();
    let show = |v: &viewport::Viewport, what: &str| eprintln!("demo context: {what}: selected {:?} {:?}, {} triangles", v.selected.as_ref().map(|(_, r)| &r.path), v.selected_name(), v.triangles);
    v.select_ref(rs, None);
    v.add_shape(rs, "sphere");
    show(v, "add sphere");
    v.add_shape(rs, "cube");
    show(v, "add cube");
    let cube = v.selected.as_ref().map(|(_, r)| r.clone());
    v.duplicate_selected(rs);
    show(v, "duplicate");
    v.doc.checkpoint();
    v.edit_selected(rs, |n| {
        n.set("mode", "sub");
        true
    });
    show(v, "mode sub");
    v.select_ref(rs, cube);
    v.delete_selected(rs);
    show(v, "delete the first cube");
    let edited = v.doc.file.clone();
    eprintln!("demo context: save {:?}", v.doc.save_as(files_dir().join("NightTestContext.sdf")));
    while v.doc.undo() {}
    eprintln!("demo context: undone to the original: {}", v.doc.file == original);
    while v.doc.redo() {}
    eprintln!("demo context: redone to the edited file: {}", v.doc.file == edited);
    v.reload(rs);
}

/// `inspector`: each inspector control of task 8 used once (one undo step each) on the Body and the Head, saved as
/// NightTestInspector.sdf for `--describe`.
fn demo_inspector(v: &mut viewport::Viewport, rs: &egui_wgpu::RenderState) {
    let rows = panels::rows(&v.doc.file);
    let body: [(&str, fn(&mut sdf_file::Node)); 7] = [
        ("form cylinder", |n| n.set("brush", "cylinder")),
        ("flip x", |n| edit::flip_node(n, 0)),
        ("color", |n| n.color = [0.9, 0.2, 0.1]),
        ("chamfer", |n| n.set("chamfer", true)),
        ("bevel 0.1", |n| n.set("bevel", 0.1)),
        ("count 2 steps 2", |n| {
            n.set("linear_repeats", serde_json::json!([2.0, 1.0, 1.0]));
            n.set("steps", serde_json::json!([2.0, 1.0, 1.0]));
        }),
        ("symmetry y, mirror blend", |n| {
            n.set("mirror_y", true);
            n.set("mirror_blend", 0.05);
        }),
    ];
    let head: [(&str, fn(&mut sdf_file::Node)); 4] = [
        ("operation emboss", |n| n.set("mode", "emboss")),
        ("radius 0.05", |n| n.set("blend_strength", 0.05)),
        ("repeat radial", |n| n.set("repeat_mode", "radial")),
        ("reset position", |n| n.position = [0.0; 3]),
    ];
    for (row, edits) in [(1, &body[..]), (2, &head[..])] {
        v.select_ref(rs, rows.get(row).and_then(|r| r.node.clone()));
        for (name, edit) in edits {
            demo_edit(v, rs, *edit);
            let (partial, full) = v.partial_and_full(rs);
            eprintln!("demo inspector: {:?} {name}: partial {partial}, full {full}", v.selected_name());
        }
    }
    eprintln!("demo inspector: save {:?}", v.doc.save_as(files_dir().join("NightTestInspector.sdf")));
    v.select_ref(rs, rows.get(1).and_then(|r| r.node.clone()));
}

/// One inspector change, as a gesture makes it: an undo step, then the node replaced.
fn demo_edit(v: &mut viewport::Viewport, rs: &egui_wgpu::RenderState, edit: fn(&mut sdf_file::Node)) {
    let Some(mut node) = v.selected.as_ref().and_then(|(_, r)| v.doc.node(r)).cloned() else { return };
    edit(&mut node);
    v.doc.checkpoint();
    panels::set_node(v, rs, node);
}

/// GEODE_MOBILE_SHOT=file.png (desktop): save the window a few frames in, then quit; for checking the viewport unattended.
fn screenshot_check(ctx: &egui::Context) {
    let Ok(path) = std::env::var("GEODE_MOBILE_SHOT") else { return };
    if ctx.cumulative_frame_nr() == 5 {
        let c = ctx.clone();
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
            let [w, h] = image.size;
            let rgba: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
            image::RgbaImage::from_raw(w as u32, h as u32, rgba).unwrap().save(&path).unwrap();
            c.send_viewport_cmd(egui::ViewportCommand::Close);
            c.request_repaint();
        })));
    }
    ctx.request_repaint();
}

/// Vulkan (DX12 compiles the SDF shader for minutes); GLES as Android's fallback only, since probing GL crashes some
/// desktop AMD drivers.
/// A timing line: logcat on Android (tag geode), stderr elsewhere.
macro_rules! timed {
    ($($t:tt)*) => {{
        #[cfg(target_os = "android")]
        log::info!($($t)*);
        #[cfg(not(target_os = "android"))]
        eprintln!($($t)*);
    }};
}
pub(crate) use timed;

pub fn backends() -> eframe::wgpu::Backends {
    if cfg!(target_os = "android") { eframe::wgpu::Backends::VULKAN | eframe::wgpu::Backends::GL } else { eframe::wgpu::Backends::VULKAN }
}

pub fn options() -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions { depth_buffer: 32, ..Default::default() };
    if let egui_wgpu::WgpuSetup::CreateNew(new) = &mut options.wgpu_options.wgpu_setup {
        new.instance_descriptor.backends = backends();
    }
    options
}

#[cfg(target_os = "android")]
static ANDROID_APP: std::sync::OnceLock<winit::platform::android::activity::AndroidApp> = std::sync::OnceLock::new();

/// Immersive full screen: no navigation bar or taskbar (a swipe from the edge shows them for a moment). The theme
/// only hides the status bar. The call must come from Java's UI thread.
#[cfg(target_os = "android")]
fn hide_system_bars() {
    use jni::{jni_sig, jni_str, objects::JObject};
    let Some(app) = ANDROID_APP.get().cloned() else { return };
    app.clone().run_on_java_main_thread(Box::new(move || {
        // View.SYSTEM_UI_FLAG_: HIDE_NAVIGATION, FULLSCREEN, LAYOUT_HIDE_NAVIGATION, LAYOUT_FULLSCREEN, IMMERSIVE_STICKY.
        const FLAGS: i32 = 0x2 | 0x4 | 0x200 | 0x400 | 0x1000;
        let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as _) };
        let done = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as _) };
            let window = env.call_method(&activity, jni_str!("getWindow"), jni_sig!("()Landroid/view/Window;"), &[])?.l()?;
            let view = env.call_method(&window, jni_str!("getDecorView"), jni_sig!("()Landroid/view/View;"), &[])?.l()?;
            env.call_method(&view, jni_str!("setSystemUiVisibility"), jni_sig!("(I)V"), &[FLAGS.into()])?;
            Ok(())
        });
        if let Err(e) = done {
            log::error!("full screen: {e}");
        }
    }));
}

/// Android's "All files access", asked when the app starts and each time it comes back. Always there on desktop.
static ACCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(!cfg!(target_os = "android"));

fn all_files_access() -> bool {
    ACCESS.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(target_os = "android"))]
fn refresh_access() {}

#[cfg(not(target_os = "android"))]
fn open_all_files_settings() {}

#[cfg(target_os = "android")]
fn refresh_access() {
    use jni::{jni_sig, jni_str};
    let Some(app) = ANDROID_APP.get() else { return };
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as _) };
    let asked = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let has = env.call_static_method(jni_str!("android/os/Environment"), jni_str!("isExternalStorageManager"), jni_sig!("()Z"), &[]).and_then(|v| v.z());
        // Before Android 11 there is no such method: the exception must not stay pending.
        if has.is_err() {
            env.exception_clear();
        }
        has
    });
    match asked {
        Ok(has) => ACCESS.store(has, std::sync::atomic::Ordering::Relaxed),
        Err(e) => log::error!("all files access: {e}"),
    }
}

/// The system's page with this app's "All files access" switch. Only the user flips it.
#[cfg(target_os = "android")]
fn open_all_files_settings() {
    use jni::{jni_sig, jni_str, objects::JObject};
    let Some(app) = ANDROID_APP.get().cloned() else { return };
    app.clone().run_on_java_main_thread(Box::new(move || {
        let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as _) };
        let done = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as _) };
            let action = env.new_string("android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION")?;
            let package = env.new_string("package:no.geode.mobile")?;
            let uri = env.call_static_method(jni_str!("android/net/Uri"), jni_str!("parse"), jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"), &[(&package).into()])?.l()?;
            let intent = env.new_object(jni_str!("android/content/Intent"), jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"), &[(&action).into(), (&uri).into()])?;
            let started = env.call_method(&activity, jni_str!("startActivity"), jni_sig!("(Landroid/content/Intent;)V"), &[(&intent).into()]);
            if started.is_err() {
                env.exception_clear();
            }
            started.map(|_| ())
        });
        if let Err(e) = done {
            log::error!("all files access settings: {e}");
        }
    }));
}

/// Shows Android's soft keyboard while a text field (a name, a typed number) has the focus; NativeActivity does not do it.
#[cfg(target_os = "android")]
fn soft_keyboard(ctx: &egui::Context, shown: &mut bool) {
    let wants = ctx.egui_wants_keyboard_input();
    if wants != *shown && let Some(app) = ANDROID_APP.get() {
        if wants { app.show_soft_input(true) } else { app.hide_soft_input(false) }
        *shown = wants;
    }
}

#[cfg(not(target_os = "android"))]
fn soft_keyboard(_: &egui::Context, _: &mut bool) {}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("geode"));
    // Android drops stderr: send panics to logcat (`adb logcat -s geode`).
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));
    if let Some(dir) = app.external_data_path() {
        let _ = FILES_DIR.set(dir);
    }
    // Private to the app: the files folder may be mirrored by a sync app.
    if let Some(dir) = app.internal_data_path() {
        let _ = files::LAST.set(dir.join("last_file"));
    }
    let _ = ANDROID_APP.set(app.clone());
    let options = eframe::NativeOptions { android_app: Some(app), ..options() };
    if let Err(e) = eframe::run_native("Geode Mobile", options, Box::new(|cc| Ok(Box::new(Spike::new(cc))))) {
        log::error!("{e}");
    }
    // Android may start another activity in this process, which would run `android_main` again, and winit allows one
    // event loop per process (`RecreationAttempt`). So the process ends with the activity.
    std::process::exit(0);
}
