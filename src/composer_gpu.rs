//! The SDF Composer's GPU viewport: the flattened shape tree (`sdf_model::GpuScene`) goes into two storage buffers and
//! `composer_view.wgsl` interprets it, so changing a value never rebuilds a pipeline. The finished picture is drawn
//! straight into egui's pass for the viewport's rectangle (`paint`: a blit of `pictures[current]`).
//!
//! # How the view draws a frame (`ComposerGpu::render`)
//!
//! Targets: two `pictures` (colour; distance = Rgba32F: distance along the ray, 0.4 x shadow, octahedral normal; surface
//! = Rgba16F: albedo/tint, alpha the tint/patch flag, +-2 for "re-light with the field's normal"), drawn in turn so the
//! one not being drawn is "the frame before"; a G-buffer (Rgba32F distance + gradient, R8 mesh flag) the march writes
//! and the lighting pass reads; a half-size `quarter` set (colour, distance, surface); raster targets (colour, normal,
//! distance, depth) for meshes; a coarse target (one R32F start distance per 8 px tile); two half-size occlusion targets.
//!
//! Passes, in order (skipped ones in brackets):
//! 1. [raster] Layers drawn as meshes and an opaque reference model rasterise into the raster targets with a depth test
//!    (`composer_reference.wgsl`). A see-through reference only clears them here (its depth pass comes later).
//! 2. First pass (`fs_coarse`): one ray per tile, stopped after a step cap at a safe start; the march begins there.
//! 3. March (`fs_march`; `fs_march_quarter` into the G-buffer's top-left quarter): marches to the field or the raster
//!    distance and writes distance and gradient plus the mesh flag. Lighting (`fs_light`, `fs_light_quarter`): reads the
//!    G-buffer (and the raster targets for mesh pixels), computes colour, field shadows and `light()` (lighting or
//!    matcap) into the picture's colour/distance/surface. Colour and shading stay out of the march shader on purpose
//!    (registers decide its speed).
//! 4. [quarter frames] `fs_resolve`: every pixel takes the frame before reprojected through its distance (agreement and
//!    on-surface checks), else the quarter frame's marched pixel, else a neighbour; re-lit for the current view.
//!    `fs_refine` (after a copy of the distances into the G-buffer) re-lights rim/crease pixels with the field's normal.
//! 5. [ambient occlusion or curvature] `composer_post.wgsl` on the finished picture: `fs_occlusion` and `fs_blur` (half
//!    size, from the picture's distance + normal: SSAO for marched shapes, meshes and the reference alike) and
//!    `fs_composite` (depth-aware upsample of the occlusion x screen-space curvature, blended into the colour).
//! 6. [quarter frames, Smooth edges on, no see-through reference] `fs_taa`: the frame before's colour at the reprojected
//!    point, clamped to the 3x3 around, mixed into this frame's colour (distances and surfaces stay exact).
//! 7. [see-through reference] Drawn forward over the picture: a depth pass, then `fs_forward` lit by the view's own
//!    `light` where it is nearer than the picture's distance. No SSAO, curvature or TAA on it.
//! 8. [still] `composer average`: the picture's colour blended with the jittered whole frame at 1 / n.
//!
//! Paths: *still* - the first change draws a whole frame (1, 2, 3, 5, 7); an unchanged view returns early. *Orbit* - only
//! the camera changed (same `history` key): a quarter frame (1, 2, 3 quarter, 4, 5, 6, 7) marching a quarter of the
//! pixels in turn, exact after 4 frames, then up to 7 jittered whole frames are averaged (8; `SAMPLES`, Smooth edges) and
//! the picture is kept. *Drag* (`fast`, the scene changes every frame, so there is no frame before): the quarter march
//! and lighting, then `fs_upsample` at full size instead of the resolve, no `fs_refine`; the quarter frames after the drag
//! make it exact. *Smoothing* - Smooth edges: averaging when still, TAA while moving. A library thumbnail (`capturing`)
//! always takes a whole frame and starts no averaging.

use crate::composer_reference::ReferenceMesh;
use crate::composer_render::Camera;
use crate::sdf_model::{GPU_SHAPE_STRIDE, GpuScene};
use eframe::{egui, egui_wgpu, wgpu};
use std::sync::Arc;

/// The interpreter's WGSL, shared with the Load SDF node.
pub const SDF_LIBRARY: &str = include_str!("composer_sdf_lib.wgsl");

pub const MAX_SHAPES: usize = 1024;
pub const MAX_OPS: usize = 4096;
/// Points the test entry point can evaluate in one go.
pub const MAX_TEST_POINTS: usize = 8192;

pub const DEFAULT_STEPS: u32 = 260;
/// The curvature's amount a view starts with (`Uniforms::with_curvature`).
pub const CURVATURE: f32 = 0.125;
/// The ambient occlusion's amount a view starts with (`Uniforms::with_occlusion`).
pub const OCCLUSION: f32 = 0.5;
/// The registers of the interpreter's value stack (`STACK_DEPTH` in composer_sdf_lib.wgsl); a deeper scene uses an array.
const STACK_DEPTH: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Uniforms {
    eye: [f32; 4],
    forward: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    params: [f32; 4],
    counts: [u32; 4],
    box_lo: [f32; 4],
    box_hi: [f32; 4],
    settings: [f32; 4],
    /// The viewport look (`crate::Shading`): sun, sky and material.
    lighting: [[f32; 4]; 4],
    look: [[f32; 4]; 2],
    /// Set by `render`: the picture's size in pixels, then how far apart (per unit of distance along a ray) the rays of
    /// one first-pass tile get, 0.
    frame: [f32; 4],
    /// Set by `render` for a quarter frame: the camera of the frame before (`previous` in composer_view.wgsl).
    previous: [[f32; 4]; 4],
    /// Set by `render`: 1 when layers drawn as meshes are in the layer targets; then the curvature's amount
    /// (`with_curvature`); then where in its pixel each ray goes (a still view's jittered frames, else 0).
    meshes: [f32; 4],
    /// The grid behind the shapes (`with_grid`): minor spacing, major spacing, 1 to draw it, 0.
    grid: [f32; 4],
}

fn light_direction(forward: [f64; 3], right: [f64; 3], up: [f64; 3]) -> [f32; 4] {
    let l = [
        -forward[0] * 0.6 - right[0] * 0.5 + up[0] * 0.7,
        -forward[1] * 0.6 - right[1] * 0.5 + up[1] * 0.7,
        -forward[2] * 0.6 - right[2] * 0.5 + up[2] * 0.7,
    ];
    let length = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt().max(1e-9);
    [(l[0] / length) as f32, (l[1] / length) as f32, (l[2] / length) as f32, 0.0]
}

impl Uniforms {
    /// Whether the shapes are drawn in their own colours (else all grey).
    pub fn with_colors(mut self, on: bool) -> Uniforms {
        self.counts[3] = on as u32;
        self
    }

    /// Whether each patch of the surface is drawn in a colour of its own, over `with_colors`.
    pub fn with_patches(mut self, on: bool) -> Uniforms {
        if on {
            self.counts[3] = 2;
        }
        self
    }

    /// The viewport's Material and Lighting settings (else the defaults).
    pub fn with_shading(mut self, shading: crate::Shading) -> Uniforms {
        (self.lighting, self.look) = (shading.light, shading.look);
        self
    }

    /// These uniforms with the camera left out: what a camera move leaves as it is.
    pub fn without_camera(&self) -> Uniforms {
        let mut out = *self;
        (out.eye, out.forward, out.right, out.up) = ([0.0; 4], [0.0; 4], [0.0; 4], [0.0; 4]);
        (out.params[0], out.params[1], out.params[2], out.frame[2]) = (0.0, 0.0, 0.0, 0.0);
        out
    }

    /// The grid behind the shapes, `(minor, major)` spacing in world units; `None` draws none.
    pub fn with_grid(mut self, spacing: Option<(f64, f64)>) -> Uniforms {
        self.grid = match spacing {
            Some((minor, major)) => [minor.max(1e-6) as f32, major.max(1e-6) as f32, 1.0, 0.0],
            None => [0.0; 4],
        };
        self
    }

    /// How much ambient occlusion darkens the surface, 0 (none) to 1 (screen-space, composer_post.wgsl).
    pub fn with_occlusion(mut self, amount: f32) -> Uniforms {
        self.box_hi[3] = amount.clamp(0.0, 1.0);
        self
    }

    /// How much ridges lighten and creases darken (composer_post.wgsl; 0, the default: not at all).
    pub fn with_curvature(mut self, amount: f32) -> Uniforms {
        self.meshes[1] = amount.max(0.0);
        self
    }

    /// Smooth edges (on unless switched off): a still picture averages jittered frames, and while the camera moves the
    /// frame before is mixed in (temporal antialiasing).
    pub fn with_smoothing(mut self, on: bool) -> Uniforms {
        self.settings[2] = if on { 1.0 } else { 0.0 };
        self
    }

    /// The most steps a ray may take before it counts as a miss.
    pub fn with_steps(mut self, steps: u32) -> Uniforms {
        self.settings[0] = steps as f32;
        self
    }

    pub fn new(camera: &Camera, aspect: f32, scene: &GpuScene, show_selection: bool) -> Uniforms {
        let (forward, right, up) = camera.basis();
        let eye = camera.eye();
        let f = |v: [f64; 3]| [v[0] as f32, v[1] as f32, v[2] as f32, 0.0];
        // The scene's box, grown a little: smooth blends reach past the shapes' own extents. No box: nothing is drawn.
        let (box_lo, box_hi) = match scene.bounds {
            Some((lo, hi)) => {
                let grow = [0, 1, 2].map(|a| (hi[a] - lo[a]) * 0.08 + 0.05);
                ([0, 1, 2].map(|a| (lo[a] - grow[a]) as f32), [0, 1, 2].map(|a| (hi[a] + grow[a]) as f32))
            }
            None => ([1.0; 3], [-1.0; 3]),
        };
        // The march's culling margin (see `cull_margin` in composer_view.wgsl): a little over the hit threshold.
        let diagonal = (0..3).map(|a| (box_hi[a] - box_lo[a]).powi(2)).sum::<f32>().sqrt();
        Uniforms {
            // The fourth value says the stack is deeper than the registers `map` keeps it in.
            box_lo: [box_lo[0], box_lo[1], box_lo[2], if scene.stack_depth() > STACK_DEPTH { 1.0 } else { 0.0 }],
            // The fourth value: the ambient occlusion's amount (`with_occlusion`).
            box_hi: [box_hi[0], box_hi[1], box_hi[2], OCCLUSION],
            eye: f(eye),
            forward: f(forward),
            right: f(right),
            up: f(up),
            params: [aspect, camera.half_tan() as f32, (camera.eye_distance() + camera.distance * 2.0 + 60.0) as f32, if show_selection { 1.0 } else { 0.0 }],
            counts: [scene.ops.len() as u32, scene.shape_count as u32, 0, 0],
            // The third value: 1 to smooth a still picture's edges (`with_smoothing`).
            settings: [DEFAULT_STEPS as f32, 1.0, 1.0, if diagonal > 0.0 { 0.0025 * diagonal + 0.0008 } else { 0.0 }],
            lighting: crate::Lighting::default().pack(),
            look: [[0.8, 0.78, 0.74, 0.0], [0.5, 0.0, 0.0, 0.0]],
            frame: [0.0; 4],
            previous: [[0.0; 4]; 4],
            meshes: [0.0; 4],
            grid: [0.0; 4],
        }
    }
}

/// What the reference model's vertex shader needs: the camera and the model matrix.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ReferenceUniforms {
    eye: [f32; 4],
    forward: [f32; 4],
    right: [f32; 4],
    up: [f32; 4],
    light: [f32; 4],
    params: [f32; 4],
    rows: [[f32; 4]; 3],
}

impl ReferenceUniforms {
    pub fn new(camera: &Camera, aspect: f32, model: [[f64; 4]; 3]) -> ReferenceUniforms {
        let (forward, right, up) = camera.basis();
        let f = |v: [f64; 3]| [v[0] as f32, v[1] as f32, v[2] as f32, 0.0];
        ReferenceUniforms {
            eye: f(camera.eye()),
            forward: f(forward),
            right: f(right),
            up: f(up),
            light: light_direction(forward, right, up),
            params: [aspect, camera.half_tan() as f32, (0.05 * camera.eye_distance() / camera.distance) as f32, (camera.eye_distance() + camera.distance * 3.0 + 200.0) as f32],
            rows: model.map(|r| [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32]),
        }
    }
}

/// The layers drawn as meshes this frame (`composer_layer_mesh`), and the camera (an identity model: the meshes are in
/// the file's coordinates).
pub struct LayerDraw {
    pub meshes: Vec<Arc<crate::composer_layer_mesh::LayerMesh>>,
    pub uniforms: ReferenceUniforms,
}

/// A reference model to draw this frame.
pub struct ReferenceDraw {
    pub mesh: Arc<ReferenceMesh>,
    pub uniforms: ReferenceUniforms,
    pub opacity: f32,
}

const RASTER_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const COARSE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// The raster targets (layer meshes and an opaque reference, `fs_gbuffer` in composer_reference.wgsl): colour (alpha says
/// which), normal, distance from the eye. Full size also during quarter frames, whose lighting reads them at its pixels.
const RASTER_FORMATS: [wgpu::TextureFormat; 3] = [wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Rgba16Float, wgpu::TextureFormat::R32Float];
/// Distance along the ray, then how many frames ago the pixel was marched.
const DISTANCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;
/// Each picture pixel's surface (albedo, occlusion), so a pixel taken from the frame before is lit for the view now.
const SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The G-buffer (fs_march to fs_light): distance and gradient; 1 on a layer mesh.
const GBUFFER_FORMATS: [wgpu::TextureFormat; 2] = [wgpu::TextureFormat::Rgba32Float, wgpu::TextureFormat::R8Unorm];
/// The screen-space occlusion, half size (composer_post.wgsl): occlusion, then the distance it was measured at.
const OCCLUSION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
/// The first pass's square of pixels per ray (`TILE` in composer_view.wgsl).
const TILE: u32 = 8;
/// Frames averaged into a still picture: the exact one, then jittered ones (antialiased edges; `render`).
const SAMPLES: u32 = 8;

/// Where in its pixel the rays of a still view's `n`th averaged frame go (0: the middle), from -0.5 to 0.5: Halton (2, 3).
fn jitter(n: u32) -> [f32; 2] {
    let halton = |mut i: u32, base: u32| {
        let (mut f, mut r) = (1.0, 0.0);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    };
    if n == 0 { [0.0; 2] } else { [halton(n, 2) - 0.5, halton(n, 3) - 0.5] }
}

/// The off-screen pictures of one frame size: the composition (two, the last frame and the one before, each a colour and
/// the distance along each ray), a quarter frame, the G-buffer, the first pass's start distances, and the raster targets.
struct Targets {
    size: [u32; 2],
    /// Colour texture, its view and the distance view, for frames drawn in turn.
    pictures: [(wgpu::Texture, wgpu::TextureView, wgpu::TextureView, wgpu::TextureView, wgpu::Texture); 2],
    quarter: (wgpu::TextureView, wgpu::TextureView, wgpu::TextureView),
    gbuffer: [wgpu::TextureView; 2],
    /// The G-buffer's distance target (fs_refine reads a copy of the picture's distances from it).
    gbuffer_texture: wgpu::Texture,
    with_raster: bool,
    /// The raster targets' colour, normal, distance and depth (1x1 with nothing rasterised).
    layers: [wgpu::TextureView; 4],
    coarse: wgpu::TextureView,
    /// Bind groups: for the first pass (a stand-in for `coarse`, which it writes); for drawing into `pictures[i]` (the
    /// other one is the frame before); for the resolve pass into `pictures[i]`; and showing `pictures[i]`.
    coarse_group: wgpu::BindGroup,
    groups: [wgpu::BindGroup; 2],
    /// The lighting pass into `pictures[i]`, reading the G-buffer.
    light_groups: [wgpu::BindGroup; 2],
    resolve_groups: [wgpu::BindGroup; 2],
    refine_groups: [wgpu::BindGroup; 2],
    forward_groups: [wgpu::BindGroup; 2],
    blit_groups: [wgpu::BindGroup; 2],
    /// The screen-space effects over `pictures[i]`: the occlusion and the same blurred (half size), and the passes:
    /// occlusion, blur, composite.
    occlusion: [wgpu::TextureView; 2],
    post_groups: [[wgpu::BindGroup; 3]; 2],
    /// A copy of a moving frame's finished colour (fs_taa reads it and writes the picture), and fs_taa's groups into
    /// `pictures[i]` (the frame before as history).
    taa_input: wgpu::Texture,
    taa_groups: [wgpu::BindGroup; 2],
}

/// The buffers every frame's bind group points at.
struct Buffers {
    uniforms: wgpu::Buffer,
    shapes: wgpu::Buffer,
    ops: wgpu::Buffer,
    points: wgpu::Buffer,
    /// The matcaps (`crate::matcap`), written on the first render.
    matcaps: (wgpu::Texture, wgpu::TextureView),
    matcaps_written: std::sync::atomic::AtomicBool,
}

