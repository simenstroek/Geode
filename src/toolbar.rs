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
pub(crate) fn quality_button(ui: &mut egui::Ui, scale: &mut f32, steps: &mut u32) {
    let button = crate::icons::button(ui, "quality", "Viewport quality", None, true).on_hover_text("Render resolution and ray steps of this view: lower them when it gets slow");
    egui::Popup::menu(&button).id(button.id.with("menu")).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(260.0);
        ui.horizontal(|ui| {
            ui.label("Render resolution");
            for (value, name) in [(1.0, "Full"), (0.5, "Half"), (0.25, "Quarter")] {
                ui.selectable_value(scale, value, name);
            }
        });
        ui.horizontal(|ui| {
            let label = ui.label("Max ray steps");
            ui.add(egui::Slider::new(steps, 32..=600).logarithmic(true)).labelled_by(label.id);
        });
        ui.weak("Only this tab's view. The starting values are in Preferences > Performance.");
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
        Harness::builder().with_size(egui::vec2(500.0, 700.0)).allow_missing_glyphs().build_ui_state(|ui, pv: &mut crate::Preview| crate::props::look_button(ui, pv), crate::Preview::default())
    }

    #[test]
    fn the_look_menu_stays_open_while_a_colour_is_picked() {
        let mut h = harness();
        h.get_by_label("Material and lighting").click();
        h.run();
        assert!(h.query_by_label("sky top").is_some(), "the menu opens");
        h.get_all_by_role(Role::ColorWell).last().unwrap().click();
        h.run();
        assert!(h.query_by_label("sky top").is_some(), "the menu is still open with its colour picker");
        assert!(egui::Popup::is_any_open(&h.ctx), "the colour picker opened");
    }

    #[test]
    fn the_look_button_closes_its_menu_again() {
        let mut h = harness();
        h.get_by_label("Material and lighting").click();
        h.run();
        h.get_by_label("Material and lighting").click();
        h.run();
        assert!(h.query_by_label("sky top").is_none());
    }
}
