//! The button bar every tab shows at its top: the file buttons first, in the same place in each tab, then undo and
//! redo, then the tab's own tools, and the viewport look on the right.

use crate::keymap::{self, Action};
use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileAction {
    New,
    Open,
    Save,
    SaveAs,
}

/// A tab's button bar. `left` draws the tab's own tools after the file, undo and redo buttons; `right` draws from the
/// right edge inwards (the viewport look, for the tabs with a 3D view).
pub(crate) fn bar(ui: &mut egui::Ui, id: &str, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui)) {
    egui::Panel::top(id.to_owned()).show(ui, |ui| {
        ui.horizontal(|ui| {
            left(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
        });
    });
}

fn hint(text: &str, action: Action) -> String {
    match keymap::text(action) {
        key if key.is_empty() => text.to_owned(),
        key => format!("{text} ({key})"),
    }
}

/// New, Open, Save and Save as. `what` names the document ("mesh graph").
pub(crate) fn file_buttons(ui: &mut egui::Ui, what: &str) -> Option<FileAction> {
    let mut action = None;
    for (icon, label, tip, act, key) in [
        ("new", "New", format!("New {what}"), FileAction::New, Action::New),
        ("open", "Open…", format!("Open a {what}…"), FileAction::Open, Action::Open),
        ("save", "Save", format!("Save the {what}"), FileAction::Save, Action::Save),
        ("save_as", "Save as…", format!("Save the {what} as…"), FileAction::SaveAs, Action::SaveAs),
    ] {
        if crate::icons::button(ui, icon, label, None, true).on_hover_text(hint(&tip, key)).clicked() {
            action = Some(act);
        }
    }
    action
}

/// Undo and redo: `Some(false)` is undo, `Some(true)` redo.
pub(crate) fn undo_buttons(ui: &mut egui::Ui, can_undo: bool, can_redo: bool) -> Option<bool> {
    let mut redo = None;
    if crate::icons::button(ui, "undo", "Undo", None, can_undo).on_hover_text(hint("Undo", Action::Undo)).clicked() {
        redo = Some(false);
    }
    if crate::icons::button(ui, "redo", "Redo", None, can_redo).on_hover_text(hint("Redo", Action::Redo)).clicked() {
        redo = Some(true);
    }
    redo
}

/// The toolbar button whose menu holds a 3D view's render resolution and ray steps; it goes beside the lighting button.
/// `smooth`: the view's smooth edges switch, for a view that has it.
pub(crate) fn quality_button(ui: &mut egui::Ui, scale: &mut f32, steps: &mut u32, smooth: Option<&mut bool>) {
    let button = crate::icons::button(ui, "quality", "Viewport quality", None, true).on_hover_text("Render resolution and ray steps of this view: lower them when it gets slow");
    egui::Popup::menu(&button).id(button.id.with("menu")).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(260.0);
        ui.visuals_mut().slider_trailing_fill = true;
        ui.label("Render resolution");
        let scales = [1.0, 0.5, 0.25];
        if let Some(i) = crate::props::segments(ui, &["Full", "Half", "Quarter"], scales.iter().position(|s| s == scale)) {
            *scale = scales[i];
        }
        ui.horizontal(|ui| {
            let label = ui.label("Max ray steps");
            ui.add(crate::numexpr::slider(steps, 32..=600).logarithmic(true)).labelled_by(label.id);
        });
        if let Some(smooth) = smooth {
            ui.checkbox(smooth, "Smooth edges").on_hover_text("Edges without stair steps: while you orbit, each frame is mixed with the one before; once the view stops, a few more frames with each ray moved within its pixel are averaged in (about 8 frames' work after each stop).");
        }
        ui.weak("Only this tab's view. The starting values are in Preferences > Performance.");
    });
}

