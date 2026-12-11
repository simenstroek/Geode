//! Matcaps for the 3D views (the same as the mobile app's): a material and its lighting as the picture of a lit sphere, looked
//! up by the normal as the camera sees it, so the light turns with the view. Viewport only, never exported.
//! `assets/matcaps/SOURCE.md` says where the pictures come from.

use eframe::wgpu;
use std::sync::OnceLock;

/// Name and picture, in the order of the texture's layers; `Shading` numbers them from 1 (0: no matcap).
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

/// The pictures' side, in pixels.
pub const SIZE: u32 = 512;

/// Each picture as RGBA, `SIZE` square (display colours, as the files have them).
fn pixels() -> &'static [Vec<u8>] {
    static DECODED: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    DECODED.get_or_init(|| {
        MATCAPS
            .iter()
            .map(|(_, png)| image::load_from_memory(png).expect("a bundled matcap").resize_exact(SIZE, SIZE, image::imageops::FilterType::Triangle).to_rgba8().into_raw())
            .collect()
    })
}

/// The matcap with this name (any case): its number, from 1.
pub fn named(name: &str) -> Option<usize> {
    MATCAPS.iter().position(|(n, _)| n.eq_ignore_ascii_case(name)).map(|i| i + 1)
}

/// The colour of matcap `number` (from 1) for a normal seen as `(x, y)` in the camera's frame (x right, y up), each -1
/// to 1: display colour, 0 to 1, bilinear.
pub fn sample(number: usize, x: f32, y: f32) -> [f32; 3] {
    let picture = &pixels()[(number.max(1) - 1).min(MATCAPS.len() - 1)];
    // A hair inside the sphere's edge, as the shaders read it.
    let u = ((0.5 + 0.495 * x) * SIZE as f32 - 0.5).clamp(0.0, SIZE as f32 - 1.0);
    let v = ((0.5 - 0.495 * y) * SIZE as f32 - 0.5).clamp(0.0, SIZE as f32 - 1.0);
    let (x0, y0) = (u.floor() as usize, v.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(SIZE as usize - 1), (y0 + 1).min(SIZE as usize - 1));
    let (fx, fy) = (u - x0 as f32, v - y0 as f32);
    let at = |x: usize, y: usize, c: usize| picture[(y * SIZE as usize + x) * 4 + c] as f32 / 255.0;
    std::array::from_fn(|c| {
        let top = at(x0, y0, c) + (at(x1, y0, c) - at(x0, y0, c)) * fx;
        let bottom = at(x0, y1, c) + (at(x1, y1, c) - at(x0, y1, c)) * fx;
        top + (bottom - top) * fy
    })
}

/// The matcaps as a 2D array texture (one layer each, display colours in a plain RGBA8 format, so a sample is the
/// colour to show), with its view; fill it with `upload`.
pub fn texture(device: &wgpu::Device) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("matcaps"),
        size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: MATCAPS.len() as u32 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
    (texture, view)
}

/// Writes the pictures into a texture made by `texture`.
pub fn upload(queue: &wgpu::Queue, texture: &wgpu::Texture) {
    for (layer, rgba) in pixels().iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 }, aspect: wgpu::TextureAspect::All },
            rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SIZE * 4), rows_per_image: Some(SIZE) },
            wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
        );
    }
}

/// The bind group layout entries of the texture (`binding`) and its filtering sampler (`binding + 1`).
pub fn layout_entries(binding: u32) -> [wgpu::BindGroupLayoutEntry; 2] {
    [
        wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
            count: None,
        },
        wgpu::BindGroupLayoutEntry { binding: binding + 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
    ]
}

/// A linear, clamped sampler for the matcaps.
pub fn sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor { label: Some("matcaps"), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() })
}

/// The WGSL lookup both views use: matcap `number` (from 1) for the normal seen as `seen` (x right, y up).
pub const WGSL: &str = "
fn matcap_colour(number: f32, seen: vec2f) -> vec3f {
    let at = vec2f(0.5, 0.5) + seen * vec2f(0.495, -0.495);
    return textureSampleLevel(matcaps, matcap_sampler, at, i32(number + 0.5) - 1, 0.0).rgb;
}
";

/// The menu row of matcap buttons: Off, then each sphere. `chosen` is the number (0: off).
pub fn picker(ui: &mut eframe::egui::Ui, chosen: &mut usize) {
    use eframe::egui;
    egui_extras::install_image_loaders(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if ui.add(egui::Button::selectable(*chosen == 0, "Off").min_size(egui::vec2(40.0, 40.0))).on_hover_text("Lit by the lighting below").clicked() {
            *chosen = 0;
        }
        ui.spacing_mut().button_padding = egui::vec2(3.0, 3.0);
        for (i, (name, png)) in MATCAPS.iter().enumerate() {
            // Rounded all the way: the corners around the sphere are cut off.
            let image = egui::Image::from_bytes(format!("bytes://matcap-{name}.png"), *png).fit_to_exact_size(egui::Vec2::splat(34.0)).corner_radius(17);
            let button = ui.add(egui::Button::image(image).selected(*chosen == i + 1).frame_when_inactive(true));
            button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, *name));
            if button.on_hover_text(*name).clicked() {
                *chosen = i + 1;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matcaps_decode_and_are_read_by_the_normal() {
        assert!(pixels().iter().all(|p| p.len() == (SIZE * SIZE * 4) as usize));
        assert_eq!(named("red plastic"), Some(2));
        assert_eq!(named("gone"), None);
        // The Normals matcap: a normal pointing right is redder than one pointing left, one pointing up greener than down.
        let n = named("Normals").unwrap();
        let (right, left, up, down) = (sample(n, 0.9, 0.0), sample(n, -0.9, 0.0), sample(n, 0.0, 0.9), sample(n, 0.0, -0.9));
        assert!(right[0] > left[0] + 0.3 && up[1] > down[1] + 0.3, "{right:?} {left:?} {up:?} {down:?}");
    }

    /// The menu's buttons show the PNGs through egui's loaders (without its "image" feature they were red dots).
    #[test]
    fn the_picker_can_load_its_pictures() {
        let ctx = eframe::egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let (name, png) = MATCAPS[0];
        let uri = format!("bytes://matcap-{name}.png");
        ctx.include_bytes(uri.clone(), png);
        let mut result = ctx.try_load_image(&uri, Default::default());
        for _ in 0..200 {
            if !matches!(result, Ok(eframe::egui::load::ImagePoll::Pending { .. })) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            result = ctx.try_load_image(&uri, Default::default());
        }
        assert!(matches!(result, Ok(eframe::egui::load::ImagePoll::Ready { .. })), "{:?}", result.err());
    }
}
