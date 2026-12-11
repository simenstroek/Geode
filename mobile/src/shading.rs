//! How the view is lit: the desktop's lighting presets (`Lighting::PRESETS` in src/main.rs, which is in the desktop
//! binary and cannot be shared, so the numbers are repeated here) and a few matcaps. Never in a file.

use crate::{panels::ROW, viewport::Viewport};
use eframe::egui;

struct Light {
    name: &'static str,
    /// Degrees around the up axis, and above the horizon.
    azimuth: f32,
    elevation: f32,
    sun: f32,
    sun_color: [f32; 3],
    ambient: f32,
    /// The background's gradient, linear.
    sky_top: [f32; 3],
    sky_bottom: [f32; 3],
}

const LIGHTS: [Light; 4] = [
    Light { name: "Studio", azimuth: 49.6, elevation: 45.4, sun: 1.0, sun_color: [1.0; 3], ambient: 1.0, sky_top: [0.18, 0.19, 0.22], sky_bottom: [0.10, 0.10, 0.12] },
    Light { name: "Sunset", azimuth: 75.0, elevation: 10.0, sun: 1.6, sun_color: [1.0, 0.6, 0.35], ambient: 0.7, sky_top: [0.12, 0.14, 0.26], sky_bottom: [0.45, 0.25, 0.18] },
    Light { name: "Overcast", azimuth: 49.6, elevation: 70.0, sun: 0.35, sun_color: [0.9, 0.95, 1.0], ambient: 2.0, sky_top: [0.42, 0.44, 0.48], sky_bottom: [0.30, 0.31, 0.34] },
    Light { name: "Night", azimuth: 200.0, elevation: 35.0, sun: 0.45, sun_color: [0.55, 0.65, 1.0], ambient: 0.5, sky_top: [0.02, 0.03, 0.07], sky_bottom: [0.01, 0.01, 0.03] },
];

/// Name and picture (assets/matcaps/SOURCE.md says where from): a lit sphere filling a 512px square. In the order of
/// the texture layers viewport.wgsl reads.
pub const MATCAPS: [(&str, &[u8]); 8] = [
    ("Soft Clay", include_bytes!("../assets/matcaps/GeodeMatCap_SoftClay.png")),
    ("Red Plastic", include_bytes!("../assets/matcaps/GeodeMatCap_RedPlastic.png")),
    ("Wax", include_bytes!("../assets/matcaps/GeodeMatCap_Wax.png")),
    ("Skin", include_bytes!("../assets/matcaps/GeodeMatCap_Skin.png")),
    ("Cool Chrome", include_bytes!("../assets/matcaps/GeodeMatCap_CoolChrome.png")),
    ("Clear Metal", include_bytes!("../assets/matcaps/GeodeMatCap_ClearMetal.png")),
    ("Ghost", include_bytes!("../assets/matcaps/GeodeMatCap_Ghost.png")),
    ("Normals", include_bytes!("../assets/matcaps/GeodeMatCap_Normals.png")),
];

/// A choice is an index: the lights, then the matcaps.
pub const CHOICES: usize = LIGHTS.len() + MATCAPS.len();

pub fn name(choice: usize) -> &'static str {
    LIGHTS.get(choice).map_or_else(|| MATCAPS[(choice - LIGHTS.len()).min(MATCAPS.len() - 1)].0, |l| l.name)
}

/// The choice with this name, else Studio.
pub fn named(saved: &str) -> usize {
    (0..CHOICES).find(|&i| name(i) == saved).unwrap_or(0)
}

/// The shader's last three vectors: sun direction (w: sRGB target), sun colour and strength, then ambient and in `w`
/// the matcap's number (0: lit by the preset).
pub fn uniform(choice: usize, srgb: bool) -> [f32; 12] {
    let l = LIGHTS.get(choice).unwrap_or(&LIGHTS[0]);
    let (az, el) = (l.azimuth.to_radians(), l.elevation.to_radians());
    let matcap = (choice + 1).saturating_sub(LIGHTS.len()) as f32;
    let [r, g, b] = l.sun_color;
    [az.sin() * el.cos(), el.sin(), az.cos() * el.cos(), if srgb { 1.0 } else { 0.0 }, r, g, b, l.sun, l.ambient, 0.0, 0.0, matcap]
}

/// The preset's gradient behind the model; a matcap keeps the plain dark view.
pub fn paint_sky(painter: &egui::Painter, rect: egui::Rect, choice: usize) {
    let Some(l) = LIGHTS.get(choice) else { return };
    let shown = |c: [f32; 3]| {
        let [r, g, b] = c.map(|x| (x.powf(1.0 / 2.2) * 255.0) as u8);
        egui::Color32::from_rgb(r, g, b)
    };
    let mut mesh = egui::epaint::Mesh::default();
    let (top, bottom) = (shown(l.sky_top), shown(l.sky_bottom));
    for (p, c) in [(rect.left_top(), top), (rect.right_top(), top), (rect.right_bottom(), bottom), (rect.left_bottom(), bottom)] {
        mesh.colored_vertex(p, c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// The menu of the top bar's lightbulb, which stays open so the looks can be compared.
pub fn menu(button: egui::Response, v: &mut Viewport) {
    let button = button.on_hover_text("Lighting and matcaps");
    egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let before = (v.shading, v.effects);
        ui.label("Lighting");
        egui::Grid::new("lighting").spacing([4.0, 4.0]).show(ui, |ui| {
            for i in 0..LIGHTS.len() {
                if ui.add(egui::Button::selectable(v.shading == i, name(i)).frame_when_inactive(true).min_size(egui::vec2(96.0, ROW))).clicked() {
                    v.shading = i;
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        ui.label("Matcap");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding = egui::vec2(3.0, 3.0);
            for (i, (matcap, png)) in (LIGHTS.len()..).zip(MATCAPS) {
                // Rounded all the way: the corners around the sphere are cut off.
                let image = egui::Image::from_bytes(format!("bytes://matcap-{matcap}.png"), png).fit_to_exact_size(egui::Vec2::splat(40.0)).corner_radius(20);
                let button = ui.add(egui::Button::image(image).selected(v.shading == i).frame_when_inactive(true));
                button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name(i)));
                if button.on_hover_text(name(i)).clicked() {
                    v.shading = i;
                }
            }
        });
        // Switches of their own, over whichever look is chosen above.
        ui.separator();
        ui.spacing_mut().interact_size.y = ROW;
        ui.spacing_mut().icon_width = 22.0;
        ui.spacing_mut().icon_width_inner = 12.0;
        for (on, text, hint) in [(0, "Occlusion", "Darkens where surfaces are close together"), (1, "Curvature", "Lights up ridges and darkens creases")] {
            ui.checkbox(&mut v.effects[on], text).on_hover_text(hint);
        }
        if v.shading != before.0 {
            crate::files::save_shading(name(v.shading));
        }
        if v.effects != before.1 {
            crate::files::save_effects(v.effects);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_saved_by_name_and_matcaps_are_numbered_from_one() {
        for i in 0..CHOICES {
            assert_eq!(named(name(i)), i);
        }
        assert_eq!(named("gone"), 0);
        assert_eq!([0, 3, 4, 7].map(|i| uniform(i, false)[11]), [0.0, 0.0, 1.0, 4.0]);
    }
}
