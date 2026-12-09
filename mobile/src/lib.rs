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
pub mod chunks;
pub mod gpu_sampler;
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
    resolution: usize,
    example: usize,
    /// Kinds of input seen at least once on the Input tab.
    seen: Vec<String>,
}

impl Spike {
    pub fn new(cc: &eframe::CreationContext) -> Spike {
        let mut app = Spike { tab: Tab::View, log: Vec::new(), view: None, error: None, resolution: 160, example: 0, seen: Vec::new() };
        if let Some(rs) = &cc.wgpu_render_state {
            app.open(rs, 0);
        }
        app
    }

    fn open(&mut self, rs: &egui_wgpu::RenderState, example: usize) {
        let (name, json) = viewport::EXAMPLES[example];
        self.example = example;
        match viewport::Viewport::new(rs, name, json, self.resolution) {
            Ok(v) => (self.view, self.error) = (Some(v), None),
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
        let ctx = ui.ctx().clone();
        screenshot_check(&ctx);
        if self.tab == Tab::Input {
            self.log_events(&ctx);
        }
        let rs = frame.wgpu_render_state().cloned();
        // Not opened yet (no renderer at start) or the renderer was made again since.
        let reopen = if self.view.is_some() { rs.as_ref().is_some_and(|rs| !viewport::Viewport::alive(rs)) } else { self.error.is_none() };
        if let Some(rs) = &rs && reopen {
            self.open(rs, self.example);
        }
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, Tab::View, "View");
                ui.selectable_value(&mut self.tab, Tab::Input, "Input");
                ui.separator();
                if self.tab == Tab::View && let Some(rs) = &rs {
                    for (i, (name, _)) in viewport::EXAMPLES.iter().enumerate() {
                        if ui.selectable_label(self.view.as_ref().is_some_and(|v| v.name == *name), *name).clicked() {
                            self.open(rs, i);
                        }
                    }
                    ui.separator();
                    for res in [64, 128, 160, 256, 384] {
                        if ui.selectable_value(&mut self.resolution, res, res.to_string()).clicked() && let Some(v) = &mut self.view {
                            v.resolution = res;
                            v.remesh(rs);
                        }
                    }
                }
            });
            if let Some(v) = &self.view && self.tab == Tab::View {
                ui.label(format!(
                    "{} chunks, {} triangles; samples {:.1} ms, nets {:.1} ms, upload {:.1} ms",
                    v.chunks, v.triangles, v.timing[0], v.timing[1], v.timing[2]
                ));
            }
        });
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::View => match (&mut self.view, &rs) {
                (Some(v), Some(rs)) => v.ui(ui, rs.target_format.is_srgb()),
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
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("geode"));
    // Android drops stderr: send panics to logcat (`adb logcat -s geode`).
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));
    let options = eframe::NativeOptions { android_app: Some(app), ..options() };
    eframe::run_native("Geode Mobile", options, Box::new(|cc| Ok(Box::new(Spike::new(cc))))).unwrap();
}
