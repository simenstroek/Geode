//! Phase 2 spike: does egui on Android see pen hover, pressure, the side button and pen-vs-finger?
//! Shows every pointer/touch event it gets.

use eframe::egui;

// The desktop's model and file code, shared as is until the core crate split (phase 0).
#[path = "../../src/sdf_file.rs"]
pub mod sdf_file;
#[path = "../../src/sdf_model.rs"]
pub mod sdf_model;
pub mod chunks;
pub mod gpu_sampler;

#[derive(Default)]
pub struct Spike {
    log: Vec<String>,
}

impl eframe::App for Spike {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.input(|i| {
            for e in &i.raw.events {
                let line = match e {
                    egui::Event::PointerMoved(p) => format!("moved {:.0},{:.0} down={}", p.x, p.y, i.pointer.any_down()),
                    egui::Event::PointerButton { pos, button, pressed, .. } => {
                        format!("button {button:?} pressed={pressed} at {:.0},{:.0}", pos.x, pos.y)
                    }
                    egui::Event::Touch { device_id, id, phase, pos, force } => {
                        format!("touch dev={device_id:?} id={id:?} {phase:?} {:.0},{:.0} force={force:?}", pos.x, pos.y)
                    }
                    egui::Event::PointerGone => "pointer gone".into(),
                    egui::Event::MouseWheel { delta, .. } => format!("wheel {delta:?}"),
                    egui::Event::Zoom(z) => format!("zoom {z:.3}"),
                    _ => continue,
                };
                if self.log.last() != Some(&line) {
                    self.log.push(line);
                }
            }
        });
        let keep = 200;
        if self.log.len() > keep {
            self.log.drain(..self.log.len() - keep);
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Geode Mobile: input spike");
            ui.label("Hover, press and drag with the pen, press its button, then try fingers.");
            if ui.button("Clear").clicked() {
                self.log.clear();
            }
            if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
                ui.painter().circle_filled(p, 12.0, egui::Color32::from_rgb(255, 140, 0));
            }
            egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                for l in &self.log {
                    ui.monospace(l);
                }
            });
        });
        ctx.request_repaint();
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info));
    let options = eframe::NativeOptions { android_app: Some(app), ..Default::default() };
    eframe::run_native("Geode Mobile", options, Box::new(|_| Ok(Box::new(Spike::default())))).unwrap();
}