pub struct ComposerGpu {
    format: wgpu::TextureFormat,
    /// A whole frame: the march into the G-buffer, then the lighting pass into the picture.
    march_pipeline: wgpu::RenderPipeline,
    light_pipeline: wgpu::RenderPipeline,
    /// Temporal sampling while the camera moves: a quarter frame marches one pixel of each 2x2 square (a different one
    /// each frame), and the resolve pass fills the rest from the frame before, moved to the new view.
    /// Its march and lighting passes (the march into the G-buffer's top left quarter).
    quarter_pipeline: (wgpu::RenderPipeline, wgpu::RenderPipeline),
    resolve_pipeline: wgpu::RenderPipeline,
    /// A whole picture from a quarter frame alone, while the scene changes every frame (`fast`).
    upsample_pipeline: wgpu::RenderPipeline,
    /// After the resolve: rims and creases it took from the frame before, with the field's own normal.
    refine_pipeline: wgpu::RenderPipeline,
    /// The first pass: one ray per `TILE` square of pixels, as wide as the square, marched to where the square's rays may
    /// first meet a surface (or found to miss), so each pixel's own ray starts there.
    coarse_pipeline: wgpu::RenderPipeline,
    #[cfg_attr(not(test), allow(dead_code))]
    evaluate: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    buffers: Buffers,
    /// The scene version the buffers hold.
    uploaded: Option<u64>,
    targets: Targets,
    blit_pipeline: wgpu::RenderPipeline,
    /// The blit, blended over the picture by a constant: a still view's jittered frame averaged in.
    average_pipeline: wgpu::RenderPipeline,
    blit_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// The screen-space effects over the finished picture (composer_post.wgsl): occlusion at half size, then the pass
    /// that blurs it, adds the curvature and multiplies the picture by both.
    post_layout: wgpu::BindGroupLayout,
    post_pipelines: [wgpu::RenderPipeline; 3],
    taa_layout: wgpu::BindGroupLayout,
    taa_pipeline: wgpu::RenderPipeline,
    /// The opaque reference into the raster targets; a see-through one's depth, then its colour over the picture.
    reference_pipeline: wgpu::RenderPipeline,
    forward_pipelines: (wgpu::RenderPipeline, wgpu::RenderPipeline),
    /// The selected shapes' outline over the finished picture (`fs_outline`).
    outline_pipeline: wgpu::RenderPipeline,
    reference_uniforms: wgpu::Buffer,
    reference_group: wgpu::BindGroup,
    reference_buffers: Option<(u64, wgpu::Buffer, wgpu::Buffer, u32)>,
    layers_pipeline: wgpu::RenderPipeline,
    layers_uniforms: wgpu::Buffer,
    layers_group: wgpu::BindGroup,
    /// The layer meshes on the GPU: mesh id, vertices, indices, index count.
    layer_buffers: Vec<(u64, wgpu::Buffer, wgpu::Buffer, u32)>,
    /// What the picture in `targets` was drawn from (uniforms, scene version, size, reference): the same again reuses it.
    drawn: Option<Vec<u8>>,
    /// The same without the camera: while it stays the same, a camera move takes quarter frames.
    history: Option<Vec<u8>>,
    /// Which of `targets.pictures` holds the last frame.
    current: usize,
    /// Frames since the camera last moved (4 and over: every pixel marched from where it stands).
    still: u32,
    /// Counts quarter frames, to take the 2x2 squares' pixels in turn.
    quarter: u32,
    /// Set by the caller: the scene changes every frame (a slider or the gizmo is being dragged), so a changed picture is
    /// marched at a quarter of its pixels and filled in from them (`fs_upsample`), then by quarter frames once it stops.
    pub fast: bool,
    /// Jittered frames averaged into the still picture's colour so far (its distances and surfaces stay the exact
    /// frame's, for the next move's quarter frames).
    samples: u32,
    /// The camera of the last frame, as `Uniforms::previous` takes it.
    previous: [[f32; 4]; 4],
}

