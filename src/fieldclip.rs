//! Shift + right click on any number or text field copies its value; Shift + left click pastes it.
//!
//! One egui plugin covers every `DragValue`, `Slider` and `TextEdit`. While Shift is held it turns on
//! egui's AccessKit tree, which holds each field's value, and remembers the field under the pointer.
//! A Shift click on it is removed from the input (no drag, focus or context menu) and acts instead:
//! copy reads the remembered value, paste sends the field an AccessKit `SetValue` request, which the
//! widgets already apply as if it was typed (so ranges and clamping are theirs).
//! Not covered: custom-painted fields that are not egui widgets, and read-only text (no `SetValue`).
//! If a screen reader enables AccessKit itself, this plugin leaves it on.

use eframe::egui::{
    self, Color32, Event, Id, Modifiers, PointerButton, Pos2, RawInput, accesskit,
    plugin::Plugin,
};

struct Field {
    id: Id,
    text: String,
    numeric: bool,
}

#[derive(Default)]
pub struct FieldClip {
    /// The field under the pointer as of the last frame, kept only while Shift is held.
    field: Option<Field>,
    /// App clipboard (the system clipboard is write-only for egui).
    clip: Option<String>,
    /// Buttons whose press was swallowed, so their release is swallowed too (Primary, Secondary).
    swallowed: [bool; 2],
    shift: bool,
    we_enabled: bool,
    external: bool,
    to_copy: Option<String>,
    toast: Option<(String, f64, Pos2)>,
}

pub fn install(ctx: &egui::Context) {
    ctx.add_plugin(FieldClip::default());
}