/// The Mesh graph view's options: what is drawn over and on the surface. `has_uv` and `has_patches` say whether the mesh in
/// view has UVs and marks patches; the options that need them are greyed out without.
pub(crate) fn view_button(ui: &mut egui::Ui, view: &mut crate::meshworkspace::ViewOptions, has_uv: bool, has_patches: bool) {
    let button = crate::icons::button(ui, "tune", "Mesh view options", None, true).on_hover_text("What the mesh view draws: wireframe, the borders between patches and between UV islands, UV stretch, a checker pattern");
    egui::Popup::menu(&button).id(button.id.with("menu")).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(240.0);
        ui.checkbox(&mut view.wireframe, "Wireframe").on_hover_text("The mesh's edges over it. Quads show without their diagonals.");
        ui.add_enabled(has_patches, egui::Checkbox::new(&mut view.patch_borders, "Patch borders")).on_hover_text("Blue lines where one patch of a Quad Mesh (Shape patches) ends and the next begins. They stay through Subdivide and Displace.");
        ui.add_enabled(has_uv, egui::Checkbox::new(&mut view.uv_borders, "UV borders")).on_hover_text("Red lines where one UV island ends and the next begins: the seams of the unwrap. Needs a mesh with UVs (a Run, or the eye on an Auto UVs node).");
        ui.add_enabled(has_uv, egui::Checkbox::new(&mut view.stretch, "Stretch")).on_hover_text("Colours the surface and the UV layout by how much the UVs distort it: blue none, green a little, yellow some, red a lot (a triangle turned over is red too).");
        ui.add_enabled(has_uv, egui::Checkbox::new(&mut view.checkers, "Checkers")).on_hover_text("A checker pattern through the UVs: even squares mean even texel density, bent ones mean stretch.");
        ui.add_enabled_ui(has_uv && view.checkers, |ui| {
            ui.horizontal(|ui| {
                let label = ui.label("Checker size");
                ui.add(crate::numexpr::drag(&mut view.checker_size).range(2.0..=128.0).speed(0.25).suffix(" per UV")).labelled_by(label.id).on_hover_text("Squares across the 0 to 1 texture");
            });
        });
    });
}

/// A menu under `button` that its own button toggles and that stays open while a colour picker or a drop-down inside
/// it is in use (egui keeps one popup open at a time, so an ordinary popup menu closes when its colour picker opens).
/// A press on a panel or the canvas, a second click on the button, or Escape closes it.
pub(crate) fn sticky_menu(button: &egui::Response, content: impl FnOnce(&mut egui::Ui)) {
    let ctx = button.ctx.clone();
    let id = button.id.with("sticky menu");
    let mut open = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if button.clicked() {
        open = !open;
    } else if open {
        let pressed_at = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None });
        let on_a_panel = pressed_at.is_some_and(|pos| !button.rect.contains(pos) && ctx.layer_id_at(pos).is_none_or(|layer| layer.order < egui::Order::Foreground));
        if on_a_panel {
            open = false;
        }
    }
    if open {
        egui::Popup::menu(button).id(id).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::IgnoreClicks).show(content);
    }
    ctx.data_mut(|d| d.insert_temp(id, open));
}

#[cfg(test)]
mod tests {
    use eframe::egui;
    use egui::Role;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    /// egui's colour picker has a copy button drawn with an emoji the bundled fonts lack.
    fn harness() -> Harness<'static, crate::Preview> {
        Harness::builder().with_size(egui::vec2(500.0, 700.0)).allow_missing_glyphs().build_ui_state(|ui, pv: &mut crate::Preview| crate::props::look_button(ui, pv, true, None), crate::Preview::default())
    }

    #[test]
    fn the_look_menu_stays_open_while_a_colour_is_picked() {
        let mut h = harness();
        h.get_by_label("Material and lighting").click();
        h.run();
        assert!(h.query_by_label("Horizon").is_some(), "the menu opens");
        assert!(*h.state() == crate::Preview::default(), "showing the settings changes none of them");
        h.get_all_by_role(Role::ColorWell).last().unwrap().click();
        h.run();
        assert!(h.query_by_label("Horizon").is_some(), "the menu is still open with its colour picker");
        assert!(egui::Popup::is_any_open(&h.ctx), "the colour picker opened");
    }

    #[test]
    fn a_matcap_takes_the_place_of_the_material_and_comes_back_as_it_was() {
        let mut h = harness();
        h.get_by_label("Material and lighting").click();
        h.run();
        h.get_by_label("Matcap").click();
        h.run();
        assert_eq!(h.state().matcap, 1);
        assert!(h.query_by_label("Metallic").is_none() && h.query_by_label("Horizon").is_some(), "only the background is left of the lighting");
        h.get_by_label("Red Plastic").click();
        h.run();
        h.get_by_label("Lit material").click();
        h.run();
        assert_eq!(h.state().matcap, 0);
        h.get_by_label("Matcap").click();
        h.run();
        assert_eq!(h.state().matcap, 2);
    }

    #[test]
    fn the_look_button_closes_its_menu_again() {
        let mut h = harness();
        h.get_by_label("Material and lighting").click();
        h.run();
        h.get_by_label("Material and lighting").click();
        h.run();
        assert!(h.query_by_label("Horizon").is_none());
    }
}