impl ComposerGpu {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> ComposerGpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composer view"),
            source: wgpu::ShaderSource::Wgsl(format!("{}
{}
{}
{}", include_str!("composer_view.wgsl"), SDF_LIBRARY, crate::SHADE_WGSL, crate::matcap::WGSL).into()),
        });
        let entry = |binding: u32, ty, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let texture_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let graphics = wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE;
        let read_only = wgpu::BufferBindingType::Storage { read_only: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composer view"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform, graphics),
                entry(1, read_only, graphics),
                entry(2, read_only, graphics),
                entry(3, wgpu::BufferBindingType::Storage { read_only: false }, wgpu::ShaderStages::COMPUTE),
                crate::matcap::layout_entries(6)[0],
                crate::matcap::layout_entries(6)[1],
                // The first pass's start distances (a 1x1 stand-in while the first pass writes them).
                texture_entry(8),
                // The frame before (colour, distance) and a quarter frame (colour, distance), for fs_resolve.
                texture_entry(9),
                texture_entry(10),
                texture_entry(11),
                texture_entry(12),
                // The raster targets: colour, normal, distance (composer_reference.wgsl).
                texture_entry(13),
                texture_entry(14),
                texture_entry(15),
                // The frame before's and the quarter frame's surfaces.
                texture_entry(16),
                texture_entry(17),
                // The G-buffer, for the lighting pass.
                texture_entry(18),
                texture_entry(19),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composer view"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // The picture passes write a colour and the distance along each ray.
        let picture = |label: &str, entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(format.into()), Some(DISTANCE_FORMAT.into()), Some(SURFACE_FORMAT.into())] }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        // The march passes write the G-buffer.
        let march = |label: &str, entry: &str| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), compilation_options: Default::default(), targets: &GBUFFER_FORMATS.map(|f| Some(f.into())) }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let march_pipeline = march("composer march", "fs_march");
        let light_pipeline = picture("composer lighting", "fs_light");
        let quarter_pipeline = (march("composer quarter march", "fs_march_quarter"), picture("composer quarter lighting", "fs_light_quarter"));
        let resolve_pipeline = picture("composer resolve", "fs_resolve");
        let upsample_pipeline = picture("composer upsample", "fs_upsample");
        // Writes colour and distance (it reads the surfaces in place).
        let refine_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("composer refine"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_refine"), compilation_options: Default::default(), targets: &[Some(format.into()), Some(DISTANCE_FORMAT.into())] }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let coarse_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("composer first pass"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_coarse"), compilation_options: Default::default(), targets: &[Some(COARSE_FORMAT.into())] }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let evaluate = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("composer evaluate"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("cs_eval"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
        };
        let buffers = Buffers {
            uniforms: buffer("composer uniforms", std::mem::size_of::<Uniforms>() as u64, wgpu::BufferUsages::UNIFORM),
            shapes: buffer("composer shapes", (MAX_SHAPES * GPU_SHAPE_STRIDE * 16) as u64, wgpu::BufferUsages::STORAGE),
            ops: buffer("composer ops", (MAX_OPS * 16) as u64, wgpu::BufferUsages::STORAGE),
            points: buffer("composer test points", (MAX_TEST_POINTS * 16) as u64, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC),
            matcaps: crate::matcap::texture(device),
            matcaps_written: Default::default(),
        };

        let blit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("composer blit"), source: wgpu::ShaderSource::Wgsl(include_str!("composer_blit.wgsl").into()) });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composer blit"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let blit = |label: &str, blend: Option<wgpu::BlendState>| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(&blit_layout)], immediate_size: 0 })),
            vertex: wgpu::VertexState { module: &blit_module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &blit_module, entry_point: Some("fs"), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })] }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let blit_pipeline = blit("composer blit", None);
        let mix = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Constant, dst_factor: wgpu::BlendFactor::OneMinusConstant, operation: wgpu::BlendOperation::Add };
        let average_pipeline = blit("composer average", Some(wgpu::BlendState { color: mix, alpha: mix }));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });

        let post_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("composer effects"), source: wgpu::ShaderSource::Wgsl(include_str!("composer_post.wgsl").into()) });
        let post_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composer effects"),
            entries: &[entry(0, wgpu::BufferBindingType::Uniform, wgpu::ShaderStages::FRAGMENT), texture_entry(1), texture_entry(2)],
        });
        let post_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("composer effects"), bind_group_layouts: &[Some(&post_layout)], immediate_size: 0 });
        let post = |label: &str, entry: &str, target: wgpu::ColorTargetState| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&post_pipeline_layout),
            vertex: wgpu::VertexState { module: &post_module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &post_module, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(target)] }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        // Twice the pass's colour times the picture's (0.5 leaves it as it is), its alpha kept.
        let multiply = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Dst, dst_factor: wgpu::BlendFactor::Src, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
        };
        let post_pipelines = [
            post("composer occlusion", "fs_occlusion", OCCLUSION_FORMAT.into()),
            post("composer occlusion blur", "fs_blur", OCCLUSION_FORMAT.into()),
            post("composer effects", "fs_composite", wgpu::ColorTargetState { format, blend: Some(multiply), write_mask: wgpu::ColorWrites::ALL }),
        ];

        // The rasterised meshes (composer_reference.wgsl): layer meshes and an opaque reference into the raster targets,
        // a see-through reference over the picture.
        let raster_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("composer raster"), source: wgpu::ShaderSource::Wgsl(include_str!("composer_reference.wgsl").into()) });
        let uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let raster_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("composer raster"), entries: &[uniform_entry] });
        let reference_attributes = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
        ];
        let layer_attributes = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 24, shader_location: 2 },
        ];
        let reference_vertices = wgpu::VertexBufferLayout { array_stride: 24, step_mode: wgpu::VertexStepMode::Vertex, attributes: &reference_attributes };
        let layer_vertices = wgpu::VertexBufferLayout { array_stride: 36, step_mode: wgpu::VertexStepMode::Vertex, attributes: &layer_attributes };
        let raster_targets = RASTER_FORMATS.map(|f| Some(f.into()));
        let raster = |label: &str, layout: &wgpu::BindGroupLayout, vs: &str, vertices: &wgpu::VertexBufferLayout, fs: &str, targets: &[Option<wgpu::ColorTargetState>], write: bool, compare: wgpu::CompareFunction| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(label), bind_group_layouts: &[Some(layout)], immediate_size: 0 })),
                vertex: wgpu::VertexState { module: &raster_module, entry_point: Some(vs), compilation_options: Default::default(), buffers: &[Some(vertices.clone())] },
                fragment: Some(wgpu::FragmentState { module: &raster_module, entry_point: Some(fs), compilation_options: Default::default(), targets }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState { format: RASTER_DEPTH_FORMAT, depth_write_enabled: Some(write), depth_compare: Some(compare), stencil: Default::default(), bias: Default::default() }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let less = wgpu::CompareFunction::Less;
        let reference_pipeline = raster("composer reference", &raster_layout, "vs", &reference_vertices, "fs_gbuffer", &raster_targets, true, less);
        let layers_pipeline = raster("composer layers", &raster_layout, "vs_layer", &layer_vertices, "fs_gbuffer", &raster_targets, true, less);
        let depth_only = [Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::empty() })];
        let blended = [Some(wgpu::ColorTargetState { format, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::COLOR })];
        // The see-through reference's colour is lit by composer_view.wgsl's `light`, as the opaque one: its pipeline has
        // the view's bind group and the reference's.
        let forward_pipelines = (
            raster("composer reference depth", &raster_layout, "vs", &reference_vertices, "fs_depth", &depth_only, true, less),
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("composer reference forward"),
                layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("composer reference forward"), bind_group_layouts: &[Some(&layout), Some(&raster_layout)], immediate_size: 0 })),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_forward"), compilation_options: Default::default(), buffers: &[Some(reference_vertices.clone())] },
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_forward"), compilation_options: Default::default(), targets: &blended }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState { format: RASTER_DEPTH_FORMAT, depth_write_enabled: Some(false), depth_compare: Some(wgpu::CompareFunction::LessEqual), stencil: Default::default(), bias: Default::default() }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            }),
        );
        let outline_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("composer outline"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("composer outline"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 })),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_outline"), compilation_options: Default::default(), targets: &blended }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let reference_uniforms = buffer("composer reference uniforms", std::mem::size_of::<ReferenceUniforms>() as u64, wgpu::BufferUsages::UNIFORM);
        let reference_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composer reference"),
            layout: &raster_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: reference_uniforms.as_entire_binding() }],
        });
        let layers_uniforms = buffer("composer layers uniforms", std::mem::size_of::<ReferenceUniforms>() as u64, wgpu::BufferUsages::UNIFORM);
        let layers_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composer layers"),
            layout: &raster_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: layers_uniforms.as_entire_binding() }],
        });

        // Temporal antialiasing while moving (fs_taa in composer_post.wgsl).
        let taa_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composer taa"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform, wgpu::ShaderStages::FRAGMENT),
                texture_entry(1),
                texture_entry(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 5, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let taa_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("composer taa"),
            layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("composer taa"), bind_group_layouts: &[Some(&taa_layout)], immediate_size: 0 })),
            vertex: wgpu::VertexState { module: &post_module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState { module: &post_module, entry_point: Some("fs_taa"), compilation_options: Default::default(), targets: &[Some(format.into())] }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let targets = Self::make_targets(device, format, [&layout, &blit_layout, &post_layout, &taa_layout], &sampler, &buffers, [1, 1], false);
        ComposerGpu {
            format,
            march_pipeline,
            light_pipeline,
            quarter_pipeline,
            resolve_pipeline,
            upsample_pipeline,
            refine_pipeline,
            coarse_pipeline,
            evaluate,
            layout,
            buffers,
            uploaded: None,
            targets,
            blit_pipeline,
            average_pipeline,
            blit_layout,
            sampler,
            post_layout,
            post_pipelines,
            taa_layout,
            taa_pipeline,
            reference_pipeline,
            forward_pipelines,
            outline_pipeline,
            reference_uniforms,
            reference_group,
            reference_buffers: None,
            layers_pipeline,
            layers_uniforms,
            layers_group,
            layer_buffers: Vec::new(),
            drawn: None,
            history: None,
            current: 0,
            still: 0,
            quarter: 0,
            samples: 0,
            fast: false,
            previous: [[0.0; 4]; 4],
        }
    }

    /// `layouts`: the view's, the blit's, the effects'.
    fn make_targets(device: &wgpu::Device, format: wgpu::TextureFormat, layouts: [&wgpu::BindGroupLayout; 4], sampler: &wgpu::Sampler, buffers: &Buffers, size: [u32; 2], with_raster: bool) -> Targets {
        let [layout, blit_layout, post_layout, taa_layout] = layouts;
        let texture = |label: &str, size: [u32; 2], format: wgpu::TextureFormat| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let view = |texture: &wgpu::Texture| texture.create_view(&Default::default());
        let picture = |label: &str| {
            let color = texture(label, size, format);
            let distance_texture = texture(label, size, DISTANCE_FORMAT);
            let (color_view, distance, surface) = (view(&color), view(&distance_texture), view(&texture(label, size, SURFACE_FORMAT)));
            (color, color_view, distance, surface, distance_texture)
        };
        let pictures = [picture("composer picture A"), picture("composer picture B")];
        let half = size.map(|s| s.div_ceil(2));
        let quarter = (view(&texture("composer quarter frame", half, format)), view(&texture("composer quarter distance", half, DISTANCE_FORMAT)), view(&texture("composer quarter surface", half, SURFACE_FORMAT)));
        let gbuffer_texture = texture("composer g-buffer", size, GBUFFER_FORMATS[0]);
        let gbuffer = [view(&gbuffer_texture), view(&texture("composer g-buffer flags", size, GBUFFER_FORMATS[1]))];
        let raster_size = if with_raster { size } else { [1, 1] };
        let layers = [
            view(&texture("composer raster colour", raster_size, RASTER_FORMATS[0])),
            view(&texture("composer raster normal", raster_size, RASTER_FORMATS[1])),
            view(&texture("composer raster distance", raster_size, RASTER_FORMATS[2])),
            view(&texture("composer raster depth", raster_size, RASTER_DEPTH_FORMAT)),
        ];
        let coarse = view(&texture("composer first pass", size.map(|s| s.div_ceil(TILE)), COARSE_FORMAT));
        let stand_in = view(&texture("composer stand-in", [1, 1], COARSE_FORMAT));
        // A pass may not read what it writes: each group leaves those out (stand-ins in their place).
        let group = |label: &str, coarse: &wgpu::TextureView, before: (&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView), quarter: (&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView), gbuffer: [&wgpu::TextureView; 2]| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buffers.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: buffers.shapes.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: buffers.ops.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: buffers.points.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&buffers.matcaps.1) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(sampler) },
                    wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(coarse) },
                    wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(before.0) },
                    wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(before.1) },
                    wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(quarter.0) },
                    wgpu::BindGroupEntry { binding: 12, resource: wgpu::BindingResource::TextureView(quarter.1) },
                    wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::TextureView(&layers[0]) },
                    wgpu::BindGroupEntry { binding: 14, resource: wgpu::BindingResource::TextureView(&layers[1]) },
                    wgpu::BindGroupEntry { binding: 15, resource: wgpu::BindingResource::TextureView(&layers[2]) },
                    wgpu::BindGroupEntry { binding: 16, resource: wgpu::BindingResource::TextureView(before.2) },
                    wgpu::BindGroupEntry { binding: 17, resource: wgpu::BindingResource::TextureView(quarter.2) },
                    wgpu::BindGroupEntry { binding: 18, resource: wgpu::BindingResource::TextureView(gbuffer[0]) },
                    wgpu::BindGroupEntry { binding: 19, resource: wgpu::BindingResource::TextureView(gbuffer[1]) },
                ],
            })
        };
        let surface_stand_in = view(&texture("composer surface stand-in", [1, 1], SURFACE_FORMAT));
        let no_gbuffer = [&stand_in, &surface_stand_in];
        fn before(p: &(wgpu::Texture, wgpu::TextureView, wgpu::TextureView, wgpu::TextureView, wgpu::Texture)) -> (&wgpu::TextureView, &wgpu::TextureView, &wgpu::TextureView) {
            (&p.1, &p.2, &p.3)
        }
        let coarse_group = group("composer first pass", &stand_in, before(&pictures[0]), (&quarter.0, &quarter.1, &quarter.2), no_gbuffer);
        let groups = [0, 1].map(|i| group("composer view", &coarse, before(&pictures[1 - i]), (&stand_in, &stand_in, &surface_stand_in), no_gbuffer));
        let light_groups = [0, 1].map(|i| group("composer lighting", &coarse, before(&pictures[1 - i]), (&stand_in, &stand_in, &surface_stand_in), [&gbuffer[0], &gbuffer[1]]));
        let resolve_groups = [0, 1].map(|i| group("composer resolve", &coarse, before(&pictures[1 - i]), (&quarter.0, &quarter.1, &quarter.2), no_gbuffer));
        // A see-through reference over `pictures[i]`: its distances (as `previous_distance`).
        let forward_groups = [0, 1].map(|i| group("composer reference forward", &coarse, (&stand_in, &pictures[i].2, &surface_stand_in), (&stand_in, &stand_in, &surface_stand_in), no_gbuffer));
        let refine_groups = [0, 1].map(|i| group("composer refine", &coarse, before(&pictures[1 - i]), (&stand_in, &stand_in, &pictures[i].3), [&gbuffer[0], &gbuffer[1]]));
        let blit_groups = [0, 1].map(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composer blit"),
                layout: blit_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&pictures[i].1) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) }],
            })
        });
        let occlusion = [0, 1].map(|_| view(&texture("composer occlusion", half, OCCLUSION_FORMAT)));
        let occlusion_stand_in = view(&texture("composer occlusion stand-in", [1, 1], OCCLUSION_FORMAT));
        let post_group = |i: usize, occlusion: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composer effects"),
                layout: post_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buffers.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&pictures[i].2) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(occlusion) },
                ],
            })
        };
        let post_groups = [0, 1].map(|i| [post_group(i, &occlusion_stand_in), post_group(i, &occlusion[0]), post_group(i, &occlusion[1])]);
        let taa_input = texture("composer taa input", size, format);
        let taa_view = view(&taa_input);
        let taa_groups = [0, 1].map(|i| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composer taa"),
                layout: taa_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buffers.uniforms.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&pictures[i].2) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&taa_view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&pictures[1 - i].1) },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(sampler) },
                ],
            })
        });
        Targets { size, pictures, quarter, gbuffer, gbuffer_texture, with_raster, layers, coarse, coarse_group, groups, light_groups, resolve_groups, refine_groups, forward_groups, blit_groups, occlusion, post_groups, taa_input, taa_groups }
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, size: [u32; 2], with_raster: bool) {
        if self.targets.size == size && self.targets.with_raster == with_raster {
            return;
        }
        self.targets = Self::make_targets(device, self.format, [&self.layout, &self.blit_layout, &self.post_layout, &self.taa_layout], &self.sampler, &self.buffers, size, with_raster);
    }

    fn upload_reference(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &ReferenceMesh) {
        if self.reference_buffers.as_ref().is_some_and(|(id, ..)| *id == mesh.id) {
            return;
        }
        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composer reference vertices"),
            size: (mesh.vertices.len() * 24).max(24) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let indices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composer reference indices"),
            size: (mesh.indices.len() * 4).max(4) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !mesh.vertices.is_empty() {
            queue.write_buffer(&vertices, 0, bytemuck::cast_slice(&mesh.vertices));
            queue.write_buffer(&indices, 0, bytemuck::cast_slice(&mesh.indices));
        }
        self.reference_buffers = Some((mesh.id, vertices, indices, mesh.indices.len() as u32));
    }

    /// Keeps the layer meshes on the GPU: these, in this order (uploading new ones, dropping the rest).
    fn upload_layers(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, meshes: &[Arc<crate::composer_layer_mesh::LayerMesh>]) {
        let mut kept = std::mem::take(&mut self.layer_buffers);
        for mesh in meshes {
            if let Some(i) = kept.iter().position(|(id, ..)| *id == mesh.id) {
                self.layer_buffers.push(kept.swap_remove(i));
                continue;
            }
            let vertices = device.create_buffer(&wgpu::BufferDescriptor { label: Some("composer layer vertices"), size: (mesh.vertices.len() * 36).max(36) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let indices = device.create_buffer(&wgpu::BufferDescriptor { label: Some("composer layer indices"), size: (mesh.indices.len() * 4).max(4) as u64, usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            if !mesh.indices.is_empty() {
                queue.write_buffer(&vertices, 0, bytemuck::cast_slice(&mesh.vertices));
                queue.write_buffer(&indices, 0, bytemuck::cast_slice(&mesh.indices));
            }
            self.layer_buffers.push((mesh.id, vertices, indices, mesh.indices.len() as u32));
        }
    }

    /// Draws one frame into the off-screen picture: the raster targets (layer meshes, an opaque reference), the first
    /// pass, the march into the G-buffer (ending at the raster distance), the lighting, then a see-through reference. `size` is in pixels of the picture, which `paint` stretches over the viewport.
    #[allow(clippy::too_many_arguments)]
    /// Returns whether it wants another frame (the camera has moved and not every pixel is marched from where it is yet).
    pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, scene: &GpuScene, version: u64, uniforms: Uniforms, reference: Option<&ReferenceDraw>, layers: Option<&LayerDraw>, size: [u32; 2]) -> bool {
        self.upload(queue, scene, version);
        let limit = device.limits().max_texture_dimension_2d;
        let size = size.map(|s| s.clamp(1, limit));
        let layers = layers.filter(|l| !l.meshes.is_empty());
        // An opaque reference is rasterised with the layer meshes and lit with the shapes; a see-through one is drawn over
        // the lit picture.
        let opaque = reference.filter(|r| r.opacity > 0.999);
        let see_through = reference.filter(|r| r.opacity <= 0.999);
        self.ensure_targets(device, size, layers.is_some() || reference.is_some());
        let mut uniforms = uniforms;
        // A tile's rays are at most its half diagonal (0.71 of its side, rounded up) of pixels from its middle one, and a
        // pixel spans 2 tan(fov / 2) / height per unit along the ray at the middle of the view (less towards the edges).
        uniforms.frame = [size[0] as f32, size[1] as f32, 0.75 * TILE as f32 * 2.0 * uniforms.params[1] / size[1] as f32, 0.0];
        uniforms.meshes[0] = if layers.is_some() || opaque.is_some() { 1.0 } else { 0.0 };
        // egui repaints for hovers, tooltips and timers: an unchanged view keeps its picture instead of marching again,
        // once every pixel has been marched from where the camera stands.
        // `with_camera`: also the reference's camera (its model matrix is in the key either way).
        let key = |uniforms: &Uniforms, with_camera: bool| {
            let mut key = bytemuck::bytes_of(uniforms).to_vec();
            key.extend(version.to_le_bytes());
            key.extend(bytemuck::cast_slice(&size));
            if let Some(r) = reference {
                key.extend(r.mesh.id.to_le_bytes());
                key.extend(r.opacity.to_le_bytes());
                key.extend(bytemuck::cast_slice(&r.uniforms.rows));
                if with_camera {
                    key.extend(bytemuck::bytes_of(&r.uniforms));
                }
            }
            for mesh in layers.iter().flat_map(|l| &l.meshes) {
                key.extend(mesh.id.to_le_bytes());
            }
            key
        };
        let drawn = key(&uniforms, true);
        let moved = self.drawn.as_ref() != Some(&drawn);
        let capturing = crate::library::capturing();
        // Standing still with every pixel exact: whole frames with each ray moved within its pixel (jitter), averaged
        // into the picture's colour, smooth its edges; then it is kept. (A library thumbnail takes the picture as it is.)
        let samples = if uniforms.settings[2] > 0.5 { SAMPLES } else { 1 };
        let sample = !moved && self.still >= 4;
        if sample && (self.samples + 1 >= samples || capturing) {
            return false;
        }
        // Only the camera changed: a quarter frame (layer meshes and the reference are drawn whole every frame). Anything
        // else draws every pixel.
        let history = key(&uniforms.without_camera(), false);
        // A library thumbnail is a screenshot of this frame: never a filled-in one.
        let quarter = !sample && !capturing && self.history.as_ref() == Some(&history);
        let upsample = self.fast && !sample && !quarter && !capturing;
        self.drawn = Some(drawn);
        self.history = Some(history);
        if sample {
            self.samples += 1;
            let [x, y] = jitter(self.samples);
            (uniforms.meshes[2], uniforms.meshes[3]) = (x, y);
        } else if quarter || upsample {
            self.samples = 0;
            self.still = if moved { 1 } else { self.still + 1 };
            uniforms.frame[3] = (self.quarter % 4) as f32;
            uniforms.previous = self.previous;
            self.quarter += 1;
        } else {
            self.samples = 0;
            self.still = 4;
        }
        // The raster passes' rays move with the march's (in NDC).
        let shift = [2.0 * uniforms.meshes[2] / size[0] as f32, -2.0 * uniforms.meshes[3] / size[1] as f32];
        let hs = uniforms.params[1];
        let lift = |v: [f32; 4], w: f32| [v[0], v[1], v[2], w];
        self.previous = [uniforms.eye, uniforms.forward, lift(uniforms.right, uniforms.params[0] * hs), lift(uniforms.up, hs)];
        self.write_uniforms(queue, &uniforms);
        if let Some(reference) = reference {
            self.upload_reference(device, queue, &reference.mesh);
            let mut r = reference.uniforms;
            r.light = [shift[0], shift[1], 0.0, reference.opacity.clamp(0.0, 1.0)];
            queue.write_buffer(&self.reference_uniforms, 0, bytemuck::bytes_of(&r));
        }
        if let Some(layers) = layers {
            self.upload_layers(device, queue, &layers.meshes);
            let mut r = layers.uniforms;
            r.light = [shift[0], shift[1], 0.0, 1.0];
            queue.write_buffer(&self.layers_uniforms, 0, bytemuck::bytes_of(&r));
        }
        if layers.is_some() || reference.is_some() {
            // The raster targets (also cleared for a see-through reference alone: its depth pass uses the depth).
            let t = &self.targets.layers;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer raster"),
                color_attachments: &[
                    Some(clear_attachment(&t[0], wgpu::Color::TRANSPARENT)),
                    Some(clear_attachment(&t[1], wgpu::Color::TRANSPARENT)),
                    Some(clear_attachment(&t[2], wgpu::Color { r: 1e30, g: 0.0, b: 0.0, a: 0.0 })),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t[3],
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if layers.is_some() {
                pass.set_pipeline(&self.layers_pipeline);
                pass.set_bind_group(0, &self.layers_group, &[]);
                for (_, vertices, indices, count) in &self.layer_buffers {
                    pass.set_vertex_buffer(0, vertices.slice(..));
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..*count, 0, 0..1);
                }
            }
            if opaque.is_some() && let Some((_, vertices, indices, count)) = &self.reference_buffers {
                pass.set_pipeline(&self.reference_pipeline);
                pass.set_bind_group(0, &self.reference_group, &[]);
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..*count, 0, 0..1);
            }
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("composer first pass"),
            color_attachments: &[Some(clear_attachment(&self.targets.coarse, wgpu::Color::BLACK))],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.coarse_pipeline);
        pass.set_bind_group(0, &self.targets.coarse_group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        let next = 1 - self.current;
        let draw = |encoder: &mut wgpu::CommandEncoder, label: &str, targets: [&wgpu::TextureView; 3], pipeline: &wgpu::RenderPipeline, group: &wgpu::BindGroup| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(clear_attachment(targets[0], wgpu::Color::BLACK)), Some(clear_attachment(targets[1], wgpu::Color { r: 1e30, g: 0.0, b: 0.0, a: 0.0 })), Some(clear_attachment(targets[2], wgpu::Color::TRANSPARENT))],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        };
        let t = &self.targets;
        // The march into the G-buffer (a quarter frame into its top left quarter), then the lighting pass from it.
        let march = |encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::RenderPipeline, area: [u32; 2]| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer march"),
                color_attachments: &[Some(clear_attachment(&t.gbuffer[0], wgpu::Color { r: 1e30, g: 0.0, b: 0.0, a: 0.0 })), Some(clear_attachment(&t.gbuffer[1], wgpu::Color::TRANSPARENT))],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, area[0] as f32, area[1] as f32, 0.0, 1.0);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &t.groups[next], &[]);
            pass.draw(0..3, 0..1);
        };
        let into = [&t.pictures[next].1, &t.pictures[next].2, &t.pictures[next].3];
        if quarter || upsample {
            march(encoder, &self.quarter_pipeline.0, size.map(|s| s.div_ceil(2)));
            draw(encoder, "composer quarter lighting", [&t.quarter.0, &t.quarter.1, &t.quarter.2], &self.quarter_pipeline.1, &t.light_groups[next]);
            if quarter {
                draw(encoder, "composer resolve", into, &self.resolve_pipeline, &t.resolve_groups[next]);
            } else {
                draw(encoder, "composer upsample", into, &self.upsample_pipeline, &t.resolve_groups[next]);
            }
            // Rims and creases again with the field's normal: from a copy of the resolved distances (a pass may not read
            // what it writes). Not on an upsampled frame: it would cost it 0.3-0.6 ms for a little sharper rims, and the
            // quarter frames after the drag make them exact.
            if quarter {
            encoder.copy_texture_to_texture(t.pictures[next].4.as_image_copy(), t.gbuffer_texture.as_image_copy(), wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 });
            let load = |view| Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer refine"),
                color_attachments: &[load(into[0]), load(into[1])],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.refine_pipeline);
            pass.set_bind_group(0, &t.refine_groups[next], &[]);
            pass.draw(0..3, 0..1);
            }
        } else {
            march(encoder, &self.march_pipeline, size);
            draw(encoder, "composer lighting", into, &self.light_pipeline, &t.light_groups[next]);
        }
        // The screen-space effects over the whole picture (resolved, so a quarter frame's look does not flicker), under a
        // see-through reference (the picture's distances are not the reference's).
        let occlusion = uniforms.box_hi[3] > 0.0;
        let post = |encoder: &mut wgpu::CommandEncoder, k: usize, target: wgpu::RenderPassColorAttachment| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer effects"),
                color_attachments: &[Some(target)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.post_pipelines[k]);
            pass.set_bind_group(0, &t.post_groups[next][k], &[]);
            pass.draw(0..3, 0..1);
        };
        if occlusion {
            let open = wgpu::Color { r: 1.0, g: 1e30, b: 0.0, a: 0.0 };
            post(encoder, 0, clear_attachment(&t.occlusion[0], open));
            post(encoder, 1, clear_attachment(&t.occlusion[1], open));
        }
        if occlusion || uniforms.meshes[1] > 0.0 {
            post(encoder, 2, wgpu::RenderPassColorAttachment { view: &t.pictures[next].1, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } });
        }
        // Quarter frames (with Smooth edges on): the frame before, moved to this view, mixed in (fs_taa: smooth, steady
        // edges). Also on those that fill in a view that stopped (the frame before in place), so its edges do not turn
        // ragged again before the averaging; its distances and surfaces stay exact. Not over a see-through reference,
        // which the picture's distances do not hold.
        if uniforms.settings[2] > 0.5 && quarter && see_through.is_none() {
            encoder.copy_texture_to_texture(t.pictures[next].0.as_image_copy(), t.taa_input.as_image_copy(), wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer taa"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &t.pictures[next].1, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.taa_pipeline);
            pass.set_bind_group(0, &t.taa_groups[next], &[]);
            pass.draw(0..3, 0..1);
        }
        if see_through.is_some() && let Some((_, vertices, indices, count)) = &self.reference_buffers {
            // Its nearest surface's depth (against the layer meshes'), then its colour there, over the lit picture where
            // that is nearer than the picture's own distance.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer reference forward"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &t.pictures[next].1, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.layers[3],
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_pipeline(&self.forward_pipelines.0);
            pass.set_bind_group(0, &self.reference_group, &[]);
            pass.draw_indexed(0..*count, 0, 0..1);
            pass.set_pipeline(&self.forward_pipelines.1);
            pass.set_bind_group(0, &t.forward_groups[next], &[]);
            pass.set_bind_group(1, &self.reference_group, &[]);
            pass.draw_indexed(0..*count, 0, 0..1);
        }
        // The selected shapes' outline, over everything (in each averaged frame too, so it is smoothed with them). The
        // forward group reads this picture's distances as `previous_distance`.
        if uniforms.params[3] > 0.5 {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer outline"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &t.pictures[next].1, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.outline_pipeline);
            pass.set_bind_group(0, &t.forward_groups[next], &[]);
            pass.draw(0..3, 0..1);
        }
        if sample {
            // Averaged into the shown picture: the exact frame and those before at 1 - 1 / n, this one at 1 / n.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composer average"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &t.pictures[self.current].1, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let w = 1.0 / (self.samples + 1) as f64;
            pass.set_blend_constant(wgpu::Color { r: w, g: w, b: w, a: w });
            pass.set_pipeline(&self.average_pipeline);
            pass.set_bind_group(0, &t.blit_groups[next], &[]);
            pass.draw(0..3, 0..1);
            return self.samples + 1 < samples;
        }
        self.current = next;
        self.still < 4 || (!capturing && samples > 1)
    }

    /// Copies a scene into the buffers (once per version). Returns false when it does not fit.
    pub fn upload(&mut self, queue: &wgpu::Queue, scene: &GpuScene, version: u64) -> bool {
        if self.uploaded == Some(version) {
            return true;
        }
        if scene.shape_count > MAX_SHAPES || scene.ops.len() > MAX_OPS || scene.stack_depth() > 32 {
            return false;
        }
        if !scene.shapes.is_empty() {
            queue.write_buffer(&self.buffers.shapes, 0, bytemuck::cast_slice(&scene.shapes));
        }
        if !scene.ops.is_empty() {
            queue.write_buffer(&self.buffers.ops, 0, bytemuck::cast_slice(&scene.ops));
        }
        self.uploaded = Some(version);
        true
    }

    pub fn write_uniforms(&self, queue: &wgpu::Queue, uniforms: &Uniforms) {
        if !self.buffers.matcaps_written.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::matcap::upload(queue, &self.buffers.matcaps.0);
        }
        queue.write_buffer(&self.buffers.uniforms, 0, bytemuck::bytes_of(uniforms));
    }

    /// The last picture as RGBA bytes (the test format is Rgba8Unorm), row by row. For tests.
    #[cfg(test)]
    pub fn read_picture(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> ([u32; 2], Vec<u8>) {
        let [width, height] = self.targets.size;
        let row = (width * 4).next_multiple_of(256);
        let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * height) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.targets.pictures[self.current].0.as_image_copy(),
            wgpu::TexelCopyBufferInfo { buffer: &read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(height) } },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        queue.submit([encoder.finish()]);
        read.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let mapped = read.get_mapped_range(..).unwrap();
        let mut out = Vec::new();
        for y in 0..height as usize {
            out.extend_from_slice(&mapped[y * row as usize..y * row as usize + width as usize * 4]);
        }
        ([width, height], out)
    }

    /// Distances of the uploaded scene at `points`, computed on the GPU. For tests.
    #[cfg(test)]
    pub fn evaluate_points(&self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &GpuScene, points: &[[f32; 3]]) -> Vec<f32> {
        self.evaluate(device, queue, scene, points, 0).into_iter().map(|v| v[3]).collect()
    }

    /// The index of the shape that owns each point (`owner_shape`, the patch view's rule), computed on the GPU. For tests.
    #[cfg(test)]
    pub fn owners_at(&self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &GpuScene, points: &[[f32; 3]]) -> Vec<u32> {
        self.evaluate(device, queue, scene, points, 3).into_iter().map(|v| v[3] as u32).collect()
    }

    /// The patch view's label at each point (`patch_label`: shape, copy, face, sides), computed on the GPU. For tests.
    #[cfg(test)]
    pub fn patch_labels_at(&self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &GpuScene, points: &[[f32; 3]]) -> Vec<[u32; 4]> {
        self.evaluate(device, queue, scene, points, 4).into_iter().map(|v| v.map(f32::to_bits)).collect()
    }

    /// `cs_eval` at `points`: `mode` 0 the distances, 3 the owning shapes (both in the fourth value), 4 the patch labels.
    #[cfg(test)]
    fn evaluate(&self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &GpuScene, points: &[[f32; 3]], mode: u32) -> Vec<[f32; 4]> {
        assert!(points.len() <= MAX_TEST_POINTS);
        let mut uniforms = Uniforms::new(&Camera::default(), 1.0, scene, false);
        uniforms.counts[2] = points.len() as u32;
        uniforms.counts[3] = mode;
        self.write_uniforms(queue, &uniforms);
        let data: Vec<[f32; 4]> = points.iter().map(|p| [p[0], p[1], p[2], 0.0]).collect();
        queue.write_buffer(&self.buffers.points, 0, bytemuck::cast_slice(&data));
        let size = (points.len() * 16) as u64;
        let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.evaluate);
            pass.set_bind_group(0, &self.targets.groups[0], &[]);
            pass.dispatch_workgroups(points.len().div_ceil(64) as u32, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.buffers.points, 0, &read, 0, size);
        queue.submit([encoder.finish()]);
        read.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let view = read.get_mapped_range(..).unwrap();
        bytemuck::cast_slice::<u8, [f32; 4]>(&view[..]).to_vec()
    }
}