fn number_text(v: f64) -> String {
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl Plugin for FieldClip {
    fn debug_name(&self) -> &'static str {
        "FieldClip"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut RawInput) {
        for e in &input.events {
            if let Event::ModifiersChanged(m) = e {
                self.shift = m.shift;
            }
        }
        if !self.external {
            let shift = self.shift;
            if shift != self.we_enabled {
                if shift { ctx.enable_accesskit() } else { ctx.disable_accesskit() }
                self.we_enabled = shift;
            }
        }
        let mut inject = Vec::new();
        let mut toast = None;
        input.events.retain(|e| {
            let Event::PointerButton { pos, button, pressed, modifiers } = e else { return true };
            let slot = match button {
                PointerButton::Primary => 0,
                PointerButton::Secondary => 1,
                _ => return true,
            };
            if !*pressed {
                return !std::mem::take(&mut self.swallowed[slot]);
            }
            let (true, Some(field)) = (self.shift || modifiers.shift, &self.field) else { return true };
            self.swallowed[slot] = true;
            if slot == 1 {
                self.to_copy = Some(field.text.clone());
                self.clip = Some(field.text.clone());
                toast = Some((format!("Copied {}", field.text), *pos));
            } else if let Some(clip) = &self.clip {
                let request = |data| Event::AccessKitActionRequest(accesskit::ActionRequest {
                    action: accesskit::Action::SetValue,
                    target_tree: accesskit::TreeId::ROOT,
                    target_node: field.id.accesskit_id(),
                    data: Some(data),
                });
                if field.numeric {
                    if let Ok(v) = clip.trim().parse::<f64>() {
                        inject.push(request(accesskit::ActionData::NumericValue(v)));
                        toast = Some(("Pasted".into(), *pos));
                    }
                } else {
                    inject.push(request(accesskit::ActionData::Value(clip.as_str().into())));
                    toast = Some(("Pasted".into(), *pos));
                }
            }
            false
        });
        input.events.extend(inject);
        if let Some((msg, pos)) = toast {
            self.toast = Some((msg, input.time.unwrap_or(0.0) + 1.2, pos));
        }
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.we_enabled && ctx.has_accesskit_node(egui::accesskit_root_id()) {
            self.external = true;
        }
        if let Some(text) = self.to_copy.take() {
            ctx.copy_text(text);
        }
        self.field = None;
        if ctx.input(|i| i.modifiers.matches_logically(Modifiers::SHIFT)) {
            let hovered = ctx.interaction_snapshot(|s| s.hovered.clone());
            self.field = hovered.into_iter().find_map(|id| {
                if !ctx.has_accesskit_node(id) {
                    return None;
                }
                ctx.accesskit_node_builder(id, |n| {
                    if let Some(v) = n.numeric_value() {
                        Some(Field { id, text: number_text(v), numeric: true })
                    } else if matches!(n.role(), accesskit::Role::TextInput | accesskit::Role::MultilineTextInput) {
                        Some(Field { id, text: n.value().unwrap_or_default().to_string(), numeric: false })
                    } else {
                        None
                    }
                })
                .flatten()
            });
        }
        if let Some((msg, until, pos)) = &self.toast {
            let now = ctx.input(|i| i.time);
            if now >= *until {
                self.toast = None;
            } else {
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::NULL.with("fieldclip_toast")));
                let galley = painter.layout_no_wrap(msg.clone(), egui::FontId::proportional(13.0), Color32::WHITE);
                let rect = egui::Rect::from_min_size(*pos + egui::vec2(12.0, 16.0), galley.size()).expand(4.0);
                painter.rect_filled(rect, 4.0, Color32::from_black_alpha(220));
                painter.galley(rect.min + egui::vec2(4.0, 4.0), galley, Color32::WHITE);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn shift_click(h: &mut Harness<'_, impl Sized>, p: Pos2, button: PointerButton) {
        h.event(Event::PointerMoved(p));
        h.run();
        h.event(Event::PointerButton { pos: p, button, pressed: true, modifiers: Modifiers::SHIFT });
        h.event(Event::PointerButton { pos: p, button, pressed: false, modifiers: Modifiers::SHIFT });
        h.run();
    }

    #[test]
    fn shift_clicks_move_text_between_text_fields() {
        let mut h = Harness::builder().with_accessibility_check(false).with_size(egui::Vec2::new(300.0, 200.0)).build_ui_state(
            |ui, v: &mut (String, String)| {
                install(ui.ctx());
                ui.text_edit_singleline(&mut v.0);
                ui.text_edit_singleline(&mut v.1);
            },
            ("alpha".to_string(), "beta".to_string()),
        );
        h.run();
        let edits: Vec<_> = h.query_all_by_role(egui::accesskit::Role::TextInput).map(|n| n.rect().center()).collect();
        assert_eq!(edits.len(), 2);
        h.event(Event::ModifiersChanged(Modifiers::SHIFT));
        h.run();
        shift_click(&mut h, edits[0], PointerButton::Secondary);
        shift_click(&mut h, edits[1], PointerButton::Primary);
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run();
        assert_eq!(h.state(), &("alpha".to_string(), "alpha".to_string()));
    }

    /// The plugin acts only over a value field: Shift+click on a plain clickable (a node, an outliner row) reaches it.
    #[test]
    fn shift_click_off_a_field_is_left_alone() {
        let mut h = Harness::builder().with_accessibility_check(false).with_size(egui::Vec2::new(300.0, 200.0)).build_ui_state(
            |ui, v: &mut (u32, f32)| {
                install(ui.ctx());
                if ui.button("row").clicked() { v.0 += 1; }
                ui.add(egui::DragValue::new(&mut v.1));
            },
            (0, 0.0),
        );
        h.run();
        let row = h.get_by_label("row").rect().center();
        h.event(Event::ModifiersChanged(Modifiers::SHIFT));
        h.run();
        shift_click(&mut h, row, PointerButton::Primary);
        assert_eq!(h.state().0, 1);
    }

    #[test]
    fn shift_right_click_copies_and_shift_left_click_pastes() {
        let mut h = Harness::builder().with_accessibility_check(false).with_size(egui::Vec2::new(300.0, 200.0)).build_ui_state(
            |ui, v: &mut (f32, f32, String)| {
                install(ui.ctx());
                ui.add(egui::DragValue::new(&mut v.0).range(0.0..=10.0));
                ui.add(egui::DragValue::new(&mut v.1).range(0.0..=1.0));
                ui.text_edit_singleline(&mut v.2);
            },
            (2.5f32, 0.5f32, "hi".to_string()),
        );
        h.run();
        let drags: Vec<_> = h.query_all_by_role(egui::accesskit::Role::SpinButton).map(|n| n.rect().center()).collect();
        assert_eq!(drags.len(), 2);
        let (a, b) = (drags[0], drags[1]);
        let click = |h: &mut Harness<_>, p: Pos2, button| {
            h.event(Event::PointerMoved(p));
            h.run();
            h.event(Event::PointerButton { pos: p, button, pressed: true, modifiers: Modifiers::SHIFT });
            h.event(Event::PointerButton { pos: p, button, pressed: false, modifiers: Modifiers::SHIFT });
            h.run();
        };
        h.event(Event::ModifiersChanged(Modifiers::SHIFT));
        h.run();
        click(&mut h, a, PointerButton::Secondary);
        click(&mut h, b, PointerButton::Primary);
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run();
        let v = h.state();
        assert_eq!(v.1, 1.0, "2.5 pasted into a 0..=1 field is clamped");
        assert_eq!(v.0, 2.5, "the copied field is unchanged");
    }
}
