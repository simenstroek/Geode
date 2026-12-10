//! The upright phone's layout ("Layout", Phone, in docs/android-plan.md): a one-row header, the view, a bottom sheet
//! with the shape tree and the inspector as two tabs, and the thumb bar along the bottom edge. Every panel is always
//! there with a size that does not follow its content, so a selection never moves the view (or changes widget ids)
//! under a drag.

use crate::{Spike, Tab, icons, panels};
use eframe::egui;
use eframe::egui_wgpu;
use panels::ROW;

/// Narrow and tall: the sizes are in points at the system's own scale.
pub fn is_upright(size: egui::Vec2) -> bool {
    size.x < 600.0 && size.y > size.x
}

/// What the bottom sheet shows; closed, only its row of tabs.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub enum Sheet {
    #[default]
    Closed,
    Shapes,
    Properties,
}

/// The view keeps at least this much height, whatever the sheet takes.
const MIN_VIEW: f32 = 60.0;

impl Spike {
    /// Files, the file's name and Save; the rest behind a menu.
    pub(crate) fn phone_header(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>, browse: &mut bool, new_file: &mut bool) {
        if self.tab == Tab::Input {
            if icons::text_tab(ui, "view_3d", "Back to the view", false).clicked() {
                self.tab = Tab::View;
            }
            return;
        }
        // The browser has the whole screen and its own Close button.
        if self.browser.open {
            if let Some(s) = &self.status {
                ui.label(s);
            }
            return;
        }
        let Some(rs) = rs else { return };
        ui.horizontal(|ui| {
            *browse = panels::icon_button(ui, "library", "Files", false, None).clicked();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let more = panels::icon_button(ui, "more", "More", false, None);
                egui::Popup::menu(&more).show(|ui| {
                    let item = |ui: &mut egui::Ui, icon, text| ui.add(egui::Button::image_and_text(icons::image(icon, 18.0, ui.visuals().text_color()), text).min_size(egui::vec2(180.0, ROW))).clicked();
                    *new_file = item(ui, "new", "New file");
                    if item(ui, "save_as", "Save as") {
                        self.save_as = Some(String::new());
                    }
                    for (text, ply) in [("Export OBJ", false), ("Export PLY (colours)", true)] {
                        if item(ui, "export", text) && let Some(v) = &self.view {
                            self.status = Some(v.export(&crate::browser::export_dir(), ply));
                        }
                    }
                    if item(ui, "play", "Bench") {
                        self.bench(rs);
                    }
                    if item(ui, "keyboard", "Input test") {
                        self.tab = Tab::Input;
                    }
                });
                let Some(v) = &self.view else { return };
                // Unsaved changes: the icon in the accent colour.
                let unsaved = v.doc.dirty.then(|| ui.visuals().selection.bg_fill);
                if panels::icon_button(ui, "save", "Save", false, unsaved).clicked() {
                    self.save();
                }
                let Some(v) = &mut self.view else { return };
                let bulb = panels::icon_button(ui, "lighting", "Render settings", false, None);
                crate::shading::menu(bulb, v);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&v.doc.name).strong()).truncate());
                });
            });
        });
    }

    /// The thumb bar and, above it, the sheet.
    pub(crate) fn phone_panels(&mut self, ui: &mut egui::Ui, rs: &egui_wgpu::RenderState) {
        let Some(v) = &mut self.view else { return };
        egui::Panel::bottom("phone thumb bar").show(ui, |ui| panels::thumb_row(ui, v, rs));
        // The soft keyboard covers the lower half and Android does not resize the window for it: while a field is typed
        // in, the sheet reaches up to the header, and the inspector scrolls the field to its top.
        let typing = ui.ctx().text_edit_focused();
        self.panels.typing = typing;
        let room = (ui.available_height() - MIN_VIEW).max(0.0);
        let strip = ROW + 8.0;
        let height = match self.sheet {
            Sheet::Closed => strip,
            _ if typing => room,
            _ => (ui.ctx().content_rect().height() * 0.5).min(room),
        };
        let frame = egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 4));
        egui::Panel::bottom("sheet").resizable(false).exact_size(height).frame(frame).show(ui, |ui| {
            let before = self.sheet;
            egui::Panel::top("sheet tabs").frame(egui::Frame::NONE).show_separator_line(false).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - ROW - 2.0 * ui.spacing().item_spacing.x) / 2.0;
                    let properties = v.selected_name().unwrap_or_else(|| "Layer and file".into());
                    for (tab, text) in [(Sheet::Shapes, "Shapes"), (Sheet::Properties, properties.as_str())] {
                        if ui.add_sized([width, ROW], egui::Button::selectable(self.sheet == tab, text).frame_when_inactive(true).truncate()).clicked() {
                            self.sheet = if self.sheet == tab { Sheet::Closed } else { tab };
                        }
                    }
                    let closed = self.sheet == Sheet::Closed;
                    if panels::icon_button(ui, if closed { "up" } else { "down" }, if closed { "Open the sheet" } else { "Close the sheet" }, false, None).clicked() {
                        self.sheet = match (closed, v.selected.is_some()) {
                            (false, _) => Sheet::Closed,
                            (true, true) => Sheet::Properties,
                            (true, false) => Sheet::Shapes,
                        };
                    }
                });
            });
            // The keyboard goes with the field that is no longer shown.
            if self.sheet != before {
                ui.ctx().memory_mut(|m| m.stop_text_input());
            }
            egui::CentralPanel::default().frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 4))).show(ui, |ui| match self.sheet {
                Sheet::Closed => {}
                Sheet::Shapes => self.panels.outliner(ui, v, rs),
                Sheet::Properties if v.selected.is_some() => self.panels.inspector(ui, v, rs),
                Sheet::Properties => self.panels.scene(ui, v, rs, &mut self.resolution, &mut self.power, &mut self.reference),
            });
        });
        // No slider is shown that could still be held.
        if self.sheet != Sheet::Properties || v.selected.is_none() {
            v.holding = false;
        }
    }

    /// Over the view: the camera buttons behind one button in its lower right corner, and what went wrong, if anything
    /// did (the status line's routine messages are left out).
    pub(crate) fn phone_overlays(&mut self, ctx: &egui::Context) {
        let Some(v) = &mut self.view else { return };
        if !v.rect.is_finite() || v.rect.height() < 2.0 * ROW {
            return;
        }
        let at = v.rect.right_bottom() - egui::vec2(8.0, 8.0);
        egui::Area::new(egui::Id::unique("camera button")).order(egui::Order::Foreground).fixed_pos(at).pivot(egui::Align2::RIGHT_BOTTOM).show(ctx, |ui| {
            let button = panels::icon_button(ui, "frame", "Camera", false, None);
            egui::Popup::menu(&button).show(|ui| panels::camera_buttons(ui, v));
        });
        let Some(status) = self.status.as_ref().filter(|s| !s.starts_with("saved") && !s.starts_with("autosaved")) else { return };
        let mut dismiss = false;
        let at = v.rect.left_bottom() + egui::vec2(8.0, -8.0);
        egui::Area::new(egui::Id::unique("phone status")).order(egui::Order::Foreground).fixed_pos(at).pivot(egui::Align2::LEFT_BOTTOM).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(v.rect.width() - ROW - 48.0);
                dismiss = ui.add(egui::Label::new(status).wrap().sense(egui::Sense::click())).on_hover_text("Tap to dismiss").clicked();
            });
        });
        if dismiss {
            self.status = None;
        }
    }
}