fn clear_attachment(view: &wgpu::TextureView, clear: wgpu::Color) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store: wgpu::StoreOp::Store } }
}

/// What the viewport callback needs: the camera, and the scene when it changed.
pub struct ViewCallback {
    pub uniforms: Uniforms,
    pub scene: Arc<GpuScene>,
    pub version: u64,
    pub format: wgpu::TextureFormat,
    /// The size of the picture to render, in pixels (the viewport's, times the render resolution).
    pub pixels: [u32; 2],
    pub reference: Option<ReferenceDraw>,
    pub layers: Option<LayerDraw>,
    /// The scene changes every frame (`ComposerGpu::fast`).
    pub fast: bool,
    /// Asked for another frame while a moved view is still being filled in.
    pub repaint: egui::Context,
}

impl egui_wgpu::CallbackTrait for ViewCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if resources.get::<ComposerGpu>().is_none() {
            resources.insert(ComposerGpu::new(device, self.format));
        }
        let gpu: &mut ComposerGpu = resources.get_mut().unwrap();
        gpu.fast = self.fast;
        if gpu.render(device, queue, encoder, &self.scene, self.version, self.uniforms, self.reference.as_ref(), self.layers.as_ref(), self.pixels) {
            self.repaint.request_repaint();
        }
        Vec::new()
    }

    fn paint(&self, _info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &egui_wgpu::CallbackResources) {
        let Some(gpu) = resources.get::<ComposerGpu>() else { return };
        pass.set_pipeline(&gpu.blit_pipeline);
        pass.set_bind_group(0, &gpu.targets.blit_groups[gpu.current], &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdf_file::SdfFile;
    use crate::sdf_model::LayerField;
    use std::path::{Path, PathBuf};

    /// The view shader with the library it includes (whose `surface_color` it calls) is valid WGSL.
    #[test]
    fn the_view_shader_validates() {
        let src = format!("{}
{}
{}
{}", include_str!("composer_view.wgsl"), SDF_LIBRARY, crate::SHADE_WGSL, crate::matcap::WGSL);
        let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
        let post = include_str!("composer_post.wgsl");
        let module = naga::front::wgsl::parse_str(post).unwrap_or_else(|e| panic!("{}", e.emit_to_string(post)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    fn sample_files() -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        if let Ok(dir) = std::env::var("GEODE_SDF_DIR") {
            folders.push(PathBuf::from(dir));
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            folders.push(Path::new(&home).join("Documents").join("SDF Modeler").join("sdfs"));
        }
        for folder in folders {
            for name in ["robot", "fried_egg", "icon", "bricks", "mech", "headphones", "shapes"] {
                let path = folder.join(format!("{name}.sdf"));
                if path.exists() {
                    files.push(path);
                }
            }
        }
        files
    }

    /// The GPU interpreter agrees with the CPU evaluator on every sample assembly, at points around the surface.
    #[test]
    fn the_gpu_interpreter_matches_the_cpu_evaluator() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let mut compared = 0;
        let mut worst: f64 = 0.0;
        for path in sample_files() {
            let Ok(file) = SdfFile::load(&path) else { continue };
            for assembly in 0..file.assemblies.len() {
                let Some(field) = LayerField::for_assembly(&file, assembly) else { continue };
                if field.has_unsupported {
                    continue;
                }
                let scene = field.gpu_scene(None);
                let Some((lo, hi)) = scene.bounds else { continue };
                if scene.shape_count == 0 || !view.upload_for_test(&gpu.queue, &scene, assembly as u64 + 1) {
                    continue;
                }
                // A deterministic spread of points through the shapes' bounding box.
                let mut points = Vec::new();
                let mut state = 0x9E3779B97F4A7C15u64 ^ (assembly as u64 + 1);
                let mut next = || {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state >> 11) as f64 / (1u64 << 53) as f64
                };
                for _ in 0..2000 {
                    points.push([0, 1, 2].map(|k| (lo[k] + (hi[k] - lo[k]) * next()) as f32));
                }
                let gpu_d = view.evaluate_points(&gpu.device, &gpu.queue, &scene, &points);
                for (p, g) in points.iter().zip(gpu_d) {
                    let Some(c) = field.assembly_distance([p[0] as f64, p[1] as f64, p[2] as f64]) else { continue };
                    // Single precision: compare only where the surface is near, where the distance is meaningful.
                    if c.abs() > 1.0 {
                        continue;
                    }
                    let error = (c - g as f64).abs();
                    worst = worst.max(error);
                    assert!(error < 2e-3 + 2e-3 * c.abs(), "{} assembly {assembly}: cpu {c} gpu {g} at {p:?}", path.display());
                    compared += 1;
                }
            }
        }
        eprintln!("compared {compared} points, worst difference {worst}");
        assert!(compared > 0 || sample_files().is_empty());
    }

    /// Seams, smooth and chamfered, give the same distances on the GPU as on the CPU, in and round the groove.
    #[test]
    fn seams_match_on_the_gpu() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        for (serial, chamfer) in [false, true].into_iter().enumerate() {
            let shape = |brush: &str, turn: f64, size: [f64; 3], mode: &str, blend: f64| format!(
                r#"{{"name":"","hidden":false,"type":"shape","position":[0,0,0],"rotation":[0,0,{turn}],"scale":{size:?},"color":[1,1,1],
                "mode":"{mode}","chamfer":{chamfer},"blend":{blend},"blend_strength":0,"mirror_x":false,"mirror_y":false,"mirror_z":false,
                "mirror_blend":0,"brush":"{brush}","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,
                "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}}"#);
            let json = format!(
                r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{},{}]}}],
                "layers":[{{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#,
                shape("cylinder", 0.0, [1.0, 2.0, 1.0], "add", 0.0),
                shape("cube", 0.5, [2.0, 0.4, 2.0], "seam", 0.15)
            );
            let field = crate::sdf_model::layer_fields(&SdfFile::from_json(&json).unwrap()).remove(0);
            let scene = field.gpu_scene(None);
            assert!(view.upload_for_test(&gpu.queue, &scene, serial as u64 + 1));
            let points: Vec<[f32; 3]> = (0..4000).map(|i| [(i % 20) as f32 * 0.06 - 0.57, (i / 20 % 20) as f32 * 0.11 - 1.04, (i / 400) as f32 * 0.12 - 0.54]).collect();
            for (p, g) in points.iter().zip(view.evaluate_points(&gpu.device, &gpu.queue, &scene, &points)) {
                let c = field.assembly_distance(p.map(f64::from)).unwrap();
                assert!((c - g as f64).abs() < 1e-4, "chamfer {chamfer}: cpu {c} gpu {g} at {p:?}");
            }
        }
    }

    /// Lathes (placed, turned, mirrored, scaled, in a scaled group, next to a sphere) give the same distances on the
    /// GPU as on the CPU, around their surfaces and far from them.
    #[test]
    fn lathes_match_on_the_gpu() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let spec = serde_json::json!({ "shapes": [
            { "brush": "sphere", "at": [0, 0, 0], "size": 1 },
            { "brush": "lathe", "at": [1, 0.5, 0.2], "rotate": [20, 30, 10], "mirror": "x", "blend": 0.1,
              "profile": [[1.9, -2.3], [2.1, -1.9], [2.65, -1.3], [2.7, -0.7], [2.3, -0.1], [1.6, 0.4], [0.9, 0.8], [0.45, 1.2], [0.2, 1.7], [0.0, 2.3]], "size": 0.4 },
            { "name": "g", "at": [0, 1, -1], "size": 1.5, "children": [
                { "brush": "lathe", "at": [0, 0, 0], "size": [1, 2, 1], "mode": "sub", "profile": [[0.3, -0.2], [0.3, 0.2]] },
                { "brush": "lathe", "at": [0.5, 0, 0] } ] },
            // Ring bumps: 22 points (both data slots), the curve between them.
            { "brush": "lathe", "at": [-1.5, 0, 0.5], "rotate": [0, 0, 15],
              "profile": (0..22).map(|k| [if k % 2 == 0 { 0.5 } else { 0.55 }, 0.05 * k as f64 - 0.5]).collect::<Vec<_>>() }
        ]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let field = LayerField::for_assembly(&file, 0).unwrap();
        assert!(!field.has_unsupported);
        let scene = field.gpu_scene(None);
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        assert!(view.upload_for_test(&gpu.queue, &scene, 1));
        let (lo, hi) = scene.bounds.unwrap();
        let mut state = 0x9E3779B97F4A7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let points: Vec<[f32; 3]> = (0..8000).map(|_| [0, 1, 2].map(|k| (lo[k] - 1.0 + (hi[k] - lo[k] + 2.0) * next()) as f32)).collect();
        let gpu_d = view.evaluate_points(&gpu.device, &gpu.queue, &scene, &points);
        let mut near = 0;
        for (p, g) in points.iter().zip(gpu_d) {
            let c = field.assembly_distance([p[0] as f64, p[1] as f64, p[2] as f64]).unwrap();
            assert!((c - g as f64).abs() < 1e-3 + 1e-4 * c.abs(), "cpu {c} gpu {g} at {p:?}");
            near += (c.abs() < 0.2) as usize;
        }
        assert!(near > 200, "{near} points near the surface");
    }

    /// A group's mirror and repeat (linear and radial, in a turned and scaled group, next to a shape) give the same
    /// distances on the GPU as on the CPU, around the surface and far from it, with and without bounds tests.
    #[test]
    fn group_copies_match_on_the_gpu() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let lopsided = |at: [f64; 3]| serde_json::json!({ "brush": "cube", "at": at, "size": [0.5, 0.2, 0.1], "round": 0.02, "blend": 0 });
        let spec = serde_json::json!({ "shapes": [
            { "brush": "sphere", "at": [0, 0, 0], "size": 1 },
            { "name": "bay", "at": [0.5, 0.3, -1.0], "rotate": [10, 25, 5], "size": 0.8, "mirror": "xz", "blend": 0,
              "repeat": { "linear": [3, 2, 1], "steps": [0.7, 0.6, 1.0] }, "children": [lopsided([0.3, 0.0, 0.1]),
                { "brush": "cylinder", "at": [0, 0.3, 0], "size": [0.2, 0.4, 0.2], "mode": "sub", "blend": 0 }] },
            { "name": "sill", "at": [0.2, -1.2, 2.5], "rotate": [0, 15, 0], "mirror": "x", "blend": 0, "children": [
                { "brush": "cube", "size": [1.2, 0.3, 0.4], "round": 0.02, "blend": 0 },
                { "brush": "cube", "at": [0.4, 0.1, 0], "size": [0.4, 0.2, 0.5], "mode": "sub", "round": 0.02, "blend": 0 }] },
            { "name": "ring", "at": [-2.5, 0.5, 0.5], "rotate": [0, 40, 0], "blend": 0,
              "repeat": { "radial": 5, "radius": 0.8, "axis": "y" }, "children": [lopsided([0.0, 0.0, 0.0])] },
            { "name": "wheel", "at": [2.5, 0.0, 1.5], "blend": 0.1, "mirror": "y",
              "repeat": { "radial": 4, "radius": 0.6, "axis": "z" }, "children": [lopsided([0.0, 0.5, 0.0])] }
        ]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let field = LayerField::for_assembly(&file, 0).unwrap();
        assert!(!field.has_unsupported);
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        for (culled, id) in [(false, 1u64), (true, 2u64)] {
            let scene = if culled { crate::sdf_model::file_scene_marked_culled(&crate::sdf_model::layer_fields(&file), usize::MAX, &[]) } else { field.gpu_scene(None) };
            assert!(view.upload_for_test(&gpu.queue, &scene, id));
            let (lo, hi) = scene.bounds.unwrap();
            let mut state = 0x9E3779B97F4A7C15u64;
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 11) as f64 / (1u64 << 53) as f64
            };
            let points: Vec<[f32; 3]> = (0..24000).map(|_| [0, 1, 2].map(|k| (lo[k] - 1.0 + (hi[k] - lo[k] + 2.0) * next()) as f32)).collect();
            let gpu_d: Vec<f32> = points.chunks(8000).flat_map(|chunk| view.evaluate_points(&gpu.device, &gpu.queue, &scene, chunk)).collect();
            let mut near = 0;
            for (p, g) in points.iter().zip(gpu_d) {
                let c = field.assembly_distance([p[0] as f64, p[1] as f64, p[2] as f64]).unwrap();
                // With bounds tests a far node's value is its box's distance: compare where the surface is near.
                if culled && c.abs() > 0.3 {
                    continue;
                }
                assert!((c - g as f64).abs() < 1e-3 + 1e-4 * c.abs(), "culled {culled}: cpu {c} gpu {g} at {p:?}");
                near += (c.abs() < 0.2) as usize;
            }
            assert!(near > 200, "{near} points near the surface");
        }
    }

    /// A group with a large scale holds smooth blends and a shell: with bounds tests the GPU must still match the CPU
    /// near the surface (the tests compare distances in the nodes' units, the boxes are in world units).
    #[test]
    fn scaled_groups_keep_their_blends_with_bounds_tests() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let spec = serde_json::json!({ "shapes": [
            { "name": "big", "at": [0, 0, 0], "size": 8, "blend": 0, "children": [
                { "name": "blob", "blend": 0, "children": [
                    { "brush": "sphere", "at": [0, 0, 0], "size": [0.85, 0.85, 1.3], "blend": 0 },
                    { "brush": "sphere", "at": [0, 0.1, 0.86], "size": [1.0, 1.0, 1.2], "blend": 0.3 },
                    { "brush": "sphere", "at": [0, 0.65, 1.29], "size": 0.5, "blend": 0.3 }] },
                { "brush": "cube", "at": [0.4, 0.2, 0.3], "size": [0.3, 0.2, 0.5], "blend": 0.1, "round": 0.05 },
                { "brush": "cube", "at": [-0.3, 0.3, 0.5], "size": [0.2, 0.4, 0.2], "mode": "sub", "blend": 0.05 }] },
            { "brush": "sphere", "at": [9, 0, 0], "size": 2 }
        ]});
        let file = crate::sdf_spec::build(&spec).unwrap();
        let field = LayerField::for_assembly(&file, 0).unwrap();
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let scene = crate::sdf_model::file_scene_marked_culled(&crate::sdf_model::layer_fields(&file), usize::MAX, &[]);
        assert!(view.upload_for_test(&gpu.queue, &scene, 3));
        let (lo, hi) = scene.bounds.unwrap();
        let mut state = 0x9E3779B97F4A7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let points: Vec<[f32; 3]> = (0..24000).map(|_| [0, 1, 2].map(|k| (lo[k] - 1.0 + (hi[k] - lo[k] + 2.0) * next()) as f32)).collect();
        let gpu_d: Vec<f32> = points.chunks(8000).flat_map(|chunk| view.evaluate_points(&gpu.device, &gpu.queue, &scene, chunk)).collect();
        let (mut near, mut worst) = (0, 0.0f64);
        for (p, g) in points.iter().zip(gpu_d) {
            let c = field.assembly_distance([p[0] as f64, p[1] as f64, p[2] as f64]).unwrap();
            if c.abs() > 0.5 {
                continue;
            }
            near += 1;
            worst = worst.max((c - g as f64).abs());
            assert!((c - g as f64).abs() < 1e-3 + 1e-4 * c.abs(), "cpu {c} gpu {g} at {p:?}");
        }
        assert!(near > 100, "{near} points near the surface (worst {worst})");
    }

    /// The culled GPU scene against the CPU evaluator on a file (`GEODE_SDF=file.sdf`): how many points near the surface
    /// differ by more than a thousandth.
    #[test]
    #[ignore = "needs GEODE_SDF"]
    fn gpu_matches_cpu_on_a_file() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let path = std::env::var("GEODE_SDF").expect("GEODE_SDF");
        let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
        let field = LayerField::for_assembly(&file, 0).unwrap();
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let scene = crate::sdf_model::file_scene_marked_culled(&crate::sdf_model::layer_fields(&file), usize::MAX, &[]);
        assert!(view.upload_for_test(&gpu.queue, &scene, 4));
        let (lo, hi) = scene.bounds.unwrap();
        let mut state = 0x9E3779B97F4A7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let size = [0, 1, 2].map(|k| hi[k] - lo[k]);
        let band = 0.02 * size.iter().cloned().fold(0.0, f64::max);
        let points: Vec<[f32; 3]> = (0..80000).map(|_| [0, 1, 2].map(|k| (lo[k] + size[k] * next()) as f32)).collect();
        let gpu_d: Vec<f32> = points.chunks(8000).flat_map(|chunk| view.evaluate_points(&gpu.device, &gpu.queue, &scene, chunk)).collect();
        let (mut near, mut bad) = (0, 0);
        for (p, g) in points.iter().zip(gpu_d) {
            let c = field.assembly_distance([p[0] as f64, p[1] as f64, p[2] as f64]).unwrap();
            if c.abs() > band {
                continue;
            }
            near += 1;
            bad += ((c - g as f64).abs() > 1e-3 + 1e-3 * c.abs()) as usize;
        }
        eprintln!("{near} points within {band:.3} of the surface, {bad} differ");
        assert_eq!(bad, 0, "{bad} of {near} differ");
    }

    /// GPU cost per point sample of one shape: a 10-point lathe onion against an ellipsoid and a 10-point spline of the
    /// same outline. Each is timed as 40 stacked copies minus one copy (the dispatch and readback), over 8192 points in
    /// the onion's box.
    #[test]
    #[ignore = "benchmark"]
    fn bench_lathe_per_sample() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let onion = [[1.9, -2.3], [2.1, -1.9], [2.65, -1.3], [2.7, -0.7], [2.3, -0.1], [1.6, 0.4], [0.9, 0.8], [0.45, 1.2], [0.2, 1.7], [0.0, 2.3]];
        let kinds = [
            ("sphere", serde_json::json!({ "brush": "sphere", "size": [5.4, 4.6, 5.4] })),
            ("lathe", serde_json::json!({ "brush": "lathe", "profile": onion })),
            ("spline", serde_json::json!({ "points": onion.iter().map(|p| [0.0, p[1], 0.0, p[0]]).collect::<Vec<_>>(), "spline_behavior": "smooth" })),
        ];
        let mut state = 0x9E3779B97F4A7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let points: Vec<[f32; 3]> = (0..MAX_TEST_POINTS).map(|_| [(6.0 * next() - 3.0) as f32, (5.0 * next() - 2.5) as f32, (6.0 * next() - 3.0) as f32]).collect();
        let mut per_sample = Vec::new();
        // The first round wakes the GPU up to its working clock; the second is reported.
        for (name, shape) in kinds.iter().chain(&kinds) {
            let mut time = |copies: usize| {
                let file = crate::sdf_spec::build(&serde_json::json!({ "shapes": vec![shape.clone(); copies] })).unwrap();
                let scene = LayerField::for_assembly(&file, 0).unwrap().gpu_scene(None);
                assert!(view.upload_for_test(&gpu.queue, &scene, copies as u64));
                let mut samples: Vec<f64> = (0..15)
                    .map(|_| {
                        let t = std::time::Instant::now();
                        view.evaluate_points(&gpu.device, &gpu.queue, &scene, &points);
                        t.elapsed().as_secs_f64()
                    })
                    .collect();
                samples.sort_by(f64::total_cmp);
                samples[samples.len() / 2]
            };
            let (one, many) = (time(1), time(40));
            let ns = (many - one) / (39.0 * points.len() as f64) * 1e9;
            eprintln!("{name:8} {:8.3} ms for 1 copy, {:8.3} ms for 40: {ns:.3} ns per sample", one * 1e3, many * 1e3);
            per_sample.push(ns);
        }
        eprintln!("lathe / sphere {:.2}, spline / lathe {:.2}", per_sample[4] / per_sample[3], per_sample[5] / per_sample[4]);
    }
}

#[cfg(test)]
mod file_tests {
    use super::*;
    use crate::sdf_file::SdfFile;
    use crate::sdf_model::{file_scene, file_scene_marked_culled, layer_fields};

    /// The benches' and pictures' switches: GEODE_AO=<amount> of ambient occlusion (0: none), GEODE_SHADOWS=1 with shadows,
    /// GEODE_CURV=<amount> with curvature, GEODE_SMOOTH=0 without smooth edges.
    fn switched(uniforms: Uniforms) -> Uniforms {
        let mut uniforms = uniforms.with_occlusion(std::env::var("GEODE_AO").ok().and_then(|v| v.parse().ok()).unwrap_or(OCCLUSION)).with_smoothing(std::env::var("GEODE_SMOOTH").map_or(true, |v| v != "0"));
        if std::env::var("GEODE_SHADOWS").is_ok_and(|v| v == "1") {
            uniforms.look[1][1] = 1.0;
        }
        uniforms.with_curvature(std::env::var("GEODE_CURV").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0))
    }

    /// GEODE_REF=<opacity>: the benches' and orbit_error's reference ball beside the file (`lo`, `hi`: its bounds), seen
    /// by `camera`.
    fn bench_reference(camera: &crate::composer_render::Camera, lo: [f64; 3], hi: [f64; 3]) -> Option<ReferenceDraw> {
        let opacity: f32 = std::env::var("GEODE_REF").ok()?.parse().ok()?;
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let radius = size * 0.3;
        let middle = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        Some(ReferenceDraw {
            mesh: Arc::new(ReferenceMesh::from_mesh(&crate::mesh::shapes::icosphere(radius as f32, 3), 1)),
            uniforms: ReferenceUniforms::new(camera, 1.0, [[1.0, 0.0, 0.0, hi[0] - radius], [0.0, 1.0, 0.0, lo[1] + radius], [0.0, 0.0, 1.0, middle[2]]]),
            opacity,
        })
    }

    /// GEODE_SDF, GEODE_QUAD_PNG: the file as the Composer's patch view draws it (GEODE_YAW: the camera's turn, 0.45).
    #[test]
    #[ignore = "reads a file named by GEODE_SDF"]
    fn picture_of_the_patch_view() {
        let (Ok(path), Ok(out)) = (std::env::var("GEODE_SDF"), std::env::var("GEODE_QUAD_PNG")) else { return };
        let gpu = crate::gpu_tests::gpu().unwrap();
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let scene = file_scene(&layer_fields(&SdfFile::load(std::path::Path::new(&path)).unwrap()), None);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let yaw = std::env::var("GEODE_YAW").ok().and_then(|y| y.parse().ok()).unwrap_or(0.45);
        let camera = crate::composer_render::Camera { yaw, pitch: 0.35, distance: size * 1.8, target, ortho: false };
        let uniforms = Uniforms::new(&camera, 1.0, &scene, false).with_patches(true);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, None, None, [1200, 1200]);
        gpu.queue.submit([encoder.finish()]);
        let ([w, h], pixels) = view.read_picture(&gpu.device, &gpu.queue);
        image::RgbaImage::from_raw(w, h, pixels).unwrap().save(out).unwrap();
    }

    /// A selected subtracted shape (the Mug's Inside) is outlined in orange over the picture, where the tint alone would
    /// show only the cut it makes. GEODE_OUT_DIR: the pictures as outline_on.png and outline_off.png.
    #[test]
    fn a_selected_subtracted_shape_is_outlined() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let fields = layer_fields(&SdfFile::load(std::path::Path::new("examples/SDFs/Mug.sdf")).unwrap());
        let scene = file_scene_marked_culled(&fields, 0, &[vec![1]]);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * 2.2, target, ortho: false };
        let picture = |selected: bool| {
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, Uniforms::new(&camera, 1.0, &scene, selected), None, None, [400, 400]);
            gpu.queue.submit([encoder.finish()]);
            view.read_picture(&gpu.device, &gpu.queue).1
        };
        let (on, off) = (picture(true), picture(false));
        if let Ok(dir) = std::env::var("GEODE_OUT_DIR") {
            image::RgbaImage::from_raw(400, 400, on.clone()).unwrap().save(format!("{dir}/outline_on.png")).unwrap();
            image::RgbaImage::from_raw(400, 400, off.clone()).unwrap().save(format!("{dir}/outline_off.png")).unwrap();
        }
        let orange = |p: &[u8]| p[0] > 180 && p[1] > 90 && p[1] < 190 && p[2] < 110;
        // Outline pixels over the background: orange now, and the plain background colour of that row without the selection.
        let over_background = (0..400 * 400).filter(|&i| orange(&on[i * 4..i * 4 + 4]) && off[i * 4..i * 4 + 3] == off[(i / 400) * 400 * 4..(i / 400) * 400 * 4 + 3]).count();
        assert!(over_background > 100, "{over_background} outline pixels over the background");
    }

    /// A selected shape in a scaled group is outlined round its edge, not over the whole picture: the outline measures
    /// the shape in world units, with the group's scale.
    #[test]
    fn a_shape_in_a_scaled_group_is_outlined_at_its_edge() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let file = SdfFile::from_json(r#"{"version": [0, 6, 1], "environment": {"color": [0.3, 0.3, 0.3]}, "assemblies": [{"resolution": 5, "shapes": [
            {"name": "g", "hidden": false, "type": "group", "position": [0,0,0], "rotation": [0,0,0], "scale": [0.35,0.35,0.35],
             "color": [0.8,0.8,0.8], "mode": "add", "blend": 0.02, "children": [
                {"name": "c", "hidden": false, "type": "shape", "position": [0,0,0], "rotation": [0,0,0], "scale": [1,1,1],
                 "color": [0.8,0.8,0.8], "mode": "add", "brush": "cube", "round": 0.1, "linear_repeats": [1,1,1]}]}]}],
            "layers": [{"name": "L", "assembly": 0, "hidden": false, "position": [0,0,0], "rotation": [0,0,0], "scale": [1,1,1]}]}"#).unwrap();
        let fields = layer_fields(&file);
        let scene = file_scene_marked_culled(&fields, 0, &[vec![0, 0]]);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * 3.0, target, ortho: false };
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, Uniforms::new(&camera, 1.0, &scene, true), None, None, [400, 400]);
        gpu.queue.submit([encoder.finish()]);
        let on = view.read_picture(&gpu.device, &gpu.queue).1;
        if let Ok(dir) = std::env::var("GEODE_OUT_DIR") {
            image::RgbaImage::from_raw(400, 400, on.clone()).unwrap().save(format!("{dir}/outline_scaled.png")).unwrap();
        }
        let orange = |p: &[u8]| p[0] > 180 && p[1] > 90 && p[1] < 190 && p[2] < 110;
        let corner = (0..400 * 400).filter(|&i| (i % 400 < 40 || i % 400 >= 360) && i / 400 < 40).filter(|&i| orange(&on[i * 4..i * 4 + 4])).count();
        let all = (0..400 * 400).filter(|&i| orange(&on[i * 4..i * 4 + 4])).count();
        assert!(corner == 0 && all > 100 && all < 400 * 400 / 4, "{all} orange pixels, {corner} of them in the top corners");
    }

    /// After an orbit, the view takes quarter frames: the first is close to the whole picture, and within four it is the
    /// whole picture; then it averages in jittered frames (antialiasing, SAMPLES in all), after which it asks for no more and
    /// keeps the picture. A changed scene draws every pixel at once. Also with a reference model, opaque and see-through
    /// (drawn whole every frame, so it does not stop the quarter frames).
    #[test]
    fn an_orbit_fills_in_to_the_whole_picture() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let scene = file_scene(&layer_fields(&SdfFile::load(std::path::Path::new("examples/SDFs/Mug.sdf")).unwrap()), None);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let ball = Arc::new(ReferenceMesh::from_mesh(&crate::mesh::shapes::icosphere((size * 0.3) as f32, 3), 1));
        // Under a chrome matcap, whose colours turn with the view: a pixel from the frame before is lit for the view now.
        for (matcap, opacity) in [(0.0, 0.0), (5.0, 0.0), (0.0, 1.0), (0.0, 0.5)] {
            let camera = |yaw: f64| crate::composer_render::Camera { yaw, pitch: 0.35, distance: size * 1.6, target, ortho: false };
            // Exact after four frames without smoothing (the averaging and the frames before mixed in make it smoother).
            let at = |yaw: f64| {
                let mut u = Uniforms::new(&camera(yaw), 1.0, &scene, false).with_colors(true).with_smoothing(false);
                u.look[1][2] = matcap;
                u
            };
            let reference = |yaw: f64| ReferenceDraw { mesh: ball.clone(), uniforms: ReferenceUniforms::new(&camera(yaw), 1.0, [[1.0, 0.0, 0.0, target[0] + size * 0.25], [0.0, 1.0, 0.0, lo[1] + size * 0.3], [0.0, 0.0, 1.0, target[2] + size * 0.2]]), opacity };
            let frame = |view: &mut ComposerGpu, uniforms: Uniforms, yaw: f64| {
                let draw = (opacity > 0.0).then(|| reference(yaw));
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                let more = view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, draw.as_ref(), None, [301, 257]);
                gpu.queue.submit([encoder.finish()]);
                (more, view.read_picture(&gpu.device, &gpu.queue).1)
            };
            let differ = |a: &[u8], b: &[u8]| a.chunks(4).zip(b.chunks(4)).filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 24)).count();
            let whole = frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), at(0.53), 0.53).1;
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            assert_eq!(frame(&mut view, at(0.45), 0.45).1, frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), at(0.45), 0.45).1, "a first frame draws every pixel");
            let (more, first) = frame(&mut view, at(0.53), 0.53);
            assert!(more, "matcap {matcap}, reference {opacity}: a camera move takes quarter frames");
            let pixels = 301 * 257;
            eprintln!("matcap {matcap}, reference {opacity}: first quarter frame {} of {pixels} pixels off", differ(&first, &whole));
            assert!(differ(&first, &whole) < pixels / 50, "first quarter frame: {} of {pixels} pixels off", differ(&first, &whole));
            let mut last = first;
            for _ in 0..3 {
                last = frame(&mut view, at(0.53), 0.53).1;
            }
            assert_eq!(differ(&last, &whole), 0);
            assert!(!frame(&mut view, at(0.53), 0.53).0, "nothing changed: the picture is kept");
            // With smooth edges: the same move mixes in the frame before, then the jittered frames are averaged in; the
            // edges soften, nothing else moves much, and it ends.
            let smoothed = |yaw: f64| at(yaw).with_smoothing(true);
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            frame(&mut view, smoothed(0.45), 0.45);
            let (_, first) = frame(&mut view, smoothed(0.53), 0.53);
            eprintln!("matcap {matcap}, reference {opacity}: first smoothed quarter frame {} pixels off", differ(&first, &whole));
            assert!(differ(&first, &whole) < pixels / 50);
            let mut frames = 0;
            while frame(&mut view, smoothed(0.53), 0.53).0 {
                frames += 1;
                assert!(frames < 3 + SAMPLES, "the averaging ends");
            }
            let smooth = view.read_picture(&gpu.device, &gpu.queue).1;
            eprintln!("matcap {matcap}, reference {opacity}: averaged {} pixels off by more than 24", differ(&smooth, &whole));
            assert!(differ(&smooth, &whole) < pixels / 50);
            assert!(!frame(&mut view, smoothed(0.53), 0.53).0, "nothing changed: the picture is kept");
            assert_eq!(view.read_picture(&gpu.device, &gpu.queue).1, smooth);
            if matcap == 0.0 && opacity == 0.0 {
                // Another colour mode is another scene: every pixel at once.
                let changed = frame(&mut view, at(0.6).with_colors(false), 0.6).1;
                assert_eq!(changed, frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), at(0.6).with_colors(false), 0.6).1);
            }
        }
    }

    /// While a drag changes the scene every frame (`fast`), a changed picture is filled in from a quarter frame: close to
    /// the whole picture; once the drag stops, quarter frames make it the whole picture within four. Also with an opaque
    /// reference and under a matcap.
    #[test]
    fn a_dragged_scene_fills_in_from_a_quarter_frame() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let scene = file_scene(&layer_fields(&SdfFile::load(std::path::Path::new("examples/SDFs/Mug.sdf")).unwrap()), None);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let camera = crate::composer_render::Camera { yaw: 0.5, pitch: 0.35, distance: size * 1.6, target, ortho: false };
        let ball = Arc::new(ReferenceMesh::from_mesh(&crate::mesh::shapes::icosphere((size * 0.3) as f32, 3), 1));
        for (matcap, opacity) in [(0.0, 0.0), (5.0, 0.0), (0.0, 1.0)] {
            let draw = (opacity > 0.0).then(|| ReferenceDraw { mesh: ball.clone(), uniforms: ReferenceUniforms::new(&camera, 1.0, [[1.0, 0.0, 0.0, target[0] + size * 0.25], [0.0, 1.0, 0.0, lo[1] + size * 0.3], [0.0, 0.0, 1.0, target[2] + size * 0.2]]), opacity });
            let uniforms = |colors: bool| {
                let mut u = Uniforms::new(&camera, 1.0, &scene, false).with_colors(colors).with_smoothing(false);
                u.look[1][2] = matcap;
                u
            };
            let frame = |view: &mut ComposerGpu, uniforms: Uniforms| {
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                let more = view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, draw.as_ref(), None, [301, 257]);
                gpu.queue.submit([encoder.finish()]);
                (more, view.read_picture(&gpu.device, &gpu.queue).1)
            };
            let differ = |a: &[u8], b: &[u8]| a.chunks(4).zip(b.chunks(4)).filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 24)).count();
            let whole = frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), uniforms(true)).1;
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            frame(&mut view, uniforms(false));
            view.fast = true;
            let (more, first) = frame(&mut view, uniforms(true));
            assert!(more, "an upsampled picture asks for more");
            let pixels = 301 * 257;
            eprintln!("matcap {matcap}, reference {opacity}: upsampled {} of {pixels} pixels off", differ(&first, &whole));
            assert!(differ(&first, &whole) < pixels / 50);
            view.fast = false;
            let mut last = first;
            for _ in 0..3 {
                last = frame(&mut view, uniforms(true)).1;
            }
            assert_eq!(differ(&last, &whole), 0);
            assert!(!frame(&mut view, uniforms(true)).0);
        }
    }

    /// How far an orbit's quarter frames are from whole frames at the same cameras, on a file (GEODE_SDF), with a
    /// matcap (GEODE_MATCAP, 0 for lighting), a yaw step per frame (GEODE_STEP) and GEODE_REF: pixels off by more than 8
    /// and 24.
    #[test]
    #[ignore = "measurement on a library file"]
    fn orbit_error() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let path = std::env::var("GEODE_SDF").unwrap_or_else(|_| "H:/My Drive/GeodeLibrary/SDFs/Vehicles/G2_Exp01.sdf".into());
        let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let scene = file_scene_marked_culled(&layer_fields(&SdfFile::load(std::path::Path::new(&path)).unwrap()), usize::MAX, &[]);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let at = |yaw: f64| {
            let mut u = switched(Uniforms::new(&crate::composer_render::Camera { yaw, pitch: 0.35, distance: size * 1.2, target, ortho: false }, 1.0, &scene, false).with_colors(true));
            u.look[1][2] = env("GEODE_MATCAP", 5.0);
            u
        };
        let frame = |view: &mut ComposerGpu, uniforms: Uniforms, yaw: f64, scale: u32| {
            let reference = bench_reference(&crate::composer_render::Camera { yaw, pitch: 0.35, distance: size * 1.2, target, ortho: false }, lo, hi);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, reference.as_ref(), None, [600 * scale, 500 * scale]);
            gpu.queue.submit([encoder.finish()]);
            view.read_picture(&gpu.device, &gpu.queue).1
        };
        // GEODE_TRUTH=1: against the same views supersampled (4x4 rays per pixel) instead of whole frames.
        let truth = std::env::var("GEODE_TRUTH").is_ok_and(|v| v == "1");
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let step = env("GEODE_STEP", 0.02) as f64;
        let (mut off8, mut off24, mut mean) = (0, 0, 0.0);
        for i in 0..12 {
            let yaw = 0.4 + step * i as f64;
            let moving = frame(&mut view, at(yaw), yaw, 1);
            if i < 4 {
                continue;
            }
            let whole = if truth {
                supersampled(&frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), at(yaw), yaw, 4), 600, 500)
            } else {
                frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), at(yaw), yaw, 1)
            };
            let differ = |limit: u8| moving.chunks(4).zip(whole.chunks(4)).filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > limit)).count();
            (off8, off24) = (off8 + differ(8), off24 + differ(24));
            mean += moving.iter().zip(&whole).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / moving.len() as f64;
            if i == 11 && let Ok(dir) = std::env::var("GEODE_OUT_DIR") {
                image::RgbaImage::from_raw(600, 500, moving.clone()).unwrap().save(format!("{dir}/orbit_moving.png")).unwrap();
                image::RgbaImage::from_raw(600, 500, whole).unwrap().save(format!("{dir}/orbit_whole.png")).unwrap();
            }
        }
        eprintln!("per frame of 300000 pixels: {} off by more than 8, {} by more than 24, mean {:.3}", off8 / 8, off24 / 8, mean / 8.0);
        // GEODE_STOP=1 (with GEODE_OUT_DIR): the frames after the orbit stops, as stop_<n>.png.
        if std::env::var("GEODE_STOP").is_ok_and(|v| v == "1") && let Ok(dir) = std::env::var("GEODE_OUT_DIR") {
            let yaw = 0.4 + step * 11.0;
            for n in 0..11 {
                let picture = frame(&mut view, at(yaw), yaw, 1);
                image::RgbaImage::from_raw(600, 500, picture).unwrap().save(format!("{dir}/stop_{n}.png")).unwrap();
            }
        }
    }

    /// A picture of 4w x 4h pixels averaged down to w x h.
    fn supersampled(big: &[u8], w: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                for c in 0..4 {
                    let sum: u32 = (0..16).map(|k| big[((y * 4 + k / 4) * w * 4 + x * 4 + k % 4) * 4 + c] as u32).sum();
                    out[(y * w + x) * 4 + c] = ((sum + 8) / 16) as u8;
                }
            }
        }
        out
    }

    /// How far a still picture is from the same view supersampled (4x4 rays per pixel, averaged), on a file (GEODE_SDF,
    /// GEODE_MATCAP, GEODE_DIST in scene sizes, 1.2), as each averaged frame comes in: pixels off by more than 8 and 24, and
    /// the mean difference (of 255). GEODE_OUT_DIR: the pictures.
    #[test]
    #[ignore = "measurement on a library file"]
    fn antialias_error() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let path = std::env::var("GEODE_SDF").unwrap_or_else(|_| "H:/My Drive/GeodeLibrary/SDFs/Vehicles/G2_Exp01.sdf".into());
        let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let scene = file_scene_marked_culled(&layer_fields(&SdfFile::load(std::path::Path::new(&path)).unwrap()), usize::MAX, &[]);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let camera = crate::composer_render::Camera { yaw: 0.6, pitch: 0.35, distance: size * env("GEODE_DIST", 1.2) as f64, target, ortho: false };
        let mut uniforms = switched(Uniforms::new(&camera, 1.2, &scene, false).with_colors(true));
        uniforms.look[1][2] = env("GEODE_MATCAP", 0.0);
        let reference = bench_reference(&camera, lo, hi).map(|mut r| {
            r.uniforms = ReferenceUniforms::new(&camera, 1.2, [[1.0, 0.0, 0.0, hi[0] - size * 0.3], [0.0, 1.0, 0.0, lo[1] + size * 0.3], [0.0, 0.0, 1.0, target[2]]]);
            r
        });
        let [w, h] = [600usize, 500];
        let frame = |view: &mut ComposerGpu, size: [u32; 2]| {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let more = view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, reference.as_ref(), None, size);
            gpu.queue.submit([encoder.finish()]);
            (more, view.read_picture(&gpu.device, &gpu.queue).1)
        };
        let truth = supersampled(&frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), [w as u32 * 4, h as u32 * 4]).1, w, h);
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let dir = std::env::var("GEODE_OUT_DIR").ok();
        if let Some(dir) = &dir {
            image::RgbaImage::from_raw(w as u32, h as u32, truth.clone()).unwrap().save(format!("{dir}/aa_truth.png")).unwrap();
        }
        for n in 0..SAMPLES + 1 {
            let (more, picture) = frame(&mut view, [w as u32, h as u32]);
            let differ = |limit: u8| picture.chunks(4).zip(truth.chunks(4)).filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > limit)).count();
            let mean = picture.iter().zip(&truth).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / picture.len() as f64;
            eprintln!("frame {n}: {} off by more than 8, {} by more than 24, mean {mean:.3} (more: {more})", differ(8), differ(24));
            if let Some(dir) = &dir && (n == 0 || !more) {
                image::RgbaImage::from_raw(w as u32, h as u32, picture).unwrap().save(format!("{dir}/aa_{n}.png")).unwrap();
            }
            if !more {
                break;
            }
        }
    }

    /// Frame time with each layer of a file (GEODE_SDF) drawn as a mesh in turn, the rest marched, against all marched:
    /// `cargo test --release bench_meshed_layers -- --ignored --nocapture` (GEODE_DIST as for bench_composer_view).
    #[test]
    #[ignore = "benchmark"]
    fn bench_meshed_layers() {
        let path = std::env::var("GEODE_SDF").unwrap_or_else(|_| "H:/My Drive/GeodeLibrary/SDFs/Vehicles/G2_Exp01.sdf".into());
        let file = SdfFile::load(std::path::Path::new(&path)).unwrap();
        let fields = layer_fields(&file);
        let gpu = crate::gpu_tests::gpu().unwrap();
        let all = file_scene_marked_culled(&fields, usize::MAX, &[]);
        let (lo, hi) = all.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let distance: f64 = std::env::var("GEODE_DIST").ok().and_then(|d| d.parse().ok()).unwrap_or(1.8);
        let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * distance, target, ortho: false };
        let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        let time = |label: &str, scene: &GpuScene, layers: Option<&LayerDraw>| {
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            let mut uniforms = switched(Uniforms::new(&camera, 1.0, scene, false).with_colors(true));
            (uniforms.box_lo, uniforms.box_hi) = (Uniforms::new(&camera, 1.0, &all, false).box_lo, Uniforms::new(&camera, 1.0, &all, false).box_hi);
            uniforms.box_lo[3] = if scene.stack_depth() > STACK_DEPTH { 1.0 } else { 0.0 };
            let mut samples = Vec::new();
            for _ in 0..12 {
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    (view.drawn, view.history) = (None, None);
                    let mut encoder = gpu.device.create_command_encoder(&Default::default());
                    view.render(&gpu.device, &gpu.queue, &mut encoder, scene, 1, uniforms, None, layers, [1000, 1000]);
                    gpu.queue.submit([encoder.finish()]);
                }
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                samples.push(t.elapsed().as_secs_f32() * 1e3 / 20.0);
            }
            samples.drain(..3);
            samples.sort_by(f32::total_cmp);
            eprintln!("{label:40} {:7.2} ms/frame (1000x1000, median of 9)", samples[samples.len() / 2]);
            if let Ok(dir) = std::env::var("GEODE_OUT_DIR") {
                let picture = view.read_picture(&gpu.device, &gpu.queue).1;
                image::RgbaImage::from_raw(1000, 1000, picture).unwrap().save(format!("{dir}/{}.png", label.replace(' ', "_"))).unwrap();
            }
        };
        time("all marched", &all, None);
        for (m, field) in fields.iter().enumerate() {
            let t = std::time::Instant::now();
            let mesh = crate::composer_layer_mesh::build(field, &file.assemblies[file.layers[m].assembly].shapes, crate::composer_layer_mesh::SAMPLES, 1, &|| false).unwrap();
            eprintln!("{} meshed in {:.2} s: {} triangles", field.name, t.elapsed().as_secs_f32(), mesh.indices.len() / 3);
            let mut marched = fields.clone();
            marched[m].hidden = true;
            let layers = LayerDraw { meshes: vec![Arc::new(mesh)], uniforms: ReferenceUniforms::new(&camera, 1.0, identity) };
            time(&format!("{} as a mesh", field.name), &file_scene_marked_culled(&marched, usize::MAX, &[]), Some(&layers));
        }
    }

    /// Baseline pictures of today's renderer into GEODE_OUT_DIR: G2_Exp01 with the chrome matcap, and Mug (GEODE_SDF2)
    /// with a reference ball beside it. `cargo test --release baseline_pictures -- --ignored --nocapture`
    #[test]
    #[ignore = "writes pictures"]
    fn baseline_pictures() {
        let gpu = crate::gpu_tests::gpu().unwrap();
        let dir = std::env::var("GEODE_OUT_DIR").unwrap();
        let g2 = std::env::var("GEODE_SDF").unwrap();
        let mug = std::env::var("GEODE_SDF2").unwrap_or_else(|_| "examples/SDFs/Mug.sdf".into());
        for (name, path, matcap, reference) in [("g2_chrome", g2, 5.0, false), ("mug_reference", mug, 0.0, true)] {
            let scene = file_scene_marked_culled(&layer_fields(&SdfFile::load(std::path::Path::new(&path)).unwrap()), usize::MAX, &[]);
            let (lo, hi) = scene.bounds.unwrap();
            let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
            let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
            let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * 1.4, target, ortho: false };
            let mut uniforms = switched(Uniforms::new(&camera, 1.0, &scene, false).with_colors(true));
            uniforms.look[1][2] = matcap;
            let radius = (size * 0.3) as f32;
            let draw = reference.then(|| ReferenceDraw {
                mesh: Arc::new(ReferenceMesh::from_mesh(&crate::mesh::shapes::icosphere(radius, 3), 1)),
                uniforms: ReferenceUniforms::new(&camera, 1.0, [[1.0, 0.0, 0.0, hi[0]], [0.0, 1.0, 0.0, lo[1] + radius as f64], [0.0, 0.0, 1.0, target[2]]]),
                opacity: 1.0,
            });
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, draw.as_ref(), None, [800, 800]);
            gpu.queue.submit([encoder.finish()]);
            let picture = view.read_picture(&gpu.device, &gpu.queue).1;
            image::RgbaImage::from_raw(800, 800, picture).unwrap().save(format!("{dir}/{name}.png")).unwrap();
        }
    }

    /// Pictures of the paths the deferred renderer joins up, into GEODE_OUT_DIR: G2_Exp01 (GEODE_SDF) with every layer
    /// meshed, with shadows, with its first shape selected; Mug (GEODE_SDF2) with a reference ball at 50%, with a meshed
    /// layer behind an opaque reference, and with an opaque reference under the chrome matcap. `cargo test --release night_pictures -- --ignored --nocapture`
    #[test]
    #[ignore = "writes pictures"]
    fn night_pictures() {
        let gpu = crate::gpu_tests::gpu().unwrap();
        let dir = std::env::var("GEODE_OUT_DIR").unwrap();
        let g2 = std::env::var("GEODE_SDF").unwrap();
        let mug = std::env::var("GEODE_SDF2").unwrap_or_else(|_| "examples/SDFs/Mug.sdf".into());
        let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        // name, file, meshed layers, shadows, selected, reference opacity
        let cases: [(&str, &str, &[usize], bool, bool, f32); 7] = [
            ("g2_all_meshed", &g2, &[0, 1], false, false, 0.0),
            ("g2_shadows", &g2, &[], true, false, 0.0),
            ("g2_selected", &g2, &[], false, true, 0.0),
            ("mug_selected", &mug, &[], false, true, 0.0),
            ("mug_reference_half", &mug, &[], false, false, 0.5),
            ("mug_meshed_reference", &mug, &[0], true, false, 1.0),
            ("mug_reference_chrome", &mug, &[], false, false, 1.0),
        ];
        for (name, path, meshed, shadows, selected, opacity) in cases {
            let file = SdfFile::load(std::path::Path::new(path)).unwrap();
            let mut fields = layer_fields(&file);
            let all = file_scene_marked_culled(&fields, usize::MAX, &[]);
            let meshed: Vec<usize> = meshed.iter().copied().filter(|&m| m < fields.len()).collect();
            let meshes: Vec<_> = meshed.iter().map(|&m| Arc::new(crate::composer_layer_mesh::build(&fields[m], &file.assemblies[file.layers[m].assembly].shapes, crate::composer_layer_mesh::SAMPLES, 1 + m as u64, &|| false).unwrap())).collect();
            for &m in &meshed {
                fields[m].hidden = true;
            }
            let scene = file_scene_marked_culled(&fields, if selected { 0 } else { usize::MAX }, &[vec![0]]);
            let (lo, hi) = all.bounds.unwrap();
            let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
            let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
            let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * if name.starts_with("g2") { 0.9 } else { 1.4 }, target, ortho: false };
            let mut uniforms = switched(Uniforms::new(&camera, 1.0, &scene, selected).with_colors(true));
            (uniforms.box_lo, uniforms.box_hi) = (Uniforms::new(&camera, 1.0, &all, false).box_lo, Uniforms::new(&camera, 1.0, &all, false).box_hi);
            uniforms.box_lo[3] = if scene.stack_depth() > STACK_DEPTH { 1.0 } else { 0.0 };
            uniforms.look[1][1] = if shadows { 1.0 } else { 0.0 };
            uniforms.look[1][2] = if name.ends_with("chrome") { 5.0 } else { 0.0 };
            let radius = (size * 0.3) as f32;
            let draw = (opacity > 0.0).then(|| ReferenceDraw {
                mesh: Arc::new(ReferenceMesh::from_mesh(&crate::mesh::shapes::icosphere(radius, 3), 1)),
                uniforms: ReferenceUniforms::new(&camera, 1.0, [[1.0, 0.0, 0.0, target[0] + size * 0.25], [0.0, 1.0, 0.0, lo[1] + radius as f64], [0.0, 0.0, 1.0, target[2] + size * 0.2]]),
                opacity,
            });
            let layers = (!meshes.is_empty()).then(|| LayerDraw { meshes, uniforms: ReferenceUniforms::new(&camera, 1.0, identity) });
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, draw.as_ref(), layers.as_ref(), [800, 800]);
            gpu.queue.submit([encoder.finish()]);
            let picture = view.read_picture(&gpu.device, &gpu.queue).1;
            image::RgbaImage::from_raw(800, 800, picture).unwrap().save(format!("{dir}/{name}.png")).unwrap();
        }
    }

    /// G2's wheels meshed while the camera moves in (the app's scroll zoom): every frame, to look at.
    #[test]
    #[ignore = "writes pictures"]
    fn zoom_pictures() {
        let gpu = crate::gpu_tests::gpu().unwrap();
        let dir = std::env::var("GEODE_OUT_DIR").unwrap();
        let file = SdfFile::load(std::path::Path::new(&std::env::var("GEODE_SDF").unwrap())).unwrap();
        let mut fields = layer_fields(&file);
        let all = file_scene_marked_culled(&fields, usize::MAX, &[]);
        let mesh = Arc::new(crate::composer_layer_mesh::build(&fields[0], &file.assemblies[file.layers[0].assembly].shapes, crate::composer_layer_mesh::SAMPLES, 1, &|| false).unwrap());
        fields[0].hidden = true;
        let scene = file_scene_marked_culled(&fields, usize::MAX, &[vec![0]]);
        let (lo, hi) = all.bounds.unwrap();
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        for i in 0..40 {
            let camera = crate::composer_render::Camera { yaw: 1.3, pitch: 0.1, distance: size * 0.9 * 0.93f64.powi(i), target, ortho: std::env::var("GEODE_ORTHO").is_ok() };
            let mut uniforms = switched(Uniforms::new(&camera, 1.0, &scene, false).with_colors(true));
            (uniforms.box_lo, uniforms.box_hi) = (Uniforms::new(&camera, 1.0, &all, false).box_lo, Uniforms::new(&camera, 1.0, &all, false).box_hi);
            let layers = LayerDraw { meshes: vec![mesh.clone()], uniforms: ReferenceUniforms::new(&camera, 1.0, [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]) };
            // GEODE_WHOLE: every frame drawn whole, to compare.
            if std::env::var("GEODE_WHOLE").is_ok() {
                (view.drawn, view.history) = (None, None);
            }
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, uniforms, None, Some(&layers), [600, 400]);
            gpu.queue.submit([encoder.finish()]);
            let picture = view.read_picture(&gpu.device, &gpu.queue).1;
            image::RgbaImage::from_raw(600, 400, picture).unwrap().save(format!("{dir}/zoom_{i:02}.png")).unwrap();
        }
    }

    /// A changed reference opacity draws the picture again (it is not kept as an unchanged view).
    #[test]
    fn a_reference_opacity_change_draws_again() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let scene = file_scene(&layer_fields(&SdfFile::load(std::path::Path::new("examples/SDFs/Mug.sdf")).unwrap()), None);
        let (lo, hi) = scene.bounds.unwrap();
        let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
        let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
        let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * 1.4, target, ortho: false };
        let mesh = Arc::new(ReferenceMesh::from_mesh(&crate::mesh::shapes::icosphere((size * 0.3) as f32, 2), 1));
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let mut frame = |opacity: f32| {
            let draw = ReferenceDraw { mesh: mesh.clone(), uniforms: ReferenceUniforms::new(&camera, 1.0, [[1.0, 0.0, 0.0, target[0]], [0.0, 1.0, 0.0, target[1]], [0.0, 0.0, 1.0, target[2] + size * 0.3]]), opacity };
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, Uniforms::new(&camera, 1.0, &scene, false).with_colors(true), Some(&draw), None, [160, 160]);
            gpu.queue.submit([encoder.finish()]);
            view.read_picture(&gpu.device, &gpu.queue).1
        };
        let (half, whole) = (frame(0.5), frame(1.0));
        let differ = half.chunks(4).zip(whole.chunks(4)).filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 24)).count();
        assert!(differ > 500, "{differ} pixels changed");
    }

    /// A layer drawn as a mesh (left out of the marched scene, rasterised into the layer targets) looks like the same
    /// layer marched: two balls in two layers, the second meshed.
    #[test]
    fn a_layer_drawn_as_a_mesh_looks_like_it_marched() {
        let Some(gpu) = crate::gpu_tests::gpu() else { return };
        let ball = |x: f64, color: &str| format!(r#"{{"resolution":5,"shapes":[{{"name":"","hidden":false,"type":"shape","position":[{x},0,0],"rotation":[0,0,0],"scale":[1,1,1],"color":{color},"mode":"add","chamfer":false,"blend":0,"blend_strength":0,"mirror_x":false,"mirror_y":false,"mirror_z":false,"mirror_blend":0,"brush":"sphere","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,"repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}}]}}"#);
        let json = format!(r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{},{}],"layers":[
            {{"name":"A","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}},
            {{"name":"B","assembly":1,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#, ball(-1.2, "[0.9,0.3,0.2]"), ball(1.2, "[0.2,0.4,0.9]"));
        let file = SdfFile::from_json(&json).unwrap();
        let fields = layer_fields(&file);
        let all = file_scene_marked_culled(&fields, 0, &[]);
        let mut marched = fields.clone();
        marched[1].hidden = true;
        let part = file_scene_marked_culled(&marched, 0, &[]);
        let camera = crate::composer_render::Camera { yaw: 0.4, pitch: 0.3, distance: 4.0, target: [0.0; 3], ortho: false };
        let mesh = crate::composer_layer_mesh::build(&fields[1], &file.assemblies[1].shapes, 300, 7, &|| false).unwrap();
        let layers = LayerDraw { meshes: vec![Arc::new(mesh)], uniforms: ReferenceUniforms::new(&camera, 1.0, [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]) };
        let picture = |scene: &GpuScene, layers: Option<&LayerDraw>| {
            let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            // The camera's box is the whole file's, as the app frames it.
            let mut uniforms = Uniforms::new(&camera, 1.0, scene, false).with_colors(true);
            (uniforms.box_lo, uniforms.box_hi) = (Uniforms::new(&camera, 1.0, &all, false).box_lo, Uniforms::new(&camera, 1.0, &all, false).box_hi);
            uniforms.box_lo[3] = 0.0;
            view.render(&gpu.device, &gpu.queue, &mut encoder, scene, 1, uniforms, None, layers, [240, 240]);
            gpu.queue.submit([encoder.finish()]);
            view.read_picture(&gpu.device, &gpu.queue).1
        };
        let (whole, meshed, without) = (picture(&all, None), picture(&part, Some(&layers)), picture(&part, None));
        if let Ok(dir) = std::env::var("GEODE_OUT_DIR") {
            for (name, p) in [("whole", &whole), ("meshed", &meshed), ("without", &without)] {
                image::RgbaImage::from_raw(240, 240, p.clone()).unwrap().save(format!("{dir}/layer_{name}.png")).unwrap();
            }
        }
        let differ = |a: &[u8], b: &[u8]| a.chunks(4).zip(b.chunks(4)).filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 24)).count();
        let missing = differ(&whole, &without);
        assert!(missing > 3000, "the second ball covers a good part of the picture: {missing}");
        assert!(differ(&whole, &meshed) < missing / 50, "meshed: {} of the {missing} pixels it covers are off", differ(&whole, &meshed));
        // Orbiting with both layers meshed (nothing left to march, so the first pass finds nothing anywhere): a quarter
        // frame still shows the meshes in every pixel, not only those it marched.
        let first = crate::sdf_model::layer_fields(&file);
        let mesh_a = crate::composer_layer_mesh::build(&first[0], &file.assemblies[0].shapes, 300, 8, &|| false).unwrap();
        let mut none = fields.clone();
        none.iter_mut().for_each(|f| f.hidden = true);
        let empty = file_scene_marked_culled(&none, 0, &[]);
        let both = |camera: &crate::composer_render::Camera, layers: &LayerDraw| LayerDraw { meshes: layers.meshes.iter().cloned().chain([Arc::new(crate::composer_layer_mesh::LayerMesh { id: 8, vertices: mesh_a.vertices.clone(), indices: mesh_a.indices.clone() })]).collect(), uniforms: ReferenceUniforms::new(camera, 1.0, [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]) };
        let orbit = |yaw: f64| crate::composer_render::Camera { yaw, ..camera };
        let frame = |view: &mut ComposerGpu, yaw: f64| {
            let mut uniforms = Uniforms::new(&orbit(yaw), 1.0, &empty, false).with_colors(true);
            (uniforms.box_lo, uniforms.box_hi) = (Uniforms::new(&orbit(yaw), 1.0, &all, false).box_lo, Uniforms::new(&orbit(yaw), 1.0, &all, false).box_hi);
            uniforms.box_lo[3] = 0.0;
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            view.render(&gpu.device, &gpu.queue, &mut encoder, &empty, 1, uniforms, None, Some(&both(&orbit(yaw), &layers)), [240, 240]);
            gpu.queue.submit([encoder.finish()]);
            view.read_picture(&gpu.device, &gpu.queue).1
        };
        let whole = frame(&mut ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm), 0.48);
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        frame(&mut view, 0.4);
        let moving = frame(&mut view, 0.48);
        assert!(differ(&whole, &moving) < missing / 20, "orbiting, both meshed: {} pixels off", differ(&whole, &moving));
    }

    /// Frame time of the viewport on a file (GEODE_SDF, default the outfit) with all layers, then each of the first few
    /// alone, each without and with bounds tests: `cargo test --release bench_composer_view -- --ignored --nocapture`
    /// (GEODE_SYNTH=1: 144 spread spheres instead; GEODE_REF=<opacity>: with a reference ball).
    #[test]
    #[ignore = "benchmark"]
    fn bench_composer_view() {
        let path = std::env::var("GEODE_SDF").unwrap_or_else(|_| "H:/My Drive/NoiserLibrary/SDFs/DemoCharacterOutfit/DemoCharacterOutfit01.sdf".into());
        let gpu = crate::gpu_tests::gpu().unwrap();
        let mut view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let all = if std::env::var("GEODE_SYNTH").is_ok() {
            // 12 x 12 small spheres spread over a plane, one layer: nothing near most of them.
            let shapes: Vec<String> = (0..144).map(|i| format!(
                r#"{{"name":"","hidden":false,"type":"shape","position":[{},{},0],"rotation":[0,0,0],"scale":[0.2,0.2,0.2],"color":[1,1,1],
                "mode":"add","chamfer":false,"blend":0.02,"blend_strength":0.0,"mirror_x":false,"mirror_y":false,"mirror_z":false,
                "mirror_blend":0,"brush":"sphere","bevel":0,"round":0,"thickness":1,"cone":0,"star":0,"points":6,
                "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}}"#,
                (i % 12) as f64 * 0.5, (i / 12) as f64 * 0.5)).collect();
            let json = format!(r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{}]}}],
                "layers":[{{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#, shapes.join(","));
            layer_fields(&SdfFile::from_json(&json).unwrap())
        } else {
            layer_fields(&SdfFile::load(std::path::Path::new(&path)).unwrap())
        };
        let mut version = 0u64;
        let mut time = |label: &str, fields: &[crate::sdf_model::LayerField], camera_from: Option<&GpuScene>, culled: bool| -> Vec<u8> {
            let scene = if culled { file_scene_marked_culled(fields, usize::MAX, &[]) } else { file_scene(fields, None) };
            let label = &format!("{label}{}", if culled { " culled" } else { "" });
            let Some((lo, hi)) = camera_from.unwrap_or(&scene).bounds else { return Vec::new() };
            let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
            let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
            // GEODE_DIST: the camera's distance in scene sizes (0.9: close up).
            let distance: f64 = std::env::var("GEODE_DIST").ok().and_then(|d| d.parse().ok()).unwrap_or(1.8);
            let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * distance, target, ortho: false };
            let uniforms = switched(Uniforms::new(&camera, 1.0, &scene, false).with_colors(true));
            let mut samples = Vec::new();
            version += 1;
            view.fast = label.contains("upsampled");
            // Twenty frames to a sample: one frame each, waited for, varied by up to 2x.
            for _ in 0..12 {
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    (view.drawn, view.history) = (None, None);
                    let mut encoder = gpu.device.create_command_encoder(&Default::default());
                    view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, version, uniforms, bench_reference(&camera, lo, hi).as_ref(), None, [1000, 1000]);
                    gpu.queue.submit([encoder.finish()]);
                }
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                samples.push(t.elapsed().as_secs_f32() * 1e3 / 20.0);
            }
            let (_, picture) = view.read_picture(&gpu.device, &gpu.queue);
            samples.drain(..3);
            samples.sort_by(f32::total_cmp);
            eprintln!("{label:28} {:4} shapes {:5} ops depth {}: {:7.2} ms/frame (1000x1000, median of 9)", scene.shape_count, scene.ops.len(), scene.stack_depth(), samples[samples.len() / 2]);
            picture
        };
        eprintln!("{} layers", all.len());
        let whole = file_scene(&all, None);
        if let Ok(out) = std::env::var("GEODE_QUICK") {
            // Only the scene as the app draws it, its picture saved to the path given.
            let picture = time("all layers", &all, None, true);
            image::RgbaImage::from_raw(1000, 1000, picture).unwrap().save(&out).unwrap();
            // GEODE_FAST=1: whole frames as while a slider is dragged (`fast`, upsampled from a quarter frame).
            if std::env::var("GEODE_FAST").is_ok_and(|v| v == "1") {
                let picture = time("all layers upsampled", &all, None, true);
                image::RgbaImage::from_raw(1000, 1000, picture).unwrap().save(out.replace(".png", "_fast.png")).unwrap();
                // The render scale at about the same cost: whole frames of fewer pixels, stretched over the view.
                drop(time);
                let scene = file_scene_marked_culled(&all, usize::MAX, &[]);
                let (lo, hi) = scene.bounds.unwrap();
                let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
                let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
                let distance: f64 = std::env::var("GEODE_DIST").ok().and_then(|d| d.parse().ok()).unwrap_or(1.8);
                let camera = crate::composer_render::Camera { yaw: 0.45, pitch: 0.35, distance: size * distance, target, ortho: false };
                for side in [750u32, 500] {
                    let mut small = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
                    let mut samples = Vec::new();
                    for _ in 0..12 {
                        let t = std::time::Instant::now();
                        for _ in 0..20 {
                            (small.drawn, small.history) = (None, None);
                            let mut encoder = gpu.device.create_command_encoder(&Default::default());
                            small.render(&gpu.device, &gpu.queue, &mut encoder, &scene, 1, switched(Uniforms::new(&camera, 1.0, &scene, false).with_colors(true)), None, None, [side, side]);
                            gpu.queue.submit([encoder.finish()]);
                        }
                        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                        samples.push(t.elapsed().as_secs_f32() * 1e3 / 20.0);
                    }
                    samples.drain(..3);
                    samples.sort_by(f32::total_cmp);
                    eprintln!("whole frame at {side}x{side}               {:7.2} ms/frame (median of 9)", samples[samples.len() / 2]);
                    let picture = image::RgbaImage::from_raw(side, side, small.read_picture(&gpu.device, &gpu.queue).1).unwrap();
                    image::imageops::resize(&picture, 1000, 1000, image::imageops::FilterType::Triangle).save(out.replace(".png", &format!("_{side}.png"))).unwrap();
                }
                return;
            }
            // Orbiting: a little further round each frame, so each is a quarter frame.
            let scene = file_scene_marked_culled(&all, usize::MAX, &[]);
            let (lo, hi) = scene.bounds.unwrap();
            let target = [0, 1, 2].map(|a| (lo[a] + hi[a]) / 2.0);
            let size = (0..3).map(|a| hi[a] - lo[a]).fold(0.0, f64::max);
            let distance: f64 = std::env::var("GEODE_DIST").ok().and_then(|d| d.parse().ok()).unwrap_or(1.8);
            let mut yaw = 0.45;
            let mut samples = Vec::new();
            for _ in 0..12 {
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    yaw += 0.002;
                    let camera = crate::composer_render::Camera { yaw, pitch: 0.35, distance: size * distance, target, ortho: false };
                    let mut encoder = gpu.device.create_command_encoder(&Default::default());
                    let reference = bench_reference(&camera, lo, hi);
                    view.render(&gpu.device, &gpu.queue, &mut encoder, &scene, version, switched(Uniforms::new(&camera, 1.0, &scene, false).with_colors(true)), reference.as_ref(), None, [1000, 1000]);
                    gpu.queue.submit([encoder.finish()]);
                }
                gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                samples.push(t.elapsed().as_secs_f32() * 1e3 / 20.0);
            }
            samples.drain(..3);
            samples.sort_by(f32::total_cmp);
            eprintln!("orbiting (quarter frames)       {:7.2} ms/frame (1000x1000, median of 9)", samples[samples.len() / 2]);
            let (_, picture) = view.read_picture(&gpu.device, &gpu.queue);
            image::RgbaImage::from_raw(1000, 1000, picture).unwrap().save(out.replace(".png", "_orbit.png")).unwrap();
            return;
        }
        let plain = time("all layers", &all, None, false);
        let culled = time("all layers", &all, None, true);
        let differing = plain.iter().zip(&culled).filter(|(a, b)| a != b).count();
        let worst = plain.iter().zip(&culled).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
        eprintln!("picture with and without bounds tests: {differing} of {} bytes differ, by up to {worst} of 255", plain.len());
        for i in (0..all.len()).step_by((all.len() / 6).max(1)) {
            let mut one = all.clone();
            for (k, f) in one.iter_mut().enumerate() {
                f.hidden = k != i;
            }
            time(&format!("layer {i} only ({})", all[i].name), &one, Some(&whole), false);
            time(&format!("layer {i} only ({})", all[i].name), &one, Some(&whole), true);
        }
    }

    /// A scene with bounds tests (`file_scene_marked_culled`) has the distances of the same scene without them at points
    /// over the scene's box, on its surface and just off it, also just outside each node's box, over every mode, mirrors with
    /// a blend, repeats, a turned and scaled group, and layers. Run with a scene that fits the interpreter's registers and
    /// with one nested deeper (`map_deep`).
    #[test]
    fn bounds_culling_keeps_the_distances() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let shape = |brush: &str, at: [f64; 3], turn: [f64; 3], size: [f64; 3], mode: &str, blend: f64, strength: f64, extra: &str| format!(
            r#"{{"name":"","hidden":false,"type":"shape","position":{at:?},"rotation":{turn:?},"scale":{size:?},"color":[1,1,1],
            "mode":"{mode}","chamfer":false,"blend":{blend},"blend_strength":{strength},"mirror_x":false,"mirror_y":false,"mirror_z":false,
            "mirror_blend":0,"brush":"{brush}","bevel":0,"round":0.05,"thickness":1,"cone":0,"star":0,"points":6,
            "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"{extra}}}"#);
        let mirror = r#","mirror_x":true,"mirror_blend":0.1"#;
        let repeat = r#","linear_repeats":[3,1,2],"steps":[0.9,1,0.8]"#;
        let group = |children: String, at: [f64; 3], mode: &str, blend: f64| format!(
            r#"{{"name":"","hidden":false,"type":"group","position":{at:?},"rotation":[0.4,-0.5,0.9],"scale":[0.7,0.7,0.7],"color":[1,1,1],
            "mode":"{mode}","chamfer":false,"blend":{blend},"blend_strength":0.0,"children":[{children}]}}"#);
        let turned = [0.3, 0.2, -0.4];
        let near = [
            shape("sphere", [0.0, 0.0, 0.0], [0.0; 3], [2.0, 1.6, 1.8], "add", 0.0, 0.0, ""),
            group(
                [
                    shape("cube", [0.8, 0.2, 0.0], turned, [1.0, 0.5, 0.7], "add", 0.05, 0.0, mirror),
                    shape("cylinder", [0.0, 0.0, 0.0], turned, [0.5, 0.9, 0.5], "add", 0.1, 0.0, repeat),
                    shape("sphere", [0.4, 0.0, 0.2], [0.0; 3], [0.6, 0.6, 0.6], "sub", 0.04, 0.0, ""),
                ].join(","),
                [2.2, 0.3, 0.0],
                "add",
                0.2,
            ),
            shape("sphere", [-3.0, 0.0, 0.0], [0.0; 3], [1.0, 1.0, 1.0], "add", 0.3, 0.0, ""),
            shape("cube", [-3.2, 0.2, 0.0], turned, [1.2, 1.2, 1.2], "intersect", 0.05, 0.0, ""),
            shape("sphere", [0.0, 0.9, 0.2], [0.0; 3], [0.7, 0.5, 0.7], "deboss", 0.02, 0.05, r#","mirror_y":true"#),
            shape("sphere", [0.2, -0.8, 0.0], [0.0; 3], [0.6, 0.6, 0.6], "emboss", 0.0, 0.08, ""),
            shape("sphere", [0.5, 0.0, 1.6], [0.0; 3], [0.6, 0.6, 0.6], "push", 0.03, 0.05, ""),
            shape("sphere", [-1.0, 0.5, -1.4], [0.0; 3], [0.7, 0.7, 0.7], "avoid", 0.03, 0.05, ""),
            shape("sphere", [0.0, 0.0, -1.0], [0.0; 3], [2.5, 2.5, 2.5], "shell", 0.0, 0.1, ""),
            shape("cube", [0.3, 0.4, 0.0], turned, [3.0, 0.3, 3.0], "seam", 0.06, 0.0, ""),
        ];
        // A group nested ten deep (the interpreter's registers hold eight values).
        let mut nested = shape("sphere", [0.0, 0.0, 0.0], [0.0; 3], [0.5, 0.5, 0.5], "add", 0.1, 0.0, "");
        for level in 0..10 {
            nested = group(format!("{},{nested}", shape("sphere", [0.1 * level as f64, 0.0, 0.0], [0.0; 3], [0.3, 0.3, 0.3], "add", 0.05, 0.0, "")), [0.2, 0.0, 0.0], "add", 0.05);
        }
        for deep in [false, true] {
        let json = format!(
            r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{}]}},{{"resolution":5,"shapes":[{}]}},{{"resolution":5,"shapes":[{nested}]}}],
            "layers":[{{"name":"A","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}},
            {{"name":"B","assembly":1,"hidden":false,"position":[6,0.5,0],"rotation":[0,0.5,0],"scale":[1,1,1]}},
            {{"name":"C","assembly":2,"hidden":{},"position":[-6,0,2],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#,
            near.join(","),
            near.iter().take(3).cloned().collect::<Vec<_>>().join(","),
            !deep
        );
        let fields = layer_fields(&SdfFile::from_json(&json).unwrap());
        let plain = file_scene(&fields, None);
        let culled = file_scene_marked_culled(&fields, usize::MAX, &[]);
        assert_eq!(plain.shape_count, culled.shape_count);
        let headers: Vec<usize> = (0..culled.ops.len()).filter(|&i| culled.ops[i][0] == 4.0).collect();
        assert!(headers.len() >= 10, "{} bounds tests", headers.len());
        assert_eq!(deep, plain.stack_depth() > 8 && culled.stack_depth() > 8);
        let (lo, hi) = plain.bounds.unwrap();
        let mut state = 0x2545F4914F6CDD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut points: Vec<[f32; 3]> = (0..1000).map(|_| [0, 1, 2].map(|k| (lo[k] - 0.5 + (hi[k] - lo[k] + 1.0) * next()) as f32)).collect();
        // Surface points and points a little off them, from rays of the CPU evaluator.
        let middle = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
        let reach = (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max);
        let mut rays = 0;
        while rays < 1400 {
            let (z, turn) = (2.0 * next() - 1.0, std::f64::consts::TAU * next());
            let r = (1.0 - z * z).sqrt();
            let from = [middle[0] + reach * r * turn.cos(), middle[1] + reach * z, middle[2] + reach * r * turn.sin()];
            let to = [0, 1, 2].map(|k| lo[k] + (hi[k] - lo[k]) * next());
            let along = crate::sdf_model::sub(to, from);
            let length = (along[0] * along[0] + along[1] * along[1] + along[2] * along[2]).sqrt();
            let direction = along.map(|v| v / length);
            let mut t = 0.0;
            for _ in 0..200 {
                let p = [0, 1, 2].map(|k| from[k] + direction[k] * t);
                let d = fields.iter().filter_map(|f| f.distance(p)).fold(f64::INFINITY, f64::min);
                if d < 1e-4 {
                    for off in [-0.01, 0.0, 0.004, 0.015] {
                        points.push([0, 1, 2].map(|k| (p[k] + direction[k] * off) as f32));
                    }
                    rays += 1;
                    break;
                }
                t += 0.9 * d;
                if t > 3.0 * reach {
                    break;
                }
            }
        }
        // Just outside and inside the faces of every node's box, on random spots of the face.
        for &h in &headers {
            let (blo, bhi) = (culled.ops[h + 1], culled.ops[h + 2]);
            for _ in 0..12 {
                let mut p = [0, 1, 2].map(|k| blo[k] + (bhi[k] - blo[k]) * next() as f32);
                let axis = (next() * 3.0) as usize % 3;
                let offset = [-0.01f32, 0.001, 0.003, 0.02, 0.1][(next() * 5.0) as usize % 5];
                p[axis] = if next() < 0.5 { blo[axis] - offset } else { bhi[axis] + offset };
                points.push(p);
            }
        }
        assert!(points.len() <= MAX_TEST_POINTS, "{} points", points.len());
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        assert!(view.upload_for_test(&gpu.queue, &plain, 0));
        let without = view.evaluate_points(&gpu.device, &gpu.queue, &plain, &points);
        assert!(view.upload_for_test(&gpu.queue, &culled, 0));
        let with = view.evaluate_points(&gpu.device, &gpu.queue, &culled, &points);
        let (mut near_surface, mut worst) = (0, 0.0f32);
        for ((p, a), b) in points.iter().zip(&without).zip(&with) {
            near_surface += (a.abs() < 0.02) as usize;
            worst = worst.max((a - b).abs());
            assert!((a - b).abs() < 2e-4 * (1.0 + a.abs()), "at {p:?}: {a} without, {b} with bounds tests");
        }
        eprintln!("{} bounds tests, {near_surface} of {} points near the surface, worst difference {worst}", headers.len(), points.len());
        assert!(near_surface > 1000);
        }
    }

    /// The shader's owner rule has the patch builder's constants.
    #[test]
    fn the_owner_constants_are_shared() {
        let source = include_str!("composer_view.wgsl");
        let constant = |name: &str| -> f64 {
            let line = source.lines().find(|l| l.starts_with(&format!("const {name}: f32 = "))).unwrap_or_else(|| panic!("no {name} in the shader"));
            line.split('=').nth(1).unwrap().trim().trim_end_matches(';').parse().unwrap()
        };
        assert_eq!(constant("OWNER_STEP"), crate::sdf_model::OWNER_STEP);
        assert_eq!(constant("OWNER_MARGIN"), crate::sdf_model::OWNER_MARGIN);
    }

    /// The patch view's owner (`owner_shape`, on the GPU) is the patch builder's (`LayerField::owner`) all over the surface
    /// of a scene with smooth blends, one very wide, and two boxes whose front faces lie in one plane (an exact tie).
    #[test]
    fn the_patch_view_owner_is_the_patch_builders() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let shape = |brush: &str, at: [f64; 3], turn: f64, size: [f64; 3], blend: f64| format!(
            r#"{{"name":"","hidden":false,"type":"shape","position":{at:?},"rotation":[0,0,{turn}],"scale":{size:?},"color":[1,1,1],
            "mode":"add","chamfer":false,"blend":{blend},"blend_strength":0.0,"mirror_x":false,"mirror_y":false,"mirror_z":false,
            "mirror_blend":0,"brush":"{brush}","bevel":0,"round":0.1,"thickness":1,"cone":0,"star":0,"points":6,
            "repeat_mode":"linear","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":1,"radius":1.5,"repeat_axis":"x"}}"#);
        let shapes = [
            shape("cube", [0.0, -1.35, 0.0], 0.0, [1.0, 1.0, 1.0], 0.02),
            shape("cube", [1.65, -0.2, 0.0], 0.0, [1.0, 1.0, 1.0], 0.02),
            shape("cube", [0.5, 0.45, 0.0], -0.5235987755982988, [2.65, 1.0, 1.0], 0.09),
            shape("cylinder", [0.8, -0.05, 0.0], 0.0, [1.4, 4.2, 1.4], 0.095),
            shape("sphere", [1.0, -0.2, 0.0], 0.0, [1.35, 2.25, 0.75], 1.0),
        ];
        let json = format!(
            r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{}]}}],
            "layers":[{{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#,
            shapes.join(",")
        );
        let fields = layer_fields(&SdfFile::from_json(&json).unwrap());
        let field = &fields[0];
        let scene = file_scene(&fields, None);
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        assert!(view.upload_for_test(&gpu.queue, &scene, 0));
        // Surface points: rays from a sphere around the scene towards points near its middle.
        let mut state = 0x2545F4914F6CDD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut points: Vec<[f32; 3]> = Vec::new();
        while points.len() < 4000 {
            let (z, turn) = (2.0 * next() - 1.0, std::f64::consts::TAU * next());
            let r = (1.0 - z * z).sqrt();
            let from = [0.8 + 4.0 * r * turn.cos(), -0.2 + 4.0 * z, 4.0 * r * turn.sin()];
            let to = [0.8 + next() - 0.5, -0.2 + 2.0 * next() - 1.0, next() - 0.5];
            let along = crate::sdf_model::sub(to, from);
            let length = (along[0] * along[0] + along[1] * along[1] + along[2] * along[2]).sqrt();
            let direction = along.map(|v| v / length);
            let mut t = 0.0;
            for _ in 0..300 {
                let p = [0, 1, 2].map(|k| from[k] + direction[k] * t);
                let d = field.distance(p).unwrap();
                if d < 1e-7 {
                    points.push(p.map(|v| v as f32));
                    break;
                }
                t += d;
                if t > 8.0 {
                    break;
                }
            }
        }
        let gpu_owners = view.owners_at(&gpu.device, &gpu.queue, &scene, &points);
        let differ: Vec<_> = points.iter().zip(&gpu_owners).filter(|(p, g)| {
            let cpu = field.owner(field.to_assembly(p.map(f64::from))).unwrap();
            cpu != vec![**g as usize]
        }).collect();
        eprintln!("{} of {} surface points owned differently: {:?}", differ.len(), points.len(), differ.iter().take(10).collect::<Vec<_>>());
        assert!(differ.len() * 1000 <= points.len(), "{} of {} points differ", differ.len(), points.len());
    }

    /// The patch view's labels (`patch_label`, on the GPU) cut the surface exactly as the patch builder's
    /// (`shape_label`) do, copies of mirrors and repeats included: over surface points of a scene with a linear repeat cut
    /// through a prism, a radial repeat, a mirror with a blend, and a mirrored, repeated shape in a turned, scaled group,
    /// each CPU label goes with one GPU label and back. The numbering differs (box faces), the division must not.
    #[test]
    fn the_patch_view_labels_are_the_patch_builders() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        // `copies`: the mirror and repeat settings, `[mirror x, y, z]`, mirror blend, then the repeat's own.
        let shape = |brush: &str, at: [f64; 3], turn: [f64; 3], size: [f64; 3], mode: &str, copies: &str| format!(
            r#"{{"name":"","hidden":false,"type":"shape","position":{at:?},"rotation":{turn:?},"scale":{size:?},"color":[1,1,1],
            "mode":"{mode}","chamfer":false,"blend":0.04,"blend_strength":0.0,"brush":"{brush}","bevel":0,"round":0.05,
            "thickness":1,"cone":0,"star":0,"points":6,{copies}}}"#);
        let copies = |mirror: [bool; 3], blend: f64, repeat: &str| format!(
            r#""mirror_x":{},"mirror_y":{},"mirror_z":{},"mirror_blend":{blend},{repeat}"#, mirror[0], mirror[1], mirror[2]);
        let linear = |counts: [u32; 3], steps: [f64; 3]| format!(
            r#""repeat_mode":"linear","linear_repeats":{counts:?},"steps":{steps:?},"radial_repeats":1,"radius":1.5,"repeat_axis":"x""#);
        let plain = copies([false; 3], 0.0, &linear([1, 1, 1], [1.5; 3]));
        let slots = copies([false; 3], 0.0, &linear([2, 1, 3], [1.5, 1.5, 0.95]));
        let ring = copies([false; 3], 0.0, r#""repeat_mode":"radial","linear_repeats":[1,1,1],"steps":[1.5,1.5,1.5],"radial_repeats":6,"radius":1.1,"repeat_axis":"y""#);
        let mirrored = copies([true, false, false], 0.3, &linear([1, 1, 1], [1.5; 3]));
        let stacked = copies([false, false, true], 0.0, &linear([1, 3, 1], [1.5, 0.62, 1.5]));
        let group = format!(
            r#"{{"name":"","hidden":false,"type":"group","position":[0,0,-3.2],"rotation":[0,0.4,0],"scale":[0.8,0.8,0.8],"color":[1,1,1],
            "mode":"add","chamfer":false,"blend":0.02,"blend_strength":0.0,"children":[{},{}]}}"#,
            shape("cube", [0.0, 0.0, 0.0], [0.0; 3], [3.0, 0.5, 1.2], "add", &plain),
            shape("cube", [0.4, 0.55, 0.9], [1.5707963, 0.0, 0.0], [0.8, 0.35, 0.8], "add", &stacked),
        );
        let shapes = [
            shape("prism", [0.0, 0.0, 0.0], [0.0; 3], [3.2, 1.5, 2.9], "add", &plain),
            shape("cube", [0.0, 0.0, 0.0], [0.0; 3], [1.0, 2.4, 0.6], "sub", &slots),
            shape("cube", [3.6, 0.0, 0.0], [0.0, 0.3, 0.0], [0.5, 0.7, 0.9], "add", &ring),
            shape("cube", [3.0, 0.0, 2.6], [0.0, 0.0, 0.2], [1.2, 0.8, 0.6], "add", &mirrored),
            group,
            // A slot debossed across a cylinder's cap and out through its side, deeper than the cap plane.
            shape("cylinder", [0.0, 0.0, 3.4], [0.0; 3], [1.6, 1.2, 1.6], "add", &plain),
            shape("cube", [0.5, 0.6, 3.4], [0.0; 3], [1.4, 0.6, 0.3], "deboss", &plain).replace(r#""blend_strength":0.0"#, r#""blend_strength":0.1"#),
            // A pill: a box rounded right across its thickness (stretched along x, so its ends are caps): its sides are
            // the rounding between its top and bottom.
            shape("cube", [-3.4, 0.0, 0.0], [0.0, 0.5, 0.0], [1.6, 0.4, 0.9], "add", &plain).replace(r#""round":0.05"#, r#""round":0.98"#),
        ];
        let json = format!(
            r#"{{"version":[0,6,1],"environment":{{}},"assemblies":[{{"resolution":5,"shapes":[{}]}}],
            "layers":[{{"name":"L","assembly":0,"hidden":false,"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]}}]}}"#,
            shapes.join(",")
        );
        let fields = layer_fields(&SdfFile::from_json(&json).unwrap());
        let (copies, one, other, count) = compare_patch_labels(&gpu, &fields);
        // The slots (6 copies), the ring (6), the mirrored box (2) and the group's stack (6) show, with the prism and the plate.
        assert!(copies >= 20, "only {copies} primitive copies seen");
        assert!((one + other) * 1000 <= count, "{one} + {other} of {count} points labelled differently");
    }

    /// GEODE_SDF: `the_patch_view_labels_are_the_patch_builders` on a file's first layer (without chamfers, as the patch
    /// builder takes it).
    #[test]
    #[ignore = "reads a file named by GEODE_SDF"]
    fn the_patch_view_labels_of_a_file_are_the_patch_builders() {
        let Ok(path) = std::env::var("GEODE_SDF") else { return };
        let gpu = crate::gpu_tests::gpu().unwrap();
        let fields: Vec<_> = layer_fields(&SdfFile::load(std::path::Path::new(&path)).unwrap()).into_iter().take(1).map(|f| f.without_chamfers()).collect();
        let (_, one, other, count) = compare_patch_labels(&gpu, &fields);
        assert!((one + other) * 1000 <= count, "{one} + {other} of {count} points labelled differently");
    }

    /// Labels at 8000 surface points of the first field, by the patch view (GPU) and the patch builder (CPU): the primitive
    /// copies seen, and how many points of a CPU label (of a GPU label) are not with its most common partner.
    fn compare_patch_labels(gpu: &crate::gpu_tests::Gpu, fields: &[crate::sdf_model::LayerField]) -> (usize, usize, usize, usize) {
        let field = &fields[0];
        let primitives = field.primitives_with_polygons();
        let scene = file_scene(fields, None);
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        assert!(view.upload_for_test(&gpu.queue, &scene, 0));
        let (lo, hi) = scene.bounds.unwrap();
        let middle = [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]));
        let reach = (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max);
        let mut state = 0x2545F4914F6CDD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        // Surface points: rays from a sphere around the scene towards points inside its box.
        let mut points: Vec<[f32; 3]> = Vec::new();
        while points.len() < 8000 {
            let (z, turn) = (2.0 * next() - 1.0, std::f64::consts::TAU * next());
            let r = (1.0 - z * z).sqrt();
            let from = [middle[0] + reach * r * turn.cos(), middle[1] + reach * z, middle[2] + reach * r * turn.sin()];
            let to = [0, 1, 2].map(|k| lo[k] + (hi[k] - lo[k]) * next());
            let along = crate::sdf_model::sub(to, from);
            let length = (along[0] * along[0] + along[1] * along[1] + along[2] * along[2]).sqrt();
            let direction = along.map(|v| v / length);
            let mut t = 0.0;
            for _ in 0..400 {
                let p = [0, 1, 2].map(|k| from[k] + direction[k] * t);
                let d = field.distance(p).unwrap();
                if d < 1e-7 {
                    points.push(p.map(|v| v as f32));
                    break;
                }
                t += d;
                if t > 3.0 * reach {
                    break;
                }
            }
        }
        let gpu_labels = view.patch_labels_at(&gpu.device, &gpu.queue, &scene, &points);
        let cpu_labels: Vec<(usize, u8, u32)> = points.iter().map(|p| crate::quadfield::patches::shape_label(field, &primitives, field.to_assembly(p.map(f64::from)))).collect();
        // Each label on one side goes with the label it most often meets on the other; every other meeting is a difference.
        fn strays<A: Ord + Copy, B: Ord + Copy>(pairs: &[(A, B)]) -> usize {
            let mut count: std::collections::BTreeMap<A, std::collections::BTreeMap<B, usize>> = Default::default();
            pairs.iter().for_each(|(a, b)| *count.entry(*a).or_default().entry(*b).or_default() += 1);
            count.values().map(|m| m.values().sum::<usize>() - m.values().max().unwrap()).sum()
        }
        let pairs: Vec<((usize, u8, u32), [u32; 4])> = cpu_labels.iter().copied().zip(gpu_labels.iter().copied()).collect();
        let swapped: Vec<([u32; 4], (usize, u8, u32))> = pairs.iter().map(|&(a, b)| (b, a)).collect();
        let distinct: std::collections::BTreeSet<_> = cpu_labels.iter().collect();
        let copies: std::collections::BTreeSet<_> = cpu_labels.iter().map(|l| l.0).collect();
        let (one, other) = (strays(&pairs), strays(&swapped));
        eprintln!("{} points, {} labels on {} primitive copies; {one} CPU and {other} GPU labels split", points.len(), distinct.len(), copies.len());
        (copies.len(), one, other, points.len())
    }

    /// A whole file (every layer, with its placement, united) on the GPU matches the CPU's union of the layers.
    #[test]
    fn a_whole_file_on_the_gpu_matches_the_union_of_its_layers() {
        let Some(gpu) = crate::gpu_tests::gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let Ok(home) = std::env::var("USERPROFILE") else { return };
        let folder = std::path::Path::new(&home).join("Documents").join("SDF Modeler").join("sdfs");
        let view = ComposerGpu::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm);
        let mut compared = 0;
        for name in ["robot", "mech", "headphones", "bricks", "fried_egg"] {
            let Ok(file) = SdfFile::load(&folder.join(format!("{name}.sdf"))) else { continue };
            let fields = layer_fields(&file);
            let scene = file_scene(&fields, None);
            let Some((lo, hi)) = scene.bounds else { continue };
            if !view.upload_for_test(&gpu.queue, &scene, 0) {
                continue;
            }
            let mut state = 0x2545F4914F6CDD1Du64;
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 11) as f64 / (1u64 << 53) as f64
            };
            let points: Vec<[f32; 3]> = (0..3000).map(|_| [0, 1, 2].map(|k| (lo[k] + (hi[k] - lo[k]) * next()) as f32)).collect();
            let gpu_d = view.evaluate_points(&gpu.device, &gpu.queue, &scene, &points);
            for (p, g) in points.iter().zip(gpu_d) {
                let c = fields.iter().filter(|f| !f.hidden).filter_map(|f| f.distance([p[0] as f64, p[1] as f64, p[2] as f64])).fold(f64::INFINITY, f64::min);
                if !c.is_finite() || c.abs() > 1.0 {
                    continue;
                }
                assert!((c - g as f64).abs() < 3e-3 + 3e-3 * c.abs(), "{name}: cpu {c} gpu {g} at {p:?}");
                compared += 1;
            }
        }
        eprintln!("compared {compared} points across whole files");
    }
}

#[cfg(test)]
impl ComposerGpu {
    fn upload_for_test(&self, queue: &wgpu::Queue, scene: &GpuScene, _version: u64) -> bool {
        if scene.shape_count > MAX_SHAPES || scene.ops.len() > MAX_OPS {
            return false;
        }
        queue.write_buffer(&self.buffers.shapes, 0, bytemuck::cast_slice(&scene.shapes));
        queue.write_buffer(&self.buffers.ops, 0, bytemuck::cast_slice(&scene.ops));
        true
    }
}
